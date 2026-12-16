use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::mapper::{ActionMapper, BusQos, Direction, RosQos, ServiceMapper, TopicMapper};

pub use crate::constants::{
    ACTION_ACCEPT_TIMEOUT, ACTION_CONCURRENCY, SERVICE_CALL_TIMEOUT, SERVICE_CONCURRENCY,
};

pub(crate) struct RouteSpec {
    pub(crate) ros_topic: String,
    pub(crate) bus_topic: String,
    pub(crate) mapper: Arc<dyn TopicMapper>,
    pub(crate) type_name: String,
    pub(crate) direction: Direction,
    pub(crate) lazy: bool,
    /// `None` disables idle watch. `Some` is the post-enable grace and the stall threshold.
    pub(crate) idle_after: Option<Duration>,
    pub(crate) ros_qos: RosQos,
    pub(crate) bus_qos: BusQos,
}

pub(crate) struct LazyRos2ToBus {
    pub(crate) ros_topic: String,
    pub(crate) mapper: Arc<dyn TopicMapper>,
    pub(crate) ros_qos: RosQos,
    pub(crate) sub: Option<Box<dyn Any + Send + Sync>>,
    /// When the bus count first hit zero while this ROS subscription was up.
    pub(crate) zero_since: Option<Instant>,
    /// Create is retried every spin; log the first failure only.
    pub(crate) create_failed: bool,
    pub(crate) health: Arc<crate::drop_stats::RouteHealth>,
}

pub(crate) enum DemandEvent {
    Count {
        instance: String,
        topic: String,
        subscribers: u32,
        revision: u64,
    },
    Snapshot {
        instance: String,
        filters: Vec<String>,
        counts: HashMap<String, u32>,
        revision: u64,
    },
}

pub(crate) struct ServiceRouteSpec {
    pub(crate) ros_service: String,
    pub(crate) bus_service: String,
    pub(crate) mapper: Arc<dyn ServiceMapper>,
    pub(crate) direction: Direction,
    pub(crate) timeout: Duration,
    pub(crate) concurrency: usize,
    pub(crate) ros_qos: RosQos,
    pub(crate) bus_qos: BusQos,
}

pub(crate) struct ActionRouteSpec {
    pub(crate) ros_action: String,
    pub(crate) bus_action: String,
    pub(crate) mapper: Arc<dyn ActionMapper>,
    pub(crate) direction: Direction,
    /// Shared deadline for server discovery and goal acceptance.
    pub(crate) accept_timeout: Duration,
    /// `None` waits until the goal finishes or the caller cancels it.
    pub(crate) result_timeout: Option<Duration>,
    pub(crate) concurrency: usize,
    pub(crate) ros_qos: RosQos,
    pub(crate) bus_qos: BusQos,
}
