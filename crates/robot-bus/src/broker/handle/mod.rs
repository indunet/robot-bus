//! In-process broker handle: start all buses (and the WebSocket RPC API) on background threads.
//!
//! Prefer [`RobotBusBroker::start`] over the CLI binary when embedding in application code.
//! `start` uses per-bus [`run_with_shutdown`](super::service_bus::run_with_shutdown) and does
//! **not** install a process-wide Ctrl+C handler (unlike the blocking `run` helpers).

use anyhow::{Context, Result};
#[cfg(any(feature = "ws", feature = "console-api"))]
use std::io::ErrorKind;
#[cfg(any(feature = "ws", feature = "console-api"))]
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::action_bus::ActionMetrics;
use super::message_bus::MessageMetrics;
use super::service_bus::ServiceMetrics;
use crate::discovery::{
    DiscoverResponse, FEDERATION_JOIN, explicit_advertise_host, is_specific_tcp_bind,
    tcp_port_from_bind,
};
use crate::runtime::Context as BusContext;
use crate::transports::{
    ACTION_BACKEND_CHANNEL, ACTION_FRONTEND_CHANNEL, BindAllOpts, SERVICE_BACKEND_CHANNEL,
    SERVICE_FRONTEND_CHANNEL, XPUB_CHANNEL, XSUB_CHANNEL, inproc_endpoint_with_prefix,
    ipc_endpoint_in, ipc_supported,
};

#[cfg(all(feature = "console-api", not(feature = "ws")))]
use crate::console::serve_on_listener as serve_console_on_listener;
#[cfg(feature = "console-api")]
use crate::console::{BrokerEndpoints, ConsoleState, ControlPlaneHandle, StatusPublisherHandle};
#[cfg(all(feature = "console-api", feature = "demo-tank"))]
use crate::tank::{TankEndpoints, TankManager};
#[cfg(feature = "ws")]
use crate::ws::{WsServerConfig, serve_on_listener};
use std::net::SocketAddr;

mod bus_handles;
mod config;

pub use bus_handles::{ActionBusBroker, MessageBusBroker, ServiceBusBroker};
#[cfg(feature = "console-api")]
pub use config::ConsoleBrokerConfig;
pub use config::RobotBusConfig;
#[cfg(feature = "ws")]
pub use config::WsConfig;

use bus_handles::join_broker_thread;

#[cfg(any(feature = "ws", feature = "console-api"))]
fn bind_api_listener(requested: SocketAddr) -> Result<(TcpListener, SocketAddr)> {
    const MAX_PORT_INCREMENTS: u16 = 32;
    let last_port = requested.port().saturating_add(MAX_PORT_INCREMENTS);
    let mut address = requested;
    loop {
        match TcpListener::bind(address) {
            Ok(listener) => {
                listener
                    .set_nonblocking(true)
                    .context("set API listener nonblocking")?;
                let listen = listener.local_addr().context("API listener local_addr")?;
                return Ok((listener, listen));
            }
            Err(error)
                if error.kind() == ErrorKind::AddrInUse
                    && address.port() != 0
                    && address.port() < last_port =>
            {
                address.set_port(address.port() + 1);
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    if address == requested {
                        format!("bind API listen {requested}")
                    } else {
                        format!("bind API listen {requested} (last attempted {address})")
                    }
                });
            }
        }
    }
}

fn connect_url_for_listen(listen: SocketAddr) -> String {
    let host = match listen.ip() {
        std::net::IpAddr::V4(ip) if ip.is_unspecified() => "127.0.0.1".to_string(),
        std::net::IpAddr::V6(ip) if ip.is_unspecified() => "[::1]".to_string(),
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
        ip => ip.to_string(),
    };
    format!("http://{host}:{}", listen.port())
}

/// Connectable WebSocket RPC URL (`ws://127.0.0.1:port/ws-rpc` when the broker binds `0.0.0.0`).
#[cfg(feature = "ws")]
fn ws_rpc_url_for_listen(listen: SocketAddr) -> String {
    let http = connect_url_for_listen(listen);
    let ws = if let Some(rest) = http.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = http.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        http
    };
    crate::discovery::with_ws_rpc_path(&ws)
}

