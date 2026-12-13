//! Broker routing processes (message / service / action bus).

pub mod action_bus;
pub mod federation;
pub mod graph;
pub mod handle;
pub mod message_bus;
mod metric_names;
pub mod parse_config;
mod rpc_link;
pub mod service_bus;

/// Empty configuration selects an automatically generated ID.
fn validate_broker_id(id: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !id.contains(','),
        "broker ID must not contain a comma (federation hop separator)"
    );
    Ok(())
}

pub use crate::discovery::DiscoveryConfig;
pub use action_bus::ActionPeer;
pub use federation::{
    FederationPeerEndpoints, IPC_PEER_PREFIX, apply_api_peers, resolve_peer_from_api,
};
pub use handle::{RobotBusBroker, RobotBusConfig};
pub use message_bus::MessagePeer;
pub use parse_config::{
    binding_broker_cli_args, parse_robot_bus_config, robot_bus_broker_help, strip_runtime_argv,
};
pub use service_bus::ServicePeer;

#[cfg(feature = "ws")]
pub use handle::WsConfig;

#[cfg(feature = "console-api")]
pub use handle::ConsoleBrokerConfig;
