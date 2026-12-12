//! HTTP API broker discovery (control plane).
//!
//! Brokers expose [`GET /api/v1/discover`](crate::discovery::DiscoverResponse) on the
//! API listen port (default `15560`). Clients combine that JSON with the API
//! base URL they contacted, then
//! [`BrokerAnnouncement::apply`] fills location fields on a user-chosen
//! [`crate::NodeOptions`] transport (`tcp` / `ipc` / `inproc` / `ws`). With the
//! default `auto` transport, discovery also picks `inproc`, `ipc` or `tcp` (see
//! [`NodeOptions::discover`]).

mod config;
mod http;
mod net;

use crate::errors::{BusError, Result};
use crate::local_broker::{is_loopback_host, local_prefix, verify_ipc};
use crate::robot_bus_interfaces::msg::v1::TcpPorts;
use crate::runtime::NodeOptions;
use crate::transports::{
    ACTION_BACKEND_CHANNEL, ACTION_FRONTEND_CHANNEL, SERVICE_BACKEND_CHANNEL,
    SERVICE_FRONTEND_CHANNEL, XPUB_CHANNEL, XSUB_CHANNEL, inproc_endpoint_with_prefix,
    ipc_endpoint_in, tcp_endpoint,
};
use crate::zmq::Context as ZmqContext;
#[doc(hidden)]
pub use config::DiscoveryConfig;
pub use config::{
    DEFAULT_API_DISCOVER_PATH, DEFAULT_DISCOVERY_TIMEOUT, DEFAULT_WS_RPC_PATH, DiscoverOpts,
    with_ws_rpc_path,
};
#[doc(hidden)]
pub use http::normalize_api_base;
pub use http::{DiscoverResponse, FEDERATION_JOIN, fetch_discover};
#[doc(hidden)]
pub use net::tcp_port_from_bind;
#[doc(hidden)]
pub use net::{explicit_advertise_host, is_specific_tcp_bind};

/// Broker endpoints resolved from the HTTP discovery response and API URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrokerAnnouncement {
    pub broker_id: String,
    pub domain_id: u32,
    pub advertise_host: String,
    pub tcp: Option<TcpPorts>,
    pub ipc_dir: Option<String>,
    pub inproc_prefix: Option<String>,
    pub ws_url: Option<String>,
    pub api_url: Option<String>,
}

/// Client wait: HTTP GET `/api/v1/discover` on the broker API port.
pub fn wait(opts: DiscoverOpts) -> Result<BrokerAnnouncement> {
    http::wait(opts)
}

impl BrokerAnnouncement {
    /// Fill location fields on `opts` while keeping the user's chosen transport.
    ///
    /// Explicit endpoint fields already set on `opts` are left unchanged. An `auto`
    /// transport resolves to `tcp` here: without the discover response the broker
    /// instance can't be verified, so `ipc` / `inproc` are never chosen.
    pub fn apply(&self, mut opts: NodeOptions) -> Result<NodeOptions> {
        match opts.transport.as_str() {
            "tcp" => self.apply_tcp(&mut opts)?,
            "auto" => {
                self.apply_tcp(&mut opts)?;
                opts.transport = "tcp".into();
            }
            "ipc" => self.apply_ipc(&mut opts)?,
            "inproc" => self.apply_inproc(&mut opts)?,
            "ws" => {
                self.apply_ws(&mut opts)?;
                opts.transport = "ws".into();
            }
            other => {
                return Err(BusError::Protocol(format!(
                    "discovery apply: unknown transport {other:?}"
                )));
            }
        }
        if opts.api_url.is_none() {
            if let Some(url) = self.api_url.clone() {
                opts.api_url = Some(url);
            }
        }
        Ok(opts)
    }

