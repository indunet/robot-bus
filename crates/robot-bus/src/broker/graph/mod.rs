//! Broker graph plane: topology, topic types, and service/action readiness.
//!
//! This runs whenever the broker runs. The web console and its REST API are a
//! reader of this state, not the owner.

mod gauge;
mod plane;
mod state;
mod topic_lifecycle;
mod topic_registry;
pub(crate) mod topology_registry;

pub use gauge::{Availability, WorkerGauge, WorkerKind};
pub use plane::GraphHandle;
pub use state::{GraphLog, GraphState};
pub use topic_lifecycle::{
    TOPIC_ACTIVE, TOPIC_IDLE, TOPIC_NO_PUBLISHER, TOPIC_ORPHAN, TOPIC_STALE_AFTER,
    TOPIC_STALE_AFTER_MS, reap_stale_topics, topic_status,
};
pub use topic_registry::{RegisterOutcome, TYPE_CLAIM_GRACE_MS, TopicTypeRegistry};
pub use topology_registry::{EndpointKind, TopologyRegistry};
