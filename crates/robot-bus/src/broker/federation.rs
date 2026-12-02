//! Resolve federation peers from a remote broker API listen address.

use std::path::{Component, Path};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use uuid::Uuid;

use crate::discovery::{DiscoverResponse, fetch_discover, normalize_api_base};
use crate::runtime::Context;
use crate::transports::{
    ACTION_BACKEND_CHANNEL, MESSAGE_FED_CHANNEL, SERVICE_BACKEND_CHANNEL, XPUB_CHANNEL,
    XSUB_CHANNEL, inproc_endpoint_with_prefix, ipc_endpoint_in, ipc_supported, tcp_endpoint,
};
use crate::zmq::{self, Context as ZmqContext, Socket, SocketType};

use super::action_bus::ActionPeer;
use super::message_bus::MessagePeer;
use super::service_bus::ServicePeer;

/// `--peer` prefix selecting the peer's IPC endpoints (same host only).
pub const IPC_PEER_PREFIX: &str = "ipc+";
pub(super) const AUTO_PEER_PREFIX: &str = "auto+";
const PROBE: &[u8] = b"RBUS_FED_PROBE_V1";
const PROBE_ACK: &[u8] = b"RBUS_FED_PROBE_ACK_V1";
const PROBE_TIMEOUT: Duration = Duration::from_millis(350);
const JOIN_CHANNELS: [&str; 3] = [
    MESSAGE_FED_CHANNEL,
    SERVICE_BACKEND_CHANNEL,
    ACTION_BACKEND_CHANNEL,
];

// Keep the default inproc namespace for the first broker in each context.
// Reservations cover startup as well, so concurrent starts can't choose the same prefix.
static LOCAL_BROKERS: Mutex<Vec<LocalBroker>> = Mutex::new(Vec::new());

struct LocalBroker {
    context: ZmqContext,
    instance: Uuid,
    prefix: String,
    joinable: bool,
}

pub(super) struct InprocRegistration {
    pub(super) instance: Uuid,
    pub(super) prefix: String,
}

impl InprocRegistration {
    pub(super) fn reserve(context: &ZmqContext, instance: Uuid) -> Self {
        let mut brokers = LOCAL_BROKERS.lock().unwrap();
        let prefix = if brokers
            .iter()
            .any(|b| b.context.same_context(context) && b.prefix == "robot_bus")
        {
            format!("robot_bus/{}", instance.simple())
        } else {
            "robot_bus".to_owned()
        };
        brokers.push(LocalBroker {
            context: context.clone(),
            instance,
            prefix: prefix.clone(),
            joinable: false,
        });
        Self { instance, prefix }
    }

    pub(super) fn set_joinable(&self, joinable: bool) {
        let mut brokers = LOCAL_BROKERS.lock().unwrap();
        if let Some(broker) = brokers.iter_mut().find(|b| b.instance == self.instance) {
            broker.joinable = joinable;
        }
    }
}

impl Drop for InprocRegistration {
    fn drop(&mut self) {
        let mut brokers = LOCAL_BROKERS.lock().unwrap();
        if let Some(idx) = brokers.iter().position(|b| b.instance == self.instance) {
            let broker = brokers.swap_remove(idx);
            drop(brokers);
            drop(broker);
        }
    }
}

fn federation_inproc_endpoint(instance: Uuid, channel: &str) -> String {
    inproc_endpoint_with_prefix(&format!("robot_bus/fed/{}", instance.simple()), channel)
}

/// Keep the existing client-facing alias, but never reuse an auto peer's address
/// for another broker instance, even after releasing the default client prefix.
pub(super) fn bind_inproc_join(
    socket: &Socket,
    bind_aliases: bool,
    instance: Option<Uuid>,
    channel: &str,
) -> Result<()> {
    if let Some(instance) = instance.filter(|_| bind_aliases) {
        let endpoint = federation_inproc_endpoint(instance, channel);
        socket
            .bind(&endpoint)
            .with_context(|| format!("bind {endpoint}"))?;
    }
    Ok(())
}

/// Consume this control message without creating a join, worker, or routing entry.
pub(super) fn answer_probe(
    router: &Socket,
    frames: &[Vec<u8>],
    instance: Option<Uuid>,
    channel: &str,
) -> bool {
    if frames.get(1).is_none_or(|f| f != PROBE) {
        return false;
    }
    if let (Some(instance), [identity, _, nonce]) = (instance, frames) {
        if nonce.len() == 16 {
            let _ = router.send_multipart(
                [
                    identity.as_slice(),
                    PROBE_ACK,
                    nonce.as_slice(),
                    instance.as_bytes(),
                    channel.as_bytes(),
                ],
                zmq::DONTWAIT,
            );
        }
    }
    true
}