#[cfg(feature = "ws")]
struct WsServerHandle {
    pub listen: SocketAddr,
    shutdown_tx: Option<tokio::sync::watch::Sender<bool>>,
    handle: Option<JoinHandle<Result<()>>>,
}

#[cfg(feature = "ws")]
impl WsServerHandle {
    fn start(std_listener: TcpListener, config: WsServerConfig) -> Result<Self> {
        let listen = config.listen;
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let handle = thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .context("create tokio runtime for WebSocket RPC server")?;
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(std_listener)
                    .context("tokio API listener")?;
                // `wait_for` resolves immediately if the watch already holds `true` (e.g.
                // the caller stopped right after start()); the old `while !*borrow() { changed().await }`
                // loop could instead park forever waiting for a *change* that already happened.
                let mut graceful_rx = shutdown_rx.clone();
                let graceful = async move {
                    let _ = graceful_rx.wait_for(|shutdown| *shutdown).await;
                };
                let mut force_rx = shutdown_rx;
                let force = async move {
                    let _ = force_rx.wait_for(|shutdown| *shutdown).await;
                    // Open client streams can block the server's graceful drain forever;
                    // after a short grace period, drop the server future and free the port.
                    tokio::time::sleep(Duration::from_millis(500)).await;
                };
                tokio::select! {
                    result = serve_on_listener(config, listener, graceful) => result,
                    _ = force => Ok(()),
                }
            })
        });
        thread::sleep(Duration::from_millis(50));
        Ok(Self {
            listen,
            shutdown_tx: Some(shutdown_tx),
            handle: Some(handle),
        })
    }

    fn stop(mut self) -> Result<()> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(handle) = self.handle.take() {
            join_broker_thread("ws_server", handle)?;
        }
        Ok(())
    }
}

#[cfg(feature = "ws")]
impl Drop for WsServerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Console-only HTTP server (no `ws` feature) — otherwise the console shares
/// the WebSocket RPC server's listener (see [`WsServerConfig::console`]).
#[cfg(all(feature = "console-api", not(feature = "ws")))]
struct ConsoleHttpHandle {
    shutdown_tx: Option<tokio::sync::watch::Sender<bool>>,
    handle: Option<JoinHandle<Result<()>>>,
}

#[cfg(all(feature = "console-api", not(feature = "ws")))]
impl ConsoleHttpHandle {
    fn start(
        listener: std::net::TcpListener,
        state: Arc<ConsoleState>,
        cors_origins: Vec<String>,
    ) -> Result<Self> {
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
        let handle = thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .context("create tokio runtime for console HTTP")?;
            rt.block_on(async move {
                let shutdown = async move {
                    while !*shutdown_rx.borrow() {
                        if shutdown_rx.changed().await.is_err() {
                            break;
                        }
                    }
                };
                let listener = tokio::net::TcpListener::from_std(listener)?;
                serve_console_on_listener(listener, state, cors_origins, shutdown).await
            })
        });
        thread::sleep(Duration::from_millis(50));
        Ok(Self {
            shutdown_tx: Some(shutdown_tx),
            handle: Some(handle),
        })
    }

    fn stop(mut self) -> Result<()> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(handle) = self.handle.take() {
            join_broker_thread("console_http", handle)?;
        }
        Ok(())
    }
}

#[cfg(all(feature = "console-api", not(feature = "ws")))]
impl Drop for ConsoleHttpHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Rewrite a bind address into a client connect endpoint (`0.0.0.0` / `*` → `127.0.0.1`).
fn bind_to_connect(bind: &str) -> String {
    if let Some(rest) = bind.strip_prefix("tcp://0.0.0.0:") {
        return format!("tcp://127.0.0.1:{rest}");
    }
    if let Some(rest) = bind.strip_prefix("tcp://*:") {
        return format!("tcp://127.0.0.1:{rest}");
    }
    bind.to_string()
}