    fn apply_tcp(&self, opts: &mut NodeOptions) -> Result<()> {
        let tcp = self
            .tcp
            .as_ref()
            .ok_or_else(|| BusError::Protocol("discovery announce missing tcp ports".into()))?;
        opts.host = self.advertise_host.clone();
        if opts.message_xsub.is_none() {
            opts.message_xsub = Some(tcp_endpoint(
                &self.advertise_host,
                port_u16(tcp.message_xsub, "message_xsub")?,
            ));
        }
        if opts.message_xpub.is_none() {
            opts.message_xpub = Some(tcp_endpoint(
                &self.advertise_host,
                port_u16(tcp.message_xpub, "message_xpub")?,
            ));
        }
        if opts.service_frontend.is_none() {
            opts.service_frontend = Some(tcp_endpoint(
                &self.advertise_host,
                port_u16(tcp.service_frontend, "service_frontend")?,
            ));
        }
        if opts.service_backend.is_none() {
            opts.service_backend = Some(tcp_endpoint(
                &self.advertise_host,
                port_u16(tcp.service_backend, "service_backend")?,
            ));
        }
        if opts.action_frontend.is_none() {
            opts.action_frontend = Some(tcp_endpoint(
                &self.advertise_host,
                port_u16(tcp.action_frontend, "action_frontend")?,
            ));
        }
        if opts.action_backend.is_none() {
            opts.action_backend = Some(tcp_endpoint(
                &self.advertise_host,
                port_u16(tcp.action_backend, "action_backend")?,
            ));
        }
        Ok(())
    }

    fn apply_ipc(&self, opts: &mut NodeOptions) -> Result<()> {
        let dir = self.ipc_dir.as_deref().ok_or_else(|| {
            BusError::Protocol(
                "discovery announce has no ipc_dir (broker may be --tcp-only)".into(),
            )
        })?;
        if opts.message_xsub.is_none() {
            opts.message_xsub = Some(ipc_endpoint_in(dir, XSUB_CHANNEL));
        }
        if opts.message_xpub.is_none() {
            opts.message_xpub = Some(ipc_endpoint_in(dir, XPUB_CHANNEL));
        }
        if opts.service_frontend.is_none() {
            opts.service_frontend = Some(ipc_endpoint_in(dir, SERVICE_FRONTEND_CHANNEL));
        }
        if opts.service_backend.is_none() {
            opts.service_backend = Some(ipc_endpoint_in(dir, SERVICE_BACKEND_CHANNEL));
        }
        if opts.action_frontend.is_none() {
            opts.action_frontend = Some(ipc_endpoint_in(dir, ACTION_FRONTEND_CHANNEL));
        }
        if opts.action_backend.is_none() {
            opts.action_backend = Some(ipc_endpoint_in(dir, ACTION_BACKEND_CHANNEL));
        }
        Ok(())
    }

    fn apply_inproc(&self, opts: &mut NodeOptions) -> Result<()> {
        let prefix = self.inproc_prefix.as_deref().ok_or_else(|| {
            BusError::Protocol(
                "discovery announce has no inproc_prefix (broker may be --tcp-only)".into(),
            )
        })?;
        if opts.message_xsub.is_none() {
            opts.message_xsub = Some(inproc_endpoint_with_prefix(prefix, XSUB_CHANNEL));
        }
        if opts.message_xpub.is_none() {
            opts.message_xpub = Some(inproc_endpoint_with_prefix(prefix, XPUB_CHANNEL));
        }
        if opts.service_frontend.is_none() {
            opts.service_frontend = Some(inproc_endpoint_with_prefix(
                prefix,
                SERVICE_FRONTEND_CHANNEL,
            ));
        }
        if opts.service_backend.is_none() {
            opts.service_backend =
                Some(inproc_endpoint_with_prefix(prefix, SERVICE_BACKEND_CHANNEL));
        }
        if opts.action_frontend.is_none() {
            opts.action_frontend =
                Some(inproc_endpoint_with_prefix(prefix, ACTION_FRONTEND_CHANNEL));
        }
        if opts.action_backend.is_none() {
            opts.action_backend = Some(inproc_endpoint_with_prefix(prefix, ACTION_BACKEND_CHANNEL));
        }
        Ok(())
    }

