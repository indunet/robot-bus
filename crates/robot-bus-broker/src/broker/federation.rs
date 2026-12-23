//! Resolve federation peers from a remote broker API listen address.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use uuid::Uuid;

use crate::discovery::{DiscoverResponse, fetch_discover, normalize_api_base};
pub(super) use crate::local_broker::{InprocRegistration, answer_probe};
use crate::local_broker::{joinable_prefix, verify_ipc as verify_ipc_probes};
use crate::runtime::Context;
use crate::transports::{
    ACTION_BACKEND_CHANNEL, MESSAGE_FED_CHANNEL, SERVICE_BACKEND_CHANNEL,
    inproc_endpoint_with_prefix, ipc_endpoint_in, ipc_supported, tcp_endpoint,
};
use crate::zmq::{Context as ZmqContext, Socket};

use super::action_bus::ActionPeer;
use super::message_bus::MessagePeer;
use super::rpc_link::FED_PROTOCOL;
use super::service_bus::ServicePeer;

/// `--peer` prefix selecting the peer's IPC endpoints (same host only).
pub const IPC_PEER_PREFIX: &str = "ipc+";
pub(super) const AUTO_PEER_PREFIX: &str = "auto+";
const JOIN_CHANNELS: [&str; 3] = [
    MESSAGE_FED_CHANNEL,
    SERVICE_BACKEND_CHANNEL,
    ACTION_BACKEND_CHANNEL,
];

/// Control frames share the queue with data on dedicated federation sockets.
pub(super) fn apply_hwm(socket: &Socket, snd_hwm: i32, rcv_hwm: i32) -> Result<()> {
    const MIN_HWM: i32 = 1024;
    socket
        .set_sndhwm(snd_hwm.max(MIN_HWM))
        .context("federation sndhwm")?;
    socket
        .set_rcvhwm(rcv_hwm.max(MIN_HWM))
        .context("federation rcvhwm")?;
    Ok(())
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

/// ZMQ peer endpoints resolved from a remote broker's `GET /api/v1/discover`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FederationPeerEndpoints {
    pub broker_id: String,
    pub api_url: String,
    pub message: MessagePeer,
    pub service: ServicePeer,
    pub action: ActionPeer,
}

impl FederationPeerEndpoints {
    fn require_join(disc: &DiscoverResponse) -> Result<()> {
        anyhow::ensure!(
            disc.supports_join() && disc.message_fed_port != 0,
            "peer {} requires Join federation support and an enabled message federation port. Upgrade the peer or enable --message-fed-bind",
            disc.broker_id
        );
        anyhow::ensure!(
            disc.federation.iter().any(|cap| cap == FED_PROTOCOL),
            "peer {} does not support Join protocol {FED_PROTOCOL}. Run the same robot-bus version on both brokers",
            disc.broker_id
        );
        super::validate_broker_id(&disc.broker_id)?;
        anyhow::ensure!(!disc.broker_id.is_empty(), "peer has no broker id");
        Ok(())
    }

    fn endpoints(
        disc: &DiscoverResponse,
        api_url: String,
        fed: String,
        service: String,
        action: String,
    ) -> Self {
        let broker_id = disc.broker_id.clone();
        Self {
            api_url,
            message: MessagePeer {
                broker_id: broker_id.clone(),
                fed,
            },
            service: ServicePeer {
                broker_id: broker_id.clone(),
                backend: service,
            },
            action: ActionPeer {
                broker_id: broker_id.clone(),
                backend: action,
            },
            broker_id,
        }
    }

    fn local(disc: &DiscoverResponse, api_base: &str, endpoint: impl Fn(&str) -> String) -> Self {
        Self::endpoints(
            disc,
            normalize_api_base(api_base),
            endpoint(MESSAGE_FED_CHANNEL),
            endpoint(SERVICE_BACKEND_CHANNEL),
            endpoint(ACTION_BACKEND_CHANNEL),
        )
    }

    pub fn from_discover(disc: &DiscoverResponse, api_base: &str) -> Result<Self> {
        Self::require_join(disc)?;
        disc.validate_ports()?;
        let base = normalize_api_base(api_base);
        let host = disc.tcp_host_at(&base)?;
        Ok(Self::endpoints(
            disc,
            base,
            tcp_endpoint(&host, disc.message_fed_port),
            tcp_endpoint(&host, disc.service_backend_port),
            tcp_endpoint(&host, disc.action_backend_port),
        ))
    }