/// ZMQ peer endpoints resolved from a remote broker's `GET /api/v1/discover`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FederationPeerEndpoints {
    pub broker_id: String,
    pub api_url: String,
    /// The peer supports one-sided join (`federation: ["join"]` in discover).
    pub join: bool,
    pub message: MessagePeer,
    pub service: ServicePeer,
    pub action: ActionPeer,
}

impl FederationPeerEndpoints {
    fn local(disc: &DiscoverResponse, api_base: &str, endpoint: impl Fn(&str) -> String) -> Self {
        Self {
            broker_id: disc.broker_id.clone(),
            api_url: api_base.to_owned(),
            join: true,
            message: MessagePeer {
                xpub: endpoint(XPUB_CHANNEL),
                xsub: endpoint(XSUB_CHANNEL),
                broker_id: disc.broker_id.clone(),
                fed: Some(endpoint(MESSAGE_FED_CHANNEL)),
            },
            service: ServicePeer {
                backend: endpoint(SERVICE_BACKEND_CHANNEL),
                broker_id: disc.broker_id.clone(),
                join: true,
            },
            action: ActionPeer {
                backend: endpoint(ACTION_BACKEND_CHANNEL),
                broker_id: disc.broker_id.clone(),
                join: true,
            },
        }
    }

    pub fn from_discover(disc: &DiscoverResponse, api_base: &str) -> Result<Self> {
        disc.validate_ports()?;
        let base = normalize_api_base(api_base);
        let host = disc.tcp_host_at(&base)?;
        let endpoint = |port| tcp_endpoint(&host, port);
        let join = disc.supports_join();
        Ok(Self {
            broker_id: disc.broker_id.clone(),
            api_url: base,
            join,
            message: MessagePeer {
                xpub: endpoint(disc.message_xpub_port),
                xsub: endpoint(disc.message_xsub_port),
                broker_id: disc.broker_id.clone(),
                fed: (join && disc.message_fed_port != 0).then(|| endpoint(disc.message_fed_port)),
            },
            service: ServicePeer {
                backend: endpoint(disc.service_backend_port),
                broker_id: disc.broker_id.clone(),
                join,
            },
            action: ActionPeer {
                backend: endpoint(disc.action_backend_port),
                broker_id: disc.broker_id.clone(),
                join,
            },
        })
    }

    /// Like [`Self::from_discover`], but connect over the peer's `ipc://` endpoints.
    ///
    /// Fails when the peer advertises no `ipc_dir` (e.g. `--tcp-only`) or its socket
    /// files are not visible here (different host, container, or filesystem namespace).
    pub fn from_discover_ipc(disc: &DiscoverResponse, api_base: &str) -> Result<Self> {
        let dir = disc
            .ipc_dir
            .as_deref()
            .filter(|d| !d.is_empty())
            .with_context(|| {
                format!(
                    "peer {} advertises no IPC endpoints (started with --tcp-only?)",
                    disc.broker_id
                )
            })?;
        let join = disc.supports_join();
        let endpoint = |channel: &str| -> Result<String> {
            let file = Path::new(dir).join(format!("{}.ipc", channel.replace('/', "_")));
            if !file.exists() {
                bail!(
                    "IPC socket {} of peer {} not found on this host; IPC federation needs both \
                     brokers on the same machine and filesystem (drop the {IPC_PEER_PREFIX} prefix to use TCP)",
                    file.display(),
                    disc.broker_id
                );
            }
            Ok(ipc_endpoint_in(dir, channel))
        };
        Ok(Self {
            broker_id: disc.broker_id.clone(),
            api_url: normalize_api_base(api_base),
            join,
            message: MessagePeer {
                xpub: endpoint(XPUB_CHANNEL)?,
                xsub: endpoint(XSUB_CHANNEL)?,
                broker_id: disc.broker_id.clone(),
                fed: if join && disc.message_fed_port != 0 {
                    Some(endpoint(MESSAGE_FED_CHANNEL)?)
                } else {
                    None
                },
            },
            service: ServicePeer {
                backend: endpoint(SERVICE_BACKEND_CHANNEL)?,
                broker_id: disc.broker_id.clone(),
                join,
            },
            action: ActionPeer {
                backend: endpoint(ACTION_BACKEND_CHANNEL)?,
                broker_id: disc.broker_id.clone(),
                join,
            },
        })
    }
}