    fn apply_ws(&self, opts: &mut NodeOptions) -> Result<()> {
        let url = self.ws_url.as_deref().ok_or_else(|| {
            BusError::Protocol("discovery announce has no WebSocket API URL".into())
        })?;
        if opts.ws_url.is_none() {
            opts.ws_url = Some(url.to_string());
        }
        Ok(())
    }
}

fn port_u16(port: u32, name: &str) -> Result<u16> {
    u16::try_from(port)
        .map_err(|_| BusError::Protocol(format!("discovery announce invalid {name} port {port}")))
}

impl NodeOptions {
    /// Wait for a broker discover response, then apply it onto this options value.
    ///
    /// For the `auto` transport the endpoints of one transport are chosen and
    /// `transport` is set to it (`ipc` or `tcp`; `inproc` needs a shared
    /// [`crate::Context`], which only a [`crate::Node`] has).
    pub fn discover(self, opts: DiscoverOpts) -> Result<Self> {
        self.discover_in(opts, None)
    }

    pub(crate) fn discover_in(
        self,
        opts: DiscoverOpts,
        context: Option<&ZmqContext>,
    ) -> Result<Self> {
        let (disc, base) = http::fetch_response(&opts)?;
        self.apply_response(&disc, &base, context)
    }

    /// Resolve `auto` from endpoint fields the caller already filled in.
    ///
    /// Such nodes never run discovery, so nothing else would replace `"auto"`.
    pub(crate) fn settle_explicit_transport(&mut self) {
        if self.is_auto() {
            if let Some(transport) = explicit_transport(self) {
                self.transport = transport.into();
            }
        }
    }

    /// Apply a fetched discover response; `auto` picks `inproc`, `ipc` or `tcp`.
    pub(crate) fn apply_response(
        mut self,
        disc: &DiscoverResponse,
        base: &str,
        context: Option<&ZmqContext>,
    ) -> Result<Self> {
        let mut ann = disc.to_announcement(base)?;
        if self.is_auto() {
            self.transport = choose_transport(&self, disc, &mut ann, base, context).into();
        }
        ann.apply(self)
    }
}

/// Transport implied by already filled endpoint fields (`auto` never overrides them).
fn explicit_transport(opts: &NodeOptions) -> Option<&'static str> {
    let endpoint = [
        &opts.message_xsub,
        &opts.message_xpub,
        &opts.service_frontend,
        &opts.service_backend,
        &opts.action_frontend,
        &opts.action_backend,
    ]
    .into_iter()
    .flatten()
    .next()?;
    Some(if endpoint.starts_with("ipc://") {
        "ipc"
    } else if endpoint.starts_with("inproc://") {
        "inproc"
    } else {
        "tcp"
    })
}