/// Background handle that owns message + service + action brokers (and gRPC / console when enabled).
pub struct RobotBusBroker {
    pub message: MessageBusBroker,
    pub service: ServiceBusBroker,
    pub action: ActionBusBroker,
    #[cfg(feature = "ws")]
    ws: WsServerHandle,
    /// Console-only HTTP server; `None` when `ws` is enabled (console shares its port)
    /// or the console is disabled.
    #[cfg(all(feature = "console-api", not(feature = "ws")))]
    console: Option<ConsoleHttpHandle>,
    #[cfg(feature = "console-api")]
    status_pub: Option<StatusPublisherHandle>,
    #[cfg(feature = "console-api")]
    control_plane: Option<ControlPlaneHandle>,
    #[cfg(feature = "console-api")]
    console_listen: Option<SocketAddr>,
    #[cfg(all(feature = "console-api", feature = "demo-tank"))]
    tank: Option<Arc<TankManager>>,
    /// Snapshot served at `GET /api/v1/discover`.
    pub discover: DiscoverResponse,
    _ipc_dir: Option<tempfile::TempDir>,
    inproc: super::federation::InprocRegistration,
}

/// Upper bound of the default number of I/O threads in a broker's private context.
const DEFAULT_BROKER_IO_THREADS: usize = 4;
const MAX_BROKER_IO_THREADS: usize = 64;

/// I/O threads for the context [`RobotBusBroker::start`] creates.
fn broker_io_threads() -> usize {
    let cpus = thread::available_parallelism().map_or(1, |n| n.get());
    io_threads_from(std::env::var("ROBOT_BUS_IO_THREADS").ok().as_deref(), cpus)
}

/// `value` is `ROBOT_BUS_IO_THREADS`. An unset, unparsable, or out-of-range value falls back
/// to the default: one thread per CPU, at most four.
fn io_threads_from(value: Option<&str>, cpus: usize) -> usize {
    value
        .and_then(|text| text.trim().parse::<usize>().ok())
        .filter(|threads| (1..=MAX_BROKER_IO_THREADS).contains(threads))
        .unwrap_or_else(|| cpus.clamp(1, DEFAULT_BROKER_IO_THREADS))
}

impl RobotBusBroker {
    /// Start message, service, and action buses (and gRPC / console when enabled) on background threads.
    ///
    /// Creates a private ZeroMQ context. For same-process `inproc://`, use
    /// [`start_with_context`](Self::start_with_context) and share that context with Nodes.
    ///
    /// The private context has up to four ZeroMQ I/O threads (fewer on machines with fewer
    /// CPUs), so large messages sent to several subscribers are copied in parallel.
    /// Set `ROBOT_BUS_IO_THREADS` (1–64) to override. With
    /// [`start_with_context`](Self::start_with_context) the caller's context decides.
    pub fn start(config: RobotBusConfig) -> Result<Self> {
        let context = BusContext::with_io_threads(broker_io_threads());
        Self::start_with_context(&context, config)
    }

    /// Start buses using a shared [`crate::Context`] (required for inproc with SDK Nodes).
    ///
    /// Takes a shared reference; the ZMQ context is refcounted, so the caller keeps using
    /// the same `context` for Nodes without an explicit `.clone()`.
    pub fn start_with_context(context: &BusContext, config: RobotBusConfig) -> Result<Self> {
        Self::start_with_context_in(context, config, None)
    }

