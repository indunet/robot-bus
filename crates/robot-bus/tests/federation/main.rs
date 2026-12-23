//! Broker-to-broker federation integration tests.

#[path = "../common/mod.rs"]
mod common;

mod action_bus_federation;
mod auto_federation;
mod bulk_lane;
mod ipc_federation;
mod join_actions;
mod join_services;
mod join_topics;
mod message_bus_federation;
mod service_bus_federation;
mod triangle;