    /// Like [`Self::from_discover`], but connect over the peer's `ipc://` endpoints.
    ///
    /// Fails when the peer advertises no `ipc_dir` (e.g. `--tcp-only`) or its socket
    /// files are not visible here (different host, container, or filesystem namespace).
    pub fn from_discover_ipc(disc: &DiscoverResponse, api_base: &str) -> Result<Self> {
        Self::require_join(disc)?;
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
        for channel in JOIN_CHANNELS {
            let file = Path::new(dir).join(format!("{}.ipc", channel.replace('/', "_")));
            if !file.exists() {
                bail!(
                    "IPC socket {} of peer {} not found on this host; IPC federation needs both \
                     brokers on the same machine and filesystem (drop the {IPC_PEER_PREFIX} prefix to use TCP)",
                    file.display(),
                    disc.broker_id
                );
            }
        }
        Ok(Self::local(disc, api_base, |channel| {
            ipc_endpoint_in(dir, channel)
        }))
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
    FederationPeerEndpoints::require_join(disc)?;
    if let Some(instance) = disc
        .broker_instance
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok())
    {
        if joinable_prefix(context, instance).is_some() {
            return Ok(FederationPeerEndpoints::local(disc, base, |channel| {
                federation_inproc_endpoint(instance, channel)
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
    FederationPeerEndpoints::from_discover(disc, base)
}

fn verify_ipc(context: &ZmqContext, dir: &str, instance: Uuid) -> bool {
    let probes: Vec<_> = JOIN_CHANNELS
        .iter()
        .map(|&channel| (ipc_endpoint_in(dir, channel), channel))
        .collect();
    verify_ipc_probes(context, &probes, &[], instance)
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
            .map_err(|err| anyhow::anyhow!("select transport for auto peer {base}: {err:#}"))?;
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
        let resolved = resolve_peer_from_api(peer)
            .map_err(|err| anyhow::anyhow!("invalid --peer {peer}: {err:#}"))?;
        add_peer(config, resolved);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zmq::{self, SocketType};
    const API: &str = "http://peer.example:15560";

    #[test]
    fn federation_hwm_defaults_to_1024_and_preserves_higher_limits() {
        let context = ZmqContext::new();
        let socket = context.socket(SocketType::DEALER).unwrap();
        apply_hwm(&socket, 8, 8).unwrap();
        assert_eq!(socket.get_sndhwm().unwrap(), 1024);
        assert_eq!(socket.get_rcvhwm().unwrap(), 1024);
        apply_hwm(&socket, 2048, 4096).unwrap();
        assert_eq!(socket.get_sndhwm().unwrap(), 2048);
        assert_eq!(socket.get_rcvhwm().unwrap(), 4096);
    }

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
            message_fed_port: 7,
            federation: vec![
                crate::discovery::FEDERATION_JOIN.into(),
                FED_PROTOCOL.into(),
            ],
            broker_instance: None,
        }
    }

    #[test]
    fn requires_join_current_protocol_and_a_federation_port() {
        let mut old = disc(None);
        old.federation.retain(|cap| cap == FED_PROTOCOL);
        let mut previous = disc(None);
        previous.federation = vec!["join".into(), "rbf1".into()];
        let mut disabled = disc(None);
        disabled.message_fed_port = 0;
        for d in [old, previous, disabled] {
            for result in [
                FederationPeerEndpoints::from_discover(&d, API),
                FederationPeerEndpoints::from_discover_ipc(&d, API),
                select_transport(&ZmqContext::new(), &d, API),
            ] {
                assert!(result.unwrap_err().to_string().contains("Join"));
            }
        }
    }

    #[test]
    fn rejects_ambiguous_peer_id_before_selecting_transport() {
        let mut peer = disc(None);
        peer.broker_id = "rack,a".into();
        let err = select_transport(&ZmqContext::new(), &peer, API).unwrap_err();
        assert!(err.to_string().contains("comma"));
    }

    #[test]
    fn tcp_peers_use_discovery_host_only_without_an_override() {
        let mut disc = disc(None);
        let automatic = FederationPeerEndpoints::from_discover(&disc, API).unwrap();
        assert_eq!(automatic.api_url, API);
        assert_eq!(automatic.message.fed, "tcp://peer.example:7");
        assert_eq!(automatic.service.backend, "tcp://peer.example:4");
        assert_eq!(automatic.action.backend, "tcp://peer.example:6");
        disc.advertise_host = Some("192.0.2.9".into());
        let explicit = FederationPeerEndpoints::from_discover(&disc, API).unwrap();
        assert_eq!(explicit.message.fed, "tcp://192.0.2.9:7");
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
        disc.broker_instance = Some(instance.to_string());
        let tcp = FederationPeerEndpoints::from_discover(&disc, API).unwrap();
        assert_eq!(select_transport(&context, &disc, API).unwrap(), tcp);

        registration.set_joinable(true);
        let local = select_transport(&context.clone(), &disc, API).unwrap();
        assert_eq!(
            local.message.fed,
            federation_inproc_endpoint(instance, MESSAGE_FED_CHANNEL)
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
        disc.broker_instance = Some(instance.to_string());
        let tcp = FederationPeerEndpoints::from_discover(&disc, API).unwrap();
        assert_eq!(select_transport(&ctx, &disc, API).unwrap(), tcp);
        done.send(()).unwrap();
        server.join().unwrap();

        // Older peers don't supply an instance, so Auto preserves TCP join behavior.
        disc.broker_instance = None;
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
        for channel in JOIN_CHANNELS {
            std::fs::write(
                dir.path()
                    .join(format!("{}.ipc", channel.replace('/', "_"))),
                b"",
            )
            .unwrap();
        }
        let path = dir.path().to_str().unwrap().to_owned();
        let p = FederationPeerEndpoints::from_discover_ipc(&disc(Some(path.clone())), API).unwrap();
        assert_eq!(p.message.fed, ipc_endpoint_in(&path, MESSAGE_FED_CHANNEL));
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
