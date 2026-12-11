//! Node, executor, and discovery integration tests.

#[path = "../common/mod.rs"]
mod common;

mod auto_transport;
mod callback_groups;
mod destroy_handles;
mod discovery;
mod executor_wakeup;
mod inproc_context;
mod node_service_action;
mod node_session;
mod runtime_spin;
mod topic_filter_parity;
mod topic_qos;
mod wait_helpers;
mod wire_message;
