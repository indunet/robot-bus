use std::sync::Arc;
use std::time::Duration;

use crate::mapper::{ActionMapper, BusQos, Direction, ServiceMapper};

use super::config::Ros2BridgeBuilder;
use super::specs::{
    ACTION_ACCEPT_TIMEOUT, ACTION_CONCURRENCY, SERVICE_CALL_TIMEOUT, SERVICE_CONCURRENCY,
};
use super::{IntoActionMapper, IntoServiceMapper, RosQos};

/// After [`Ros2BridgeBuilder::service`]: only [`Service::from_ros`] / [`Service::from_bus`].
pub struct Service {
    parent: Ros2BridgeBuilder,
}

/// After [`Service::from_ros`]: only [`ServiceFromRos::to_bus`].
pub struct ServiceFromRos {
    parent: Ros2BridgeBuilder,
    ros_service: String,
    ros_qos: RosQos,
}

/// After [`Service::from_bus`]: only [`ServiceFromBus::to_ros`].
pub struct ServiceFromBus {
    parent: Ros2BridgeBuilder,
    bus_service: String,
    bus_qos: BusQos,
}

/// After both service names: only [`ServicePair::mapper`].
pub struct ServicePair {
    parent: Ros2BridgeBuilder,
    ros_service: String,
    bus_service: String,
    ros_qos: RosQos,
    bus_qos: BusQos,
    direction: Direction,
}

/// After mapper: [`ServiceReady::timeout`] / [`ServiceReady::add`].
pub struct ServiceReady {
    parent: Ros2BridgeBuilder,
    ros_service: String,
    bus_service: String,
    mapper: Arc<dyn ServiceMapper>,
    direction: Direction,
    timeout: Duration,
    concurrency: usize,
    ros_qos: RosQos,
    bus_qos: BusQos,
}

/// After [`Ros2BridgeBuilder::action`]: only [`Action::from_ros`] / [`Action::from_bus`].
pub struct Action {
    parent: Ros2BridgeBuilder,
}

/// After [`Action::from_ros`]: only [`ActionFromRos::to_bus`].
pub struct ActionFromRos {
    parent: Ros2BridgeBuilder,
    ros_action: String,
    ros_qos: RosQos,
}

/// After [`Action::from_bus`]: only [`ActionFromBus::to_ros`].
pub struct ActionFromBus {
    parent: Ros2BridgeBuilder,
    bus_action: String,
    bus_qos: BusQos,
}

/// After both action names: only [`ActionPair::mapper`].
pub struct ActionPair {
    parent: Ros2BridgeBuilder,
    ros_action: String,
    bus_action: String,
    ros_qos: RosQos,
    bus_qos: BusQos,
    direction: Direction,
}

/// After mapper: [`ActionReady::accept_timeout`] / [`ActionReady::result_timeout`] / [`ActionReady::add`].
pub struct ActionReady {
    parent: Ros2BridgeBuilder,
    ros_action: String,
    bus_action: String,
    mapper: Arc<dyn ActionMapper>,
    direction: Direction,
    accept_timeout: Duration,
    result_timeout: Option<Duration>,
    concurrency: usize,
    ros_qos: RosQos,
    bus_qos: BusQos,
}

impl Ros2BridgeBuilder {
    pub fn service(self) -> Service {
        Service { parent: self }
    }

    pub fn action(self) -> Action {
        Action { parent: self }
    }
}

impl Service {
    pub fn from_ros(self, ros_service: impl Into<String>, ros_qos: RosQos) -> ServiceFromRos {
        ServiceFromRos {
            parent: self.parent,
            ros_service: ros_service.into(),
            ros_qos,
        }
    }

    pub fn from_bus(self, bus_service: impl Into<String>, bus_qos: BusQos) -> ServiceFromBus {
        ServiceFromBus {
            parent: self.parent,
            bus_service: bus_service.into(),
            bus_qos,
        }
    }
}

impl ServiceFromRos {
    pub fn to_bus(self, bus_service: impl Into<String>, bus_qos: BusQos) -> ServicePair {
        ServicePair {
            parent: self.parent,
            ros_service: self.ros_service,
            bus_service: bus_service.into(),
            ros_qos: self.ros_qos,
            bus_qos,
            direction: Direction::Ros2ToBus,
        }
    }
}