    /// Start with an optional writable parent directory for the per-broker IPC directory.
    /// With no override, use the system temporary directory.
    pub fn start_with_context_in(
        context: &BusContext,
        mut config: RobotBusConfig,
        ipc_root: Option<&Path>,
    ) -> Result<Self> {
        super::federation::apply_auto_peers(context, &mut config)?;
        #[cfg(feature = "ws")]
        let ws_listener = {
            let (listener, listen) = bind_api_listener(config.ws.listen)?;
            config.ws.listen = listen;
            listener
        };

        #[cfg(all(feature = "console-api", not(feature = "ws")))]
        let console_listener = if config.console.enabled {
            let (listener, listen) = bind_api_listener(config.console.listen)?;
            config.console.listen = listen;
            Some(listener)
        } else {
            None
        };

        let broker_id = normalize_broker_id(&mut config);
        let use_ipc = ipc_supported()
            && (config.message.bind_all_transports
                || config.service.bind_all_transports
                || config.action.bind_all_transports);
        let fixed_ipc_dir = config
            .discovery
            .ipc_dir
            .clone()
            .filter(|d| use_ipc && !d.is_empty());
        if let Some(dir) = &fixed_ipc_dir {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("create broker IPC directory {dir}"))?;
        }
        let ipc_dir = if use_ipc && fixed_ipc_dir.is_none() {
            let default_root;
            let root = match ipc_root {
                Some(root) => root,
                None => {
                    default_root = std::env::temp_dir();
                    &default_root
                }
            };
            Some(
                tempfile::Builder::new()
                    .prefix("rb-")
                    .tempdir_in(root)
                    .with_context(|| {
                        format!("create broker IPC directory in {}", root.display())
                    })?,
            )
        } else {
            None
        };
        let zmq = context.clone_zmq();
        let inproc = super::federation::InprocRegistration::reserve(&zmq, uuid::Uuid::new_v4());
        let mut bind_opts = BindAllOpts {
            inproc_prefix: inproc.prefix.clone(),
            ..BindAllOpts::default()
        };
        if let Some(dir) = &fixed_ipc_dir {
            bind_opts.ipc_dir = dir.clone();
        } else if let Some(dir) = &ipc_dir {
            bind_opts.ipc_dir = dir
                .path()
                .to_str()
                .context("IPC directory is not valid UTF-8")?
                .to_owned();
        }
        config.message.bind_opts = bind_opts.clone();
        config.service.bind_opts = bind_opts.clone();
        config.action.bind_opts = bind_opts.clone();

        let advertise_host = explicit_advertise_host(&config.discovery).map(str::to_owned);
        // Capture metrics only when the console will read them — otherwise keep
        // the message bus on a plain proxy_steerable with zero monitoring overhead.
        #[cfg(feature = "console-api")]
        let message_metrics = if config.console.enabled {
            Some(MessageMetrics::new())
        } else {
            None
        };
        #[cfg(not(feature = "console-api"))]
        let message_metrics = None;

        let message = MessageBusBroker::start_with_zmq(
            zmq.clone(),
            config.message.clone(),
            message_metrics,
            inproc.instance,
        )?;
        #[cfg(feature = "console-api")]
        let (service_metrics, action_metrics) = if config.console.enabled {
            (Some(ServiceMetrics::new()), Some(ActionMetrics::new()))
        } else {
            (None, None)
        };
        #[cfg(not(feature = "console-api"))]
        let (service_metrics, action_metrics) = (None, None);
        let service = ServiceBusBroker::start_with_zmq(
            zmq.clone(),
            config.service.clone(),
            service_metrics,
            inproc.instance,
        )?;
        let action = ActionBusBroker::start_with_zmq(
            zmq,
            config.action.clone(),
            action_metrics,
            inproc.instance,
        )?;

        let tcp_binds = [
            message.xsub_bind.as_str(),
            message.xpub_bind.as_str(),
            service.frontend_bind.as_str(),
            service.backend_bind.as_str(),
            action.frontend_bind.as_str(),
            action.backend_bind.as_str(),
        ];
        if advertise_host.is_none() {
            let specific_binds: Vec<_> = tcp_binds
                .into_iter()
                .filter(|bind| is_specific_tcp_bind(bind))
                .collect();
            if !specific_binds.is_empty() {
                eprintln!(
                    "warning: TCP listeners {} use specific addresses; set --advertise-host \
                     if clients reach discovery through a different host",
                    specific_binds.join(", ")
                );
            }
        }