/// Resolve federation peers from a remote broker API (`host:port` or URL).
///
/// With the [`IPC_PEER_PREFIX`] (`ipc+host:port`), the API is still reached over
/// HTTP but the ZMQ links use the peer's IPC endpoints.
pub fn resolve_peer_from_api(api: &str) -> Result<FederationPeerEndpoints> {
    let (use_ipc, api) = match api.strip_prefix(IPC_PEER_PREFIX) {
        Some(rest) => (true, rest),
        None => (false, api),
    };
    let base = normalize_api_base(api);
    let disc = fetch_discover(&base, std::time::Duration::from_secs(3))
        .with_context(|| format!("resolve peer from API {base}"))?;
    if use_ipc {
        FederationPeerEndpoints::from_discover_ipc(&disc, &base)
    } else {
        FederationPeerEndpoints::from_discover(&disc, &base)
    }
}

fn select_transport(
    context: &ZmqContext,
    disc: &DiscoverResponse,
    base: &str,
) -> Result<FederationPeerEndpoints> {
    if disc.supports_join() && disc.message_fed_port != 0 {
        if let Some(instance) = disc
            .federation_instance
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
        {
            let prefix = LOCAL_BROKERS
                .lock()
                .unwrap()
                .iter()
                .find(|b| b.joinable && b.instance == instance && b.context.same_context(context))
                .map(|b| b.prefix.clone());
            if let Some(prefix) = prefix {
                return Ok(FederationPeerEndpoints::local(disc, base, |channel| {
                    if JOIN_CHANNELS.contains(&channel) {
                        federation_inproc_endpoint(instance, channel)
                    } else {
                        inproc_endpoint_with_prefix(&prefix, channel)
                    }
                }));
            }
            if let Some(dir) = disc.ipc_dir.as_deref().filter(|_| ipc_supported()) {
                if verify_ipc(context, dir, instance) {
                    return Ok(FederationPeerEndpoints::local(disc, base, |channel| {
                        ipc_endpoint_in(dir, channel)
                    }));
                }
            }
        }
    }
    FederationPeerEndpoints::from_discover(disc, base)
}

fn is_local_socket(endpoint: &str) -> bool {
    let path = Path::new(endpoint.strip_prefix("ipc://").expect("IPC endpoint"));
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    let Ok(metadata) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        metadata.file_type().is_socket()
    }
    #[cfg(not(unix))]
    {
        !metadata.is_dir() && !metadata.file_type().is_symlink()
    }
}

fn verify_ipc(context: &ZmqContext, dir: &str, instance: Uuid) -> bool {
    let endpoints = JOIN_CHANNELS.map(|channel| ipc_endpoint_in(dir, channel));
    if !endpoints.iter().all(|ep| is_local_socket(ep)) {
        return false;
    }
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let verify = || -> Result<bool> {
        let sockets: Vec<_> = endpoints
            .iter()
            .map(|endpoint| {
                let socket = context.socket(SocketType::DEALER)?;
                socket.set_linger(0)?;
                socket.set_immediate(true)?;
                socket.connect(endpoint)?;
                Ok::<_, zmq::Error>(socket)
            })
            .collect::<std::result::Result<_, _>>()?;
        for (socket, channel) in sockets.iter().zip(JOIN_CHANNELS) {
            let nonce = Uuid::new_v4();
            let remaining_ms = || {
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as i64
            };
            if socket.poll(zmq::POLLOUT, remaining_ms())? == 0 {
                return Ok(false);
            }
            socket.send_multipart([PROBE, nonce.as_bytes()], zmq::DONTWAIT)?;
            if socket.poll(zmq::POLLIN, remaining_ms())? == 0 {
                return Ok(false);
            }
            let frames = socket.recv_multipart(zmq::DONTWAIT)?;
            if !matches!(frames.as_slice(), [ack, echoed, id, bus]
                if ack == PROBE_ACK && echoed == nonce.as_bytes() && id == instance.as_bytes()
                    && bus == channel.as_bytes())
            {
                return Ok(false);
            }
        }
        Ok(true)
    };
    verify().unwrap_or(false)
}

