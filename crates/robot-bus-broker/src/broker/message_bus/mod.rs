mod bridge;
mod metrics;
mod peer;
mod ports;

pub use metrics::{MessageMetrics, MessageMetricsSnapshot, TopicSnapshot};
pub use peer::MessagePeer;
pub use ports::{
    DEFAULT_FED_BIND, DEFAULT_RCV_HWM, DEFAULT_SND_HWM, DEFAULT_XPUB_BIND, DEFAULT_XSUB_BIND,
    FED_CHANNEL, XPUB_CHANNEL, XPUB_PORT, XSUB_CHANNEL, XSUB_PORT,
};

use crate::shutdown;
use crate::transports::{BindAllOpts, bind_all, bind_tcp, format_endpoints};
use crate::zmq::{self, Context as ZmqContext, Socket, SocketType};
use anyhow::{Context, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::thread;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct BusConfig {
    pub xsub_bind: String,
    pub xpub_bind: String,
    /// Federation channel: brokers that list this one as `--peer` join here, so this
    /// broker needs no peer configuration of its own. Empty → joining disabled.
    pub fed_bind: String,
    pub snd_hwm: i32,
    pub rcv_hwm: i32,
    /// When true (default), also bind inproc + ipc aliases via [`bind_all`].
    pub bind_all_transports: bool,
    /// IPC / inproc namespace for [`bind_all`] (ipc dir includes broker id).
    pub bind_opts: BindAllOpts,
    /// Stable id for hop-path loop prevention. Empty → random UUID at start.
    pub broker_id: String,
    /// Peers this broker joins. Empty is fine on a joinable broker: the forwarder
    /// still runs so a later one-sided join sees subscriptions that already exist.
    pub peers: Vec<MessagePeer>,
}

impl Default for BusConfig {
    fn default() -> Self {
        Self {
            xsub_bind: DEFAULT_XSUB_BIND.to_string(),
            xpub_bind: DEFAULT_XPUB_BIND.to_string(),
            fed_bind: DEFAULT_FED_BIND.to_string(),
            snd_hwm: DEFAULT_SND_HWM,
            rcv_hwm: DEFAULT_RCV_HWM,
            bind_all_transports: true,
            bind_opts: BindAllOpts::default(),
            broker_id: String::new(),
            peers: Vec::new(),
        }
    }
}

/// Run a ZeroMQ XSUB/XPUB proxy until `shutdown` is set.
///
/// A standalone broker (no peers and no federation port) uses libzmq
/// [`zmq::proxy_steerable`]. When `metrics` is set on that path, a capture socket
/// mirrors traffic to a side thread; the forward path stays in C. Metrics only see
/// messages that actually flow. No internal blanket SUB is attached.

///
/// When this broker lists peers, or it can be joined ([`BusConfig::fed_bind`]),
/// the federated forwarder runs from the start. It has to observe every local
/// subscription itself. Starting in libzmq's proxy and switching after the first
/// HELLO drops subscriptions the proxy already consumed, so the peer never learns
/// that demand. With no federation port and no peers, the libzmq proxy runs.
pub fn run_with_shutdown(
    config: BusConfig,
    shutdown: Arc<AtomicBool>,
    metrics: Option<Arc<MessageMetrics>>,
) -> Result<()> {
    run_with_shutdown_ctx(ZmqContext::new(), config, shutdown, metrics)
}

/// Like [`run_with_shutdown`], but sockets are created from the given context
/// (required for same-process `inproc://` with SDK participants).
pub fn run_with_shutdown_ctx(
    context: ZmqContext,
    config: BusConfig,
    shutdown: Arc<AtomicBool>,
    metrics: Option<Arc<MessageMetrics>>,
) -> Result<()> {
    run_with_shutdown_ctx_bound(context, config, shutdown, metrics, None)
}

/// Like [`run_with_shutdown_ctx`], optionally reporting resolved TCP binds
/// `(xsub, xpub, federation)` via `bound_tx` (federation is empty when disabled).
pub fn run_with_shutdown_ctx_bound(
    context: ZmqContext,
    config: BusConfig,
    shutdown: Arc<AtomicBool>,
    metrics: Option<Arc<MessageMetrics>>,
    bound_tx: Option<SyncSender<(String, String, String)>>,
) -> Result<()> {
    run_bound(context, config, shutdown, metrics, bound_tx, None)
}

pub(super) fn run_bound(
    context: ZmqContext,
    config: BusConfig,
    shutdown: Arc<AtomicBool>,
    metrics: Option<Arc<MessageMetrics>>,
    bound_tx: Option<SyncSender<(String, String, String)>>,
    instance: Option<uuid::Uuid>,
) -> Result<()> {
    let xsub = context
        .socket(SocketType::XSUB)
        .context("create XSUB socket")?;
    let xpub = context
        .socket(SocketType::XPUB)
        .context("create XPUB socket")?;

    apply_low_latency_options(&xsub, config.snd_hwm, config.rcv_hwm)?;
    apply_low_latency_options(&xpub, config.snd_hwm, config.rcv_hwm)?;

    let (resolved_xsub, xsub_endpoints, resolved_xpub, xpub_endpoints) =
        if config.bind_all_transports {
            let (rx, xsub_eps) = bind_all(
                &xsub,
                &config.xsub_bind,
                ports::XSUB_CHANNEL,
                &config.bind_opts,
            )?;
            let (rp, xpub_eps) = bind_all(
                &xpub,
                &config.xpub_bind,
                ports::XPUB_CHANNEL,
                &config.bind_opts,
            )?;
            (rx, xsub_eps, rp, xpub_eps)
        } else {
            let rx = bind_tcp(&xsub, &config.xsub_bind)?;
            let rp = bind_tcp(&xpub, &config.xpub_bind)?;
            (rx.clone(), vec![rx], rp.clone(), vec![rp])
        };

    let (router, resolved_fed, fed_endpoints) = if config.fed_bind.is_empty() {
        (None, String::new(), Vec::new())
    } else {
        let router = context
            .socket(SocketType::ROUTER)
            .context("create federation ROUTER")?;
        router.set_linger(0).context("federation linger")?;
        // Control frames (demand) share the pipe with data: keep headroom.
        router
            .set_sndhwm(config.snd_hwm.max(1000))
            .context("federation sndhwm")?;
        router
            .set_rcvhwm(config.rcv_hwm.max(1000))
            .context("federation rcvhwm")?;
        let (resolved, endpoints) = if config.bind_all_transports {
            bind_all(&router, &config.fed_bind, FED_CHANNEL, &config.bind_opts)?
        } else {
            let resolved = bind_tcp(&router, &config.fed_bind)?;
            (resolved.clone(), vec![resolved])
        };
        super::federation::bind_inproc_join(
            &router,
            config.bind_all_transports,
            instance,
            FED_CHANNEL,
        )?;
        (Some(router), resolved, endpoints)
    };

    if let Some(tx) = bound_tx {
        let _ = tx.send((resolved_xsub, resolved_xpub, resolved_fed));
    }

    let federated = !config.peers.is_empty();
    log::info!(
        "message_bus_broker proxy started\n  \
         publishers (PUB) connect ->\n    {}\n  \
         subscribers (SUB) connect ->\n    {}\n  \
         transports: {}\n  \
         federation (peers join here) ->\n    {}\n  \
         forwarding: {}",
        format_endpoints(&xsub_endpoints),
        format_endpoints(&xpub_endpoints),
        if config.bind_all_transports {
            "tcp + inproc + ipc per socket"
        } else {
            "tcp only"
        },
        if fed_endpoints.is_empty() {
            "(disabled)".to_string()
        } else {
            format_endpoints(&fed_endpoints)
        },
        if federated || router.is_some() {
            "federated forwarder (opaque multipart + hop-path peers)"
        } else if metrics.is_some() {
            "opaque multipart frames (libzmq proxy_steerable + side-thread capture metrics)"
        } else {
            "opaque multipart frames (libzmq proxy_steerable)"
        },
    );

    // A joinable broker must not use the C proxy first. That proxy consumes XPUB
    // subscription events, and the forwarder that replaces it after HELLO starts
    // with an empty demand set, so topics subscribed during the handoff never cross.
    if federated || router.is_some() {
        let join = bridge::JoinRouter {
            socket: router,
            instance,
            first: None,
        };
        return bridge::run_federated(&context, xsub, xpub, join, &config, &shutdown, metrics);
    }

    let proxy_id = uuid::Uuid::new_v4().simple().to_string();
    let proxy_control = format!("inproc://robot_bus/proxy-ctl/{proxy_id}");
    let proxy_capture = format!("inproc://robot_bus/proxy-capture/{proxy_id}");
    let control = context
        .socket(SocketType::PAIR)
        .context("create proxy control PAIR")?;
    let control_client = context
        .socket(SocketType::PAIR)
        .context("create proxy control client")?;

    control.bind(&proxy_control).context("bind proxy control")?;
    control_client
        .connect(&proxy_control)
        .context("connect proxy control")?;

    let mut xsub = xsub;
    let mut xpub = xpub;
    let mut control = control;
    let forwarder_metrics = metrics.clone();

    // The proxy thread hands the sockets back so the federated forwarder can take over
    // the same bus when another broker joins.
    let (sockets, joined) = if let Some(metrics) = metrics {
        // Capture mirrors traffic to a side thread. High HWM so metrics never
        // back-pressure the C proxy (drops are OK — monitoring may under-count).
        let mut capture = context
            .socket(SocketType::PAIR)
            .context("create proxy capture PAIR")?;
        capture.bind(&proxy_capture).context("bind proxy capture")?;
        capture.set_sndhwm(10_000).context("capture sndhwm")?;
        capture.set_linger(0).context("capture linger")?;

        let reader = context
            .socket(SocketType::PAIR)
            .context("create capture reader")?;
        reader
            .connect(&proxy_capture)
            .context("connect capture reader")?;
        reader.set_rcvhwm(10_000).context("reader rcvhwm")?;
        reader.set_linger(0).context("reader linger")?;

        // Keep draining capture until the proxy thread exits — stopping the
        // reader early can stall `proxy_steerable_with_capture` on TERMINATE.
        let capture_stop = Arc::new(AtomicBool::new(false));
        let capture_stop_flag = Arc::clone(&capture_stop);
        let metrics_join =
            thread::spawn(move || capture_metrics_loop(reader, metrics, capture_stop_flag));
        let proxy = thread::spawn(move || {
            if let Err(err) =
                zmq::proxy_steerable_with_capture(&mut xsub, &mut xpub, &mut capture, &mut control)
            {
                log::warn!("message bus proxy stopped with error: {err}");
            }
            (xsub, xpub)
        });

        let joined = wait_for_join_or_shutdown(&shutdown, router.as_ref(), instance);
        let _ = control_client.send(b"TERMINATE".as_ref(), 0);
        let sockets = proxy
            .join()
            .map_err(|e| anyhow::anyhow!("message bus proxy thread: {e:?}"))?;
        capture_stop.store(true, Ordering::Release);
        let _ = metrics_join.join();
        (sockets, joined)
    } else {
        let proxy = thread::spawn(move || {
            let _ = zmq::proxy_steerable(&mut xsub, &mut xpub, &mut control);
            (xsub, xpub)
        });

        let joined = wait_for_join_or_shutdown(&shutdown, router.as_ref(), instance);
        let _ = control_client.send(b"TERMINATE".as_ref(), 0);
        let sockets = proxy
            .join()
            .map_err(|e| anyhow::anyhow!("message bus proxy thread: {e:?}"))?;
        (sockets, joined)
    };

    if let Some(first) = joined {
        log::info!("message_bus: a broker joined; switching to the federated forwarder");
        let (xsub, xpub) = sockets;
        let join = bridge::JoinRouter {
            socket: router,
            instance,
            first: Some(first),
        };
        return bridge::run_federated(
            &context,
            xsub,
            xpub,
            join,
            &config,
            &shutdown,
            forwarder_metrics,
        );
    }
    Ok(())
}

/// Answer endpoint probes without stopping the C proxy; hand the first HELLO to
/// the forwarder when an actual broker joins.
fn wait_for_join_or_shutdown(
    shutdown: &AtomicBool,
    router: Option<&Socket>,
    instance: Option<uuid::Uuid>,
) -> Option<Vec<Vec<u8>>> {
    while !shutdown.load(Ordering::Acquire) {
        match router {
            Some(router) => {
                if !router.poll(zmq::POLLIN, 50).is_ok_and(|n| n > 0) {
                    continue;
                }
                let Ok(frames) = router.recv_multipart(zmq::DONTWAIT) else {
                    continue;
                };
                if !super::federation::answer_probe(router, &frames, instance, FED_CHANNEL)
                    && bridge::is_hello(&frames)
                {
                    return Some(frames);
                }
            }
            None => thread::sleep(Duration::from_millis(50)),
        }
    }
    None
}

/// Side thread: read capture copies and update counters. Never on the forward path.
fn capture_metrics_loop(reader: Socket, metrics: Arc<MessageMetrics>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Acquire) {
        let mut items = [reader.as_poll_item(zmq::POLLIN)];
        if zmq::poll(&mut items, 100).is_err() {
            break;
        }
        if !items[0].is_readable() {
            continue;
        }
        while let Ok(frames) = reader.recv_multipart(zmq::DONTWAIT) {
            // Capture mirrors both directions. Payloads are `[topic][body…]`;
            // subscription frames are typically a single 0/1-prefixed frame.
            if frames.len() < 2 {
                continue;
            }
            let Some(topic) = frames.first().and_then(|f| std::str::from_utf8(f).ok()) else {
                continue;
            };
            let bytes: u64 = frames.iter().map(|f| f.len() as u64).sum();
            metrics.record(topic, bytes);
        }
    }
}

/// Run until interrupted (installs process Ctrl+C handler).
pub fn run(config: BusConfig) -> Result<()> {
    let shutdown = Arc::new(AtomicBool::new(false));
    shutdown::install(shutdown.clone());
    run_with_shutdown(config, shutdown, Some(MessageMetrics::new()))
}

fn apply_low_latency_options(socket: &Socket, snd_hwm: i32, rcv_hwm: i32) -> Result<()> {
    socket.set_linger(0).context("set linger")?;
    socket.set_sndhwm(snd_hwm).context("set sndhwm")?;
    socket.set_rcvhwm(rcv_hwm).context("set rcvhwm")?;
    socket.set_immediate(true).context("set immediate")?;
    Ok(())
}