        let api_listen = {
            #[cfg(feature = "ws")]
            {
                config.ws.listen
            }
            #[cfg(all(not(feature = "ws"), feature = "console-api"))]
            {
                config.console.listen
            }
            #[cfg(all(not(feature = "ws"), not(feature = "console-api")))]
            {
                "0.0.0.0:15560"
                    .parse::<SocketAddr>()
                    .expect("default api listen")
            }
        };
        let api_url = connect_url_for_listen(api_listen);
        let port = |bind: &str| {
            tcp_port_from_bind(bind)
                .filter(|&port| port != 0)
                .with_context(|| format!("missing resolved TCP discovery port for {bind}"))
        };
        // Joining needs the message-bus federation channel; without it peers fall back
        // to mutual configuration.
        let message_fed_port = tcp_port_from_bind(&message.fed_bind)
            .filter(|&port| port != 0)
            .unwrap_or(0);
        let discover = DiscoverResponse {
            broker_id: broker_id.clone(),
            domain_id: config.discovery.domain_id,
            advertise_host,
            message_xsub_port: port(tcp_binds[0])?,
            message_xpub_port: port(tcp_binds[1])?,
            service_frontend_port: port(tcp_binds[2])?,
            service_backend_port: port(tcp_binds[3])?,
            action_frontend_port: port(tcp_binds[4])?,
            action_backend_port: port(tcp_binds[5])?,
            ipc_dir: (config.message.bind_all_transports
                && (ipc_dir.is_some() || fixed_ipc_dir.is_some()))
            .then(|| bind_opts.ipc_dir.clone()),
            inproc_prefix: config
                .message
                .bind_all_transports
                .then(|| bind_opts.inproc_prefix.clone()),
            message_fed_port,
            federation: if message_fed_port != 0 {
                vec![FEDERATION_JOIN.to_string()]
            } else {
                Vec::new()
            },
            broker_instance: Some(inproc.instance.to_string()),
        };
        let all_transports = config.message.bind_all_transports
            && config.service.bind_all_transports
            && config.action.bind_all_transports;
        inproc.set_joinable(message_fed_port != 0 && all_transports);
        inproc.set_local(all_transports);

        // Build console state before starting the WebSocket RPC server — when both features
        // are enabled, REST + static UI routes merge onto the same listener below.
        #[cfg(feature = "console-api")]
        let console_state: Option<Arc<ConsoleState>> = if config.console.enabled {
            let grpc_addr = {
                #[cfg(feature = "ws")]
                {
                    ws_rpc_url_for_listen(config.ws.listen)
                }
                #[cfg(not(feature = "ws"))]
                {
                    String::new()
                }
            };
            let web_addr = {
                #[cfg(feature = "ws")]
                {
                    config.ws.listen.to_string()
                }
                #[cfg(not(feature = "ws"))]
                {
                    config.console.listen.to_string()
                }
            };
            let endpoints = BrokerEndpoints {
                msg_xsub: message.xsub_bind.clone(),
                msg_xpub: message.xpub_bind.clone(),
                svc_fe: service.frontend_bind.clone(),
                svc_be: service.backend_bind.clone(),
                act_fe: action.frontend_bind.clone(),
                act_be: action.backend_bind.clone(),
                ws: grpc_addr,
                web: web_addr,
                discover: discover.clone(),
            };
            #[cfg(feature = "demo-tank")]
            let tank = TankManager::new(TankEndpoints {
                message_xsub: bind_to_connect(&message.xsub_bind),
                message_xpub: bind_to_connect(&message.xpub_bind),
                service_frontend: bind_to_connect(&service.frontend_bind),
                service_backend: bind_to_connect(&service.backend_bind),
                action_backend: bind_to_connect(&action.backend_bind),
            });
            Some(ConsoleState::new(
                endpoints,
                message.metrics.clone(),
                service.metrics.clone(),
                action.metrics.clone(),
                #[cfg(feature = "demo-tank")]
                tank,
                config.console.tank_enabled,
                config.console.docs_enabled,
            ))
        } else {
            None
        };

