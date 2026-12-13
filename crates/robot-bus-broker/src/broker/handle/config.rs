//! Config types for [`super::RobotBusBroker`].

#[cfg(any(feature = "ws", feature = "console-api"))]
use std::net::{Ipv4Addr, SocketAddr};

use super::super::action_bus::ActionBusConfig;
use super::super::message_bus::BusConfig;
use super::super::service_bus::ServiceBusConfig;
use crate::discovery::DiscoveryConfig;

#[cfg(any(feature = "ws", feature = "console-api"))]
fn default_api_listen() -> SocketAddr {
    (Ipv4Addr::UNSPECIFIED, crate::transports::DEFAULT_API_PORT).into()
}

/// WebSocket RPC listen options (feature `ws`, enabled by default).
#[cfg(feature = "ws")]
#[derive(Clone, Debug)]
pub struct WsConfig {
    pub listen: SocketAddr,
    /// When empty, allow any origin (local-dev default).
    pub cors_origins: Vec<String>,
}

#[cfg(feature = "ws")]
impl Default for WsConfig {
    fn default() -> Self {
        Self {
            listen: default_api_listen(),
            cors_origins: Vec::new(),
        }
    }
}

/// Embedded Web console HTTP options (feature `console`, enabled by default).
///
/// When the `ws` feature is also enabled, the console UI + REST API are served
/// on [`WsConfig::listen`] instead — WebSocket RPC (`/ws-rpc`) and the console
/// share one port. `listen` here only takes effect when `ws` is disabled (or
/// this crate is built console-only).
#[cfg(feature = "console-api")]
#[derive(Clone, Debug)]
pub struct ConsoleBrokerConfig {
    /// When false, the console is not started.
    pub enabled: bool,
    /// When false, the console docs sidebar entry is hidden (`--no-docs`).
    /// Default true.
    pub docs_enabled: bool,
    /// Listen address used only when the `ws` feature is disabled.
    pub listen: SocketAddr,
    /// Explicit CORS allowlist for cross-origin browser clients.
    /// Empty (default) disables CORS headers. Never uses `*`.
    pub cors_origins: Vec<String>,
}

#[cfg(feature = "console-api")]
impl Default for ConsoleBrokerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            docs_enabled: true,
            listen: default_api_listen(),
            cors_origins: Vec::new(),
        }
    }
}

/// Configuration for starting all buses and the optional HTTP and WebSocket server.
#[derive(Clone, Debug, Default)]
pub struct RobotBusConfig {
    pub message: BusConfig,
    pub service: ServiceBusConfig,
    pub action: ActionBusConfig,
    pub discovery: DiscoveryConfig,
    /// Peer HTTP API addresses whose federation transport is selected at startup.
    /// Use `HOST:PORT` or an HTTP(S) base URL, without a transport prefix.
    pub auto_peers: Vec<String>,
    #[cfg(feature = "ws")]
    pub ws: WsConfig,
    #[cfg(feature = "console-api")]
    pub console: ConsoleBrokerConfig,
}