impl ServiceFromBus {
    pub fn to_ros(self, ros_service: impl Into<String>, ros_qos: RosQos) -> ServicePair {
        ServicePair {
            parent: self.parent,
            ros_service: ros_service.into(),
            bus_service: self.bus_service,
            ros_qos,
            bus_qos: self.bus_qos,
            direction: Direction::BusToRos2,
        }
    }
}

impl ServicePair {
    pub fn mapper(self, mapper: impl IntoServiceMapper) -> ServiceReady {
        ServiceReady {
            parent: self.parent,
            ros_service: self.ros_service,
            bus_service: self.bus_service,
            mapper: mapper.into_service_mapper(),
            direction: self.direction,
            timeout: SERVICE_CALL_TIMEOUT,
            concurrency: SERVICE_CONCURRENCY,
            ros_qos: self.ros_qos,
            bus_qos: self.bus_qos,
        }
    }
}

impl ServiceReady {
    /// Override the default service call timeout ([`SERVICE_CALL_TIMEOUT`]).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Calls bridged in parallel on this route (default [`SERVICE_CONCURRENCY`]).
    /// Each slot owns its own bus client; calls beyond it wait for a free slot.
    pub fn concurrency(mut self, n: usize) -> Self {
        self.concurrency = n.max(1);
        self
    }

    pub fn add(self) -> Ros2BridgeBuilder {
        self.parent.push_service(
            self.ros_service,
            self.bus_service,
            self.mapper,
            self.direction,
            self.timeout,
            self.concurrency,
            self.ros_qos,
            self.bus_qos,
        )
    }
}

impl Action {
    pub fn from_ros(self, ros_action: impl Into<String>, ros_qos: RosQos) -> ActionFromRos {
        ActionFromRos {
            parent: self.parent,
            ros_action: ros_action.into(),
            ros_qos,
        }
    }

    pub fn from_bus(self, bus_action: impl Into<String>, bus_qos: BusQos) -> ActionFromBus {
        ActionFromBus {
            parent: self.parent,
            bus_action: bus_action.into(),
            bus_qos,
        }
    }
}

impl ActionFromRos {
    pub fn to_bus(self, bus_action: impl Into<String>, bus_qos: BusQos) -> ActionPair {
        ActionPair {
            parent: self.parent,
            ros_action: self.ros_action,
            bus_action: bus_action.into(),
            ros_qos: self.ros_qos,
            bus_qos,
            direction: Direction::Ros2ToBus,
        }
    }
}

impl ActionFromBus {
    pub fn to_ros(self, ros_action: impl Into<String>, ros_qos: RosQos) -> ActionPair {
        ActionPair {
            parent: self.parent,
            ros_action: ros_action.into(),
            bus_action: self.bus_action,
            ros_qos,
            bus_qos: self.bus_qos,
            direction: Direction::BusToRos2,
        }
    }
}

impl ActionPair {
    pub fn mapper(self, mapper: impl IntoActionMapper) -> ActionReady {
        ActionReady {
            parent: self.parent,
            ros_action: self.ros_action,
            bus_action: self.bus_action,
            mapper: mapper.into_action_mapper(),
            direction: self.direction,
            accept_timeout: ACTION_ACCEPT_TIMEOUT,
            result_timeout: None,
            concurrency: ACTION_CONCURRENCY,
            ros_qos: self.ros_qos,
            bus_qos: self.bus_qos,
        }
    }
}

impl ActionReady {
    /// Time allowed to reach the server and have the goal accepted
    /// (default [`ACTION_ACCEPT_TIMEOUT`]).
    ///
    /// Server discovery and acceptance share this one deadline. It does not
    /// limit how long the goal may run.
    pub fn accept_timeout(mut self, timeout: Duration) -> Self {
        self.accept_timeout = timeout;
        self
    }

    /// Limit how long a goal may run after it is accepted.
    ///
    /// The default is no limit, so a navigation goal is not cancelled when the
    /// accept budget expires. On expiry the bridge cancels the goal.
    pub fn result_timeout(mut self, timeout: Duration) -> Self {
        self.result_timeout = Some(timeout);
        self
    }

    /// Goals bridged in parallel on this route (default [`ACTION_CONCURRENCY`]).
    pub fn concurrency(mut self, n: usize) -> Self {
        self.concurrency = n.max(1);
        self
    }

    pub fn add(self) -> Ros2BridgeBuilder {
        self.parent.push_action(
            self.ros_action,
            self.bus_action,
            self.mapper,
            self.direction,
            self.accept_timeout,
            self.result_timeout,
            self.concurrency,
            self.ros_qos,
            self.bus_qos,
        )
    }
}