        #[cfg(feature = "ws")]
        let ws = {
            let ws_config = WsServerConfig {
                listen: config.ws.listen,
                message_xpub: bind_to_connect(&message.xpub_bind),
                message_xsub: bind_to_connect(&message.xsub_bind),
                service_frontend: bind_to_connect(&service.frontend_bind),
                action_frontend: bind_to_connect(&action.frontend_bind),
                cors_origins: config.ws.cors_origins.clone(),
                // When console is on, discover is served from console api_router.
                discover: {
                    #[cfg(feature = "console-api")]
                    {
                        if console_state.is_none() {
                            Some(Arc::new(discover.clone()))
                        } else {
                            None
                        }
                    }
                    #[cfg(not(feature = "console-api"))]
                    {
                        Some(Arc::new(discover.clone()))
                    }
                },
                #[cfg(feature = "console-api")]
                console: console_state.clone(),
            };
            WsServerHandle::start(ws_listener, ws_config)?
        };

        // Console-only HTTP server — only needed when `ws` is disabled; otherwise
        // the console shares the WebSocket RPC server's listener started above.
        #[cfg(all(feature = "console-api", not(feature = "ws")))]
        let console = match &console_state {
            Some(state) => Some(ConsoleHttpHandle::start(
                console_listener.expect("enabled console has a bound listener"),
                state.clone(),
                config.console.cors_origins.clone(),
            )?),
            None => None,
        };

        // Control-plane subscriber + 1 Hz status publisher (feature `console`),
        // regardless of whether the console shares the gRPC port or has its own.
        #[cfg(feature = "console-api")]
        let (status_pub, control_plane) = match &console_state {
            Some(state) => {
                let control_plane = ControlPlaneHandle::start(
                    state.clone(),
                    bind_to_connect(&message.xpub_bind),
                    bind_to_connect(&message.xsub_bind),
                    bind_to_connect(&service.backend_bind),
                )
                .context("start console control plane")?;
                let status_pub = StatusPublisherHandle::start(
                    state.clone(),
                    bind_to_connect(&message.xsub_bind),
                )
                .context("start console status publisher")?;
                (Some(status_pub), Some(control_plane))
            }
            None => (None, None),
        };

        #[cfg(feature = "console-api")]
        let console_listen: Option<SocketAddr> = if console_state.is_some() {
            #[cfg(feature = "ws")]
            {
                Some(ws.listen)
            }
            #[cfg(not(feature = "ws"))]
            {
                Some(config.console.listen)
            }
        } else {
            None
        };

        #[cfg(all(feature = "console-api", feature = "demo-tank"))]
        let tank = console_state.as_ref().map(|s| Arc::clone(&s.tank));

        #[cfg(feature = "console")]
        let show_console = config.console.enabled;
        #[cfg(not(feature = "console"))]
        let show_console = false;
        println!(
            "{}",
            format_startup_banner(&discover, &api_url, show_console, tcp_binds)
        );