/// Pick the fastest transport that provably reaches this broker; fall back to TCP.
///
/// `inproc` needs the broker to live in `context`; `ipc` needs its socket files on this
/// host, proven by probing the broker's client sockets for the advertised instance.
/// Remote hosts and brokers that don't advertise an instance (older versions) use TCP.
fn choose_transport(
    opts: &NodeOptions,
    disc: &DiscoverResponse,
    ann: &mut BrokerAnnouncement,
    base: &str,
    context: Option<&ZmqContext>,
) -> &'static str {
    if let Some(transport) = explicit_transport(opts) {
        return transport;
    }
    let local = url::Url::parse(base)
        .ok()
        .and_then(|url| url.host_str().map(is_loopback_host))
        .unwrap_or(false);
    let instance = disc
        .broker_instance
        .as_deref()
        .and_then(|s| uuid::Uuid::parse_str(s).ok());
    let (true, Some(instance)) = (local, instance) else {
        return "tcp";
    };
    if let Some(prefix) = context.and_then(|ctx| local_prefix(ctx, instance)) {
        ann.inproc_prefix = Some(prefix);
        return "inproc";
    }
    if let Some(dir) = ann
        .ipc_dir
        .as_deref()
        .filter(|_| crate::transports::ipc_supported())
    {
        let private;
        let ctx = match context {
            Some(ctx) => ctx,
            None => {
                private = ZmqContext::new();
                &private
            }
        };
        let probes = [
            (
                ipc_endpoint_in(dir, SERVICE_FRONTEND_CHANNEL),
                SERVICE_FRONTEND_CHANNEL,
            ),
            (
                ipc_endpoint_in(dir, ACTION_FRONTEND_CHANNEL),
                ACTION_FRONTEND_CHANNEL,
            ),
        ];
        let files = [
            XSUB_CHANNEL,
            XPUB_CHANNEL,
            SERVICE_BACKEND_CHANNEL,
            ACTION_BACKEND_CHANNEL,
        ]
        .map(|channel| ipc_endpoint_in(dir, channel));
        if verify_ipc(ctx, &probes, &files, instance) {
            return "ipc";
        }
    }
    "tcp"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(instance: Option<&str>, ipc_dir: Option<&str>) -> DiscoverResponse {
        serde_json::from_value(serde_json::json!({
            "brokerId": "broker",
            "messageXsubPort": 15580,
            "messageXpubPort": 15581,
            "serviceFrontendPort": 15662,
            "serviceBackendPort": 15663,
            "actionFrontendPort": 15664,
            "actionBackendPort": 15665,
            "brokerInstance": instance,
            "ipcDir": ipc_dir,
        }))
        .unwrap()
    }

    fn transport_for(disc: &DiscoverResponse, base: &str) -> String {
        NodeOptions::auto()
            .apply_response(disc, base, None)
            .unwrap()
            .transport
    }

    #[test]
    fn auto_uses_tcp_for_remote_hosts_and_unverifiable_brokers() {
        let instance = uuid::Uuid::new_v4().to_string();
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().to_str().unwrap();
        // Remote API host: never look at local sockets.
        let disc = response(Some(&instance), Some(dir));
        assert_eq!(transport_for(&disc, "http://robot.example:15560"), "tcp");
        // Older broker without an instance id: nothing to verify against.
        let disc = response(None, Some(dir));
        assert_eq!(transport_for(&disc, "http://127.0.0.1:15560"), "tcp");
        // No IPC directory advertised (--tcp-only).
        let disc = response(Some(&instance), None);
        assert_eq!(transport_for(&disc, "http://127.0.0.1:15560"), "tcp");
        // IPC directory without sockets (other host / container / stale advert).
        let disc = response(Some(&instance), Some(dir));
        assert_eq!(transport_for(&disc, "http://127.0.0.1:15560"), "tcp");
    }

    #[test]
    fn auto_keeps_explicit_endpoints_and_tcp_applies_without_a_response() {
        let disc = response(Some(&uuid::Uuid::new_v4().to_string()), Some("/tmp/rb-x"));
        let explicit = NodeOptions {
            service_frontend: Some("ipc:///tmp/rb/service_bus_frontend.ipc".into()),
            ..NodeOptions::auto()
        };
        let applied = explicit
            .apply_response(&disc, "http://127.0.0.1:15560", None)
            .unwrap();
        assert_eq!(applied.transport, "ipc");
        assert_eq!(
            applied.service_frontend.as_deref(),
            Some("ipc:///tmp/rb/service_bus_frontend.ipc")
        );

        let ann = disc.to_announcement("http://127.0.0.1:15560").unwrap();
        let applied = ann.apply(NodeOptions::auto()).unwrap();
        assert_eq!(applied.transport, "tcp");
        assert_eq!(
            applied.message_xsub_endpoint().unwrap(),
            "tcp://127.0.0.1:15580"
        );
    }
}
