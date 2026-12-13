//! robot-bus broker: message / service / action routing, federation, the WebSocket
//! RPC server and the embedded web console.
//!
//! The participant SDK lives in `robot-bus-core`. Most users depend on the `robot-bus`
//! crate, which re-exports both.
//!
//! Features: `ws` (WebSocket RPC server), `console-api` (monitoring REST API),
//! `console` (embedded web UI, needs `assets/console`).

// Lets broker modules keep using `crate::runtime`, `crate::zmq`, `crate::BusError`, ...
// for everything that lives in `robot-bus-core`.
#[allow(unused_imports)]
pub(crate) use robot_bus_core::*;

pub mod broker;
#[cfg(feature = "console-api")]
pub mod console;
#[cfg(feature = "ws")]
pub mod ws;

#[cfg(feature = "console-api")]
pub use broker::ConsoleBrokerConfig;
#[cfg(feature = "ws")]
pub use broker::WsConfig;
pub use broker::{
    ActionPeer, DiscoveryConfig, FederationPeerEndpoints, MessagePeer, RobotBusBroker,
    RobotBusConfig, ServicePeer, apply_api_peers, parse_robot_bus_config, resolve_peer_from_api,
    robot_bus_broker_help,
};