        Ok(Self {
            message,
            service,
            action,
            #[cfg(feature = "ws")]
            ws,
            #[cfg(all(feature = "console-api", not(feature = "ws")))]
            console,
            #[cfg(feature = "console-api")]
            status_pub,
            #[cfg(feature = "console-api")]
            control_plane,
            #[cfg(feature = "console-api")]
            console_listen,
            #[cfg(all(feature = "console-api", feature = "demo-tank"))]
            tank,
            discover,
            _ipc_dir: ipc_dir,
            inproc,
        })
    }

    /// WebSocket RPC listen address (feature `ws`).
    #[cfg(feature = "ws")]
    pub fn api_listen(&self) -> SocketAddr {
        self.ws.listen
    }

    /// Base URL for WebSocket RPC clients (`http://127.0.0.1:port` when the broker binds `0.0.0.0`).
    #[cfg(feature = "ws")]
    pub fn api_url(&self) -> String {
        connect_url_for_listen(self.ws.listen)
    }

    /// Console HTTP listen address when the console is running (feature `console`).
    ///
    /// This is the API listen address when `ws` is also enabled (single port),
    /// or the console's own listen address otherwise.
    #[cfg(feature = "console-api")]
    pub fn console_listen(&self) -> Option<SocketAddr> {
        self.console_listen
    }

    /// Stop all buses (and gRPC / console) and join their threads.
    pub fn stop(self) -> Result<()> {
        self.inproc.set_joinable(false);
        self.inproc.set_local(false);
        // Ask the console background threads to wind down before tearing down
        // the server they publish/subscribe through; give them a moment to
        // notice before we start joining anything.
        #[cfg(all(feature = "console-api", feature = "demo-tank"))]
        if let Some(tank) = self.tank.as_ref() {
            tank.shutdown();
        }
        #[cfg(feature = "console-api")]
        if let Some(status_pub) = self.status_pub.as_ref() {
            status_pub.request_stop();
        }
        #[cfg(feature = "console-api")]
        if let Some(control_plane) = self.control_plane.as_ref() {
            control_plane.request_stop();
        }
        #[cfg(feature = "console-api")]
        thread::sleep(Duration::from_millis(50));

        #[cfg(all(feature = "console-api", not(feature = "ws")))]
        let console = match self.console {
            Some(c) => c.stop(),
            None => Ok(()),
        };
        #[cfg(feature = "ws")]
        let ws_handle = self.ws.stop();

        #[cfg(feature = "console-api")]
        if let Some(status_pub) = self.status_pub {
            status_pub.stop();
        }
        #[cfg(feature = "console-api")]
        if let Some(control_plane) = self.control_plane {
            control_plane.stop();
        }

        let action = self.action.stop();
        let service = self.service.stop();
        let message = self.message.stop();

        #[cfg(all(feature = "ws", feature = "console-api"))]
        {
            return ws_handle.and(action).and(service).and(message);
        }
        #[cfg(all(feature = "ws", not(feature = "console-api")))]
        {
            return ws_handle.and(action).and(service).and(message);
        }
        #[cfg(all(feature = "console-api", not(feature = "ws")))]
        {
            return console.and(action).and(service).and(message);
        }
        #[cfg(not(any(feature = "ws", feature = "console-api")))]
        {
            action.and(service).and(message)
        }
    }
}

