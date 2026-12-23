//! Unified poll loop runtime (ROS 2–style executor / node).
//!
//! Recommended: [`Context::new`](crate::Context::new) → [`Node::with_context`](crate::Node::with_context)
//! → [`Node::spin`](crate::Node::spin). Convenience: [`Node::new`](crate::Node::new) (private context).
//! Shared / multi-threaded: attach nodes with `add_node` / `create_node`, then `spin` on the executor.

mod callback_group;
mod console_ready;
mod context;
mod control_plane;
pub(crate) mod dispatch;
mod executor;
mod executors;
mod node;
mod parameters;
mod qos;
pub(crate) mod queues;
pub(crate) mod registrations;
#[doc(hidden)]
pub mod retained_topic;
mod session;
mod timers;
mod topic_callbacks;
mod topic_inbox;
mod topic_type_register;
mod topology_register;
pub(crate) use topology_register::TopologyEndpointGuard;
pub(crate) mod wake;
mod worker_pool;
mod ws_runtime;

pub use callback_group::{CallbackGroup, CallbackGroupType};
pub use console_ready::{DEFAULT_CONSOLE_URL, ReadyKind};
pub use context::Context;
pub use executor::{Executor, ShutdownHandle};
pub use executors::{ExecutorHandle, MultiThreadedExecutor, SingleThreadedExecutor};
pub use node::{
    GoalHandle, Node, NodeActionClient, NodeActionClientRaw, NodeActionServer, NodeOptions,
    NodeService, NodeServiceClient, NodeServiceClientRaw, RawActionFeedbackCallback, RawGoalHandle,
    TopicPublisher, TopicPublisherRaw,
};
pub use parameters::{ListParametersResult, PARAMETER_DEPTH_RECURSIVE, Parameter, ParameterValue};
#[doc(hidden)]
pub use qos::ws_subscribe_queue_capacity;
pub use qos::{QOS_PROFILE_DEFAULT, QosProfile, SubscriptionOverflowPolicy};
pub use queues::ActionMessageCallback;
pub use registrations::{
    ActionGoalContext, ActionGoalHandler, MessageCallback, ServiceHandler, TypedActionGoalContext,
};
pub use session::ConnectionState;
pub use timers::{SubscriptionHandle, TimerCallback, TimerHandle};
pub use worker_pool::QueueStats;
#[doc(hidden)]
pub use worker_pool::WorkerPool;