pub(super) fn apply_auto_peers(
    context: &Context,
    config: &mut super::RobotBusConfig,
) -> Result<()> {
    for api in std::mem::take(&mut config.auto_peers) {
        let base = normalize_api_base(&api);
        let disc = fetch_discover(&base, Duration::from_secs(3))
            .with_context(|| format!("resolve auto peer from API {base}"))?;
        if config
            .message
            .peers
            .iter()
            .any(|p| p.broker_id == disc.broker_id)
            && config
                .service
                .peers
                .iter()
                .any(|p| p.broker_id == disc.broker_id)
            && config
                .action
                .peers
                .iter()
                .any(|p| p.broker_id == disc.broker_id)
        {
            log::debug!("ignoring duplicate auto peer {}", disc.broker_id);
            continue;
        }
        let peer = select_transport(context.zmq(), &disc, &base)
            .with_context(|| format!("select transport for auto peer {base}"))?;
        log::info!(
            "federation auto peer {} -> {}",
            peer.broker_id,
            peer.service.backend
        );
        add_peer(config, peer);
    }
    Ok(())
}

fn add_peer(config: &mut super::RobotBusConfig, resolved: FederationPeerEndpoints) {
    if !resolved.join {
        log::warn!(
            "peer {} ({}) does not support one-sided join: it only sees this broker \
             if --peer is configured on both brokers (topics also need this broker to have \
             local subscribers)",
            resolved.broker_id,
            resolved.api_url,
        );
    }
    config.message.peers.push(resolved.message);
    config.service.peers.push(resolved.service);
    config.action.peers.push(resolved.action);
}