/// Ensure message/service/action share one broker id (for announce + federation hop-path).
fn normalize_broker_id(config: &mut RobotBusConfig) -> String {
    let id = [
        config.message.broker_id.as_str(),
        config.service.broker_id.as_str(),
        config.action.broker_id.as_str(),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .map(str::to_string)
    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    config.message.broker_id = id.clone();
    config.service.broker_id = id.clone();
    config.action.broker_id = id.clone();
    id
}

fn transport_aliases(tcp: &str, channel: &str, discover: &DiscoverResponse) -> String {
    let mut parts = vec![tcp.to_string()];
    if let Some(dir) = discover.ipc_dir.as_deref().filter(|s| !s.is_empty()) {
        parts.push(ipc_endpoint_in(dir, channel));
    }
    if let Some(prefix) = discover.inproc_prefix.as_deref().filter(|s| !s.is_empty()) {
        parts.push(inproc_endpoint_with_prefix(prefix, channel));
    }
    parts.join("  ")
}

/// Human-readable listen map printed after all buses (and the API port) are bound.
fn format_startup_banner(
    discover: &DiscoverResponse,
    api_url: &str,
    show_console: bool,
    tcp_binds: [&str; 6],
) -> String {
    let mut lines = vec![format!(
        "robot-bus {} ready  id={}",
        env!("CARGO_PKG_VERSION"),
        discover.broker_id
    )];
    let row = |label: &str, value: String| format!("  {label:<16}{value}");
    lines.push(String::new());
    if show_console {
        lines.push(row("web console", api_url.to_owned()));
    }
    #[cfg(feature = "ws")]
    {
        let ws_url = crate::discovery::with_ws_rpc_path(api_url);
        lines.push(row("ws", ws_url));
    }
    for ((label, channel), bind) in [
        ("message pub", XSUB_CHANNEL),
        ("message sub", XPUB_CHANNEL),
        ("service client", SERVICE_FRONTEND_CHANNEL),
        ("service worker", SERVICE_BACKEND_CHANNEL),
        ("action client", ACTION_FRONTEND_CHANNEL),
        ("action worker", ACTION_BACKEND_CHANNEL),
    ]
    .into_iter()
    .zip(tcp_binds)
    {
        lines.push(row(label, transport_aliases(bind, channel, discover)));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn io_threads_default_follows_cpu_count_up_to_four() {
        assert_eq!(io_threads_from(None, 1), 1);
        assert_eq!(io_threads_from(None, 2), 2);
        assert_eq!(io_threads_from(None, 4), 4);
        assert_eq!(io_threads_from(None, 256), 4);
        assert_eq!(io_threads_from(None, 0), 1);
    }

    #[test]
    fn io_threads_env_overrides_within_range_only() {
        assert_eq!(io_threads_from(Some("8"), 2), 8);
        assert_eq!(io_threads_from(Some(" 1 "), 8), 1);
        assert_eq!(io_threads_from(Some("64"), 8), 64);
        for bad in ["0", "65", "-1", "many", ""] {
            assert_eq!(io_threads_from(Some(bad), 8), 4, "{bad:?}");
        }
    }

    use super::*;

    fn sample_banner(ipc: bool) -> String {
        let discover = DiscoverResponse {
            broker_id: "abc".into(),
            domain_id: 0,
            advertise_host: None,
            message_xsub_port: 1,
            message_xpub_port: 2,
            service_frontend_port: 3,
            service_backend_port: 4,
            action_frontend_port: 5,
            action_backend_port: 6,
            ipc_dir: ipc.then(|| "/tmp/robot_bus/abc".into()),
            inproc_prefix: ipc.then(|| "robot_bus".into()),
            message_fed_port: 0,
            federation: Vec::new(),
            broker_instance: None,
        };
        let binds = [1, 2, 3, 4, 5, 6].map(|port| format!("tcp://127.0.0.1:{port}"));
        format_startup_banner(
            &discover,
            "http://127.0.0.1:15560",
            true,
            binds.each_ref().map(String::as_str),
        )
    }

    #[test]
    fn startup_banner_lists_tcp_ipc_inproc() {
        let text = sample_banner(true);
        assert!(text.contains("robot-bus"));
        assert!(text.contains("id=abc"));
        assert!(text.contains("tcp://127.0.0.1:1"));
        assert!(text.contains("ipc:///tmp/robot_bus/abc/message_bus_xsub.ipc"));
        assert!(text.contains("inproc://robot_bus/message_bus/xsub"));
        assert!(text.contains("tcp://127.0.0.1:5"));
        assert!(text.contains("inproc://robot_bus/action_bus/frontend"));
        let console_at = text.find("web console").expect("web console row");
        let message_at = text.find("message pub").expect("message row");
        assert!(console_at < message_at);
        assert!(text.contains("web console     http://127.0.0.1:15560"));
        #[cfg(feature = "ws")]
        {
            let ws_at = text.find("  ws ").expect("ws row");
            assert!(console_at < ws_at);
            assert!(ws_at < message_at);
            assert!(text.contains("http://127.0.0.1:15560/ws-rpc"));
        }
        #[cfg(not(feature = "ws"))]
        {
            assert!(!text.contains("  ws "));
            assert!(!text.contains("/ws-rpc"));
        }
    }

    #[test]
    fn startup_banner_tcp_only_omits_ipc_inproc() {
        let text = sample_banner(false);
        assert!(text.contains("tcp://127.0.0.1:1"));
        assert!(!text.contains("ipc://"));
        assert!(!text.contains("inproc://"));
    }

    #[cfg(feature = "ws")]
    #[test]
    fn ws_rpc_url_rewrites_unspecified_bind() {
        let v4: SocketAddr = "0.0.0.0:15560".parse().unwrap();
        assert_eq!(ws_rpc_url_for_listen(v4), "ws://127.0.0.1:15560/ws-rpc");
        let v6: SocketAddr = "[::]:15560".parse().unwrap();
        assert_eq!(ws_rpc_url_for_listen(v6), "ws://[::1]:15560/ws-rpc");
    }
}