/// Apply `--peer` API URLs onto a [`super::RobotBusConfig`] (message/service/action peers).
pub fn apply_api_peers(config: &mut super::RobotBusConfig, peers: &[String]) -> Result<()> {
    for peer in peers {
        if let Some(api) = peer.strip_prefix(AUTO_PEER_PREFIX) {
            anyhow::ensure!(!api.trim().is_empty(), "--peer auto+ needs an API address");
            config.auto_peers.push(api.to_owned());
            continue;
        }
        let resolved =
            resolve_peer_from_api(peer).with_context(|| format!("invalid --peer {peer}"))?;
        add_peer(config, resolved);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const API: &str = "http://peer.example:15560";

    fn disc(ipc_dir: Option<String>) -> DiscoverResponse {
        DiscoverResponse {
            broker_id: "broker-b".into(),
            domain_id: 0,
            advertise_host: None,
            message_xsub_port: 1,
            message_xpub_port: 2,
            service_frontend_port: 3,
            service_backend_port: 4,
            action_frontend_port: 5,
            action_backend_port: 6,
            ipc_dir,
            inproc_prefix: None,
            message_fed_port: 0,
            federation: Vec::new(),
            federation_instance: None,
        }
    }

    #[test]
    fn tcp_peers_use_discovery_host_only_without_an_override() {
        let mut disc = disc(None);
        let automatic = FederationPeerEndpoints::from_discover(&disc, API).unwrap();
        assert_eq!(automatic.api_url, API);
        assert_eq!(automatic.message.xpub, "tcp://peer.example:2");
        assert_eq!(automatic.message.xsub, "tcp://peer.example:1");
        assert_eq!(automatic.service.backend, "tcp://peer.example:4");
        assert_eq!(automatic.action.backend, "tcp://peer.example:6");
        disc.advertise_host = Some("192.0.2.9".into());
        let explicit = FederationPeerEndpoints::from_discover(&disc, API).unwrap();
        assert_eq!(explicit.message.xpub, "tcp://192.0.2.9:2");
    }

    #[test]
    fn local_inproc_registration_is_scoped_to_live_context_and_instance() {
        let context = ZmqContext::new();
        let instance = Uuid::new_v4();
        let registration = InprocRegistration::reserve(&context, instance);
        let second = InprocRegistration::reserve(&context, Uuid::new_v4());
        assert_eq!(registration.prefix, "robot_bus");
        assert_ne!(registration.prefix, second.prefix);

        let mut disc = disc(None);
        disc.message_fed_port = 7;
        disc.federation
            .push(crate::discovery::FEDERATION_JOIN.into());
        disc.federation_instance = Some(instance.to_string());
        let tcp = FederationPeerEndpoints::from_discover(&disc, API).unwrap();
        assert_eq!(select_transport(&context, &disc, API).unwrap(), tcp);

        registration.set_joinable(true);
        let local = select_transport(&context.clone(), &disc, API).unwrap();
        assert_eq!(
            local.message.fed,
            Some(federation_inproc_endpoint(instance, MESSAGE_FED_CHANNEL))
        );
        assert_eq!(
            local.service.backend,
            federation_inproc_endpoint(instance, SERVICE_BACKEND_CHANNEL)
        );
        assert_eq!(
            local.action.backend,
            federation_inproc_endpoint(instance, ACTION_BACKEND_CHANNEL)
        );
        assert_eq!(
            select_transport(&ZmqContext::new(), &disc, API).unwrap(),
            tcp
        );

        drop(registration);
        assert_eq!(select_transport(&context, &disc, API).unwrap(), tcp);
        assert_eq!(
            InprocRegistration::reserve(&context, Uuid::new_v4()).prefix,
            "robot_bus"
        );
    }

    #[test]
    fn auto_falls_back_as_a_bundle_when_one_ipc_socket_is_wrong() {
        if !ipc_supported() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let instance = Uuid::new_v4();
        let ctx = ZmqContext::new();
        let sockets = JOIN_CHANNELS.map(|channel| {
            let socket = ctx.socket(SocketType::ROUTER).unwrap();
            socket.set_linger(0).unwrap();
            socket.bind(&ipc_endpoint_in(path, channel)).unwrap();
            socket
        });
        let (done, keep_bound) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            for (socket, channel) in sockets.iter().zip(JOIN_CHANNELS) {
                assert_eq!(socket.poll(zmq::POLLIN, 3_000).unwrap(), 1);
                let frames = socket.recv_multipart(0).unwrap();
                let id = if channel == ACTION_BACKEND_CHANNEL {
                    Uuid::new_v4()
                } else {
                    instance
                };
                assert!(answer_probe(socket, &frames, Some(id), channel));
            }
            keep_bound.recv().unwrap();
        });
        let mut disc = disc(Some(path.into()));
        disc.message_fed_port = 7;
        disc.federation
            .push(crate::discovery::FEDERATION_JOIN.into());
        disc.federation_instance = Some(instance.to_string());
        let tcp = FederationPeerEndpoints::from_discover(&disc, API).unwrap();
        assert_eq!(select_transport(&ctx, &disc, API).unwrap(), tcp);
        done.send(()).unwrap();
        server.join().unwrap();

        // Older peers don't supply an instance, so Auto preserves TCP join behavior.
        disc.federation_instance = None;
        assert_eq!(select_transport(&ctx, &disc, API).unwrap(), tcp);
    }

    #[test]
    fn ipc_requires_advertised_dir() {
        let err = FederationPeerEndpoints::from_discover_ipc(&disc(None), API).unwrap_err();
        assert!(err.to_string().contains("--tcp-only"), "{err}");
    }

    #[test]
    fn ipc_requires_local_socket_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap().to_owned();
        let err = FederationPeerEndpoints::from_discover_ipc(&disc(Some(path)), API).unwrap_err();
        assert!(err.to_string().contains("not found on this host"), "{err}");
    }

    #[test]
    fn ipc_uses_peer_dir_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        for channel in [
            XPUB_CHANNEL,
            XSUB_CHANNEL,
            SERVICE_BACKEND_CHANNEL,
            ACTION_BACKEND_CHANNEL,
        ] {
            std::fs::write(
                dir.path()
                    .join(format!("{}.ipc", channel.replace('/', "_"))),
                b"",
            )
            .unwrap();
        }
        let path = dir.path().to_str().unwrap().to_owned();
        let p = FederationPeerEndpoints::from_discover_ipc(&disc(Some(path.clone())), API).unwrap();
        assert_eq!(p.message.xpub, ipc_endpoint_in(&path, XPUB_CHANNEL));
        assert_eq!(p.message.xsub, ipc_endpoint_in(&path, XSUB_CHANNEL));
        assert_eq!(
            p.service.backend,
            ipc_endpoint_in(&path, SERVICE_BACKEND_CHANNEL)
        );
        assert_eq!(
            p.action.backend,
            ipc_endpoint_in(&path, ACTION_BACKEND_CHANNEL)
        );
        assert_eq!(p.service.broker_id, "broker-b");
    }
}
