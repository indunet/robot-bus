use std::sync::Arc;
use std::time::Duration;

use crate::constants::IDLE_GRACE;
use crate::mapper::{BusQos, Direction, TopicMapper};

use super::config::Ros2BridgeBuilder;
use super::{IntoTopicMapper, RosQos};

/// After [`Ros2BridgeBuilder::from_ros`]: only [`FromRos::to_bus`].
pub struct FromRos {
    parent: Ros2BridgeBuilder,
    ros_topic: String,
    ros_qos: RosQos,
}

/// After [`FromRos::to_bus`]: only [`FromRosToBus::mapper`].
pub struct FromRosToBus {
    parent: Ros2BridgeBuilder,
    ros_topic: String,
    ros_qos: RosQos,
    bus_topic: String,
    bus_qos: BusQos,
}

/// ROS2→bus route ready for [`.lazy()`](Ros2ToBusReady::lazy) / [`.add()`](Ros2ToBusReady::add).
pub struct Ros2ToBusReady {
    parent: Ros2BridgeBuilder,
    ros_topic: String,
    ros_qos: RosQos,
    bus_topic: String,
    bus_qos: BusQos,
    mapper: Arc<dyn TopicMapper>,
    type_name: String,
    lazy: bool,
    idle_after: Option<Duration>,
}

/// After [`Ros2BridgeBuilder::from_bus`]: only [`FromBus::to_ros`].
pub struct FromBus {
    parent: Ros2BridgeBuilder,
    bus_topic: String,
    bus_qos: BusQos,
}

/// After [`FromBus::to_ros`]: only [`FromBusToRos::mapper`].
pub struct FromBusToRos {
    parent: Ros2BridgeBuilder,
    ros_topic: String,
    ros_qos: RosQos,
    bus_topic: String,
    bus_qos: BusQos,
}

/// Bus→ROS2 route ready for [`.add()`](BusToRos2Ready::add).
pub struct BusToRos2Ready {
    parent: Ros2BridgeBuilder,
    ros_topic: String,
    ros_qos: RosQos,
    bus_topic: String,
    bus_qos: BusQos,
    mapper: Arc<dyn TopicMapper>,
    type_name: String,
    idle_after: Option<Duration>,
}

/// After [`Ros2BridgeBuilder::topic`]: only [`Topic::from_ros`] / [`Topic::from_bus`].
/// Symmetric with [`Ros2BridgeBuilder::service`] / [`Ros2BridgeBuilder::action`].
pub struct Topic {
    parent: Ros2BridgeBuilder,
}

impl Topic {
    pub fn from_ros(self, ros_topic: impl Into<String>, ros_qos: RosQos) -> FromRos {
        FromRos {
            parent: self.parent,
            ros_topic: ros_topic.into(),
            ros_qos,
        }
    }

    pub fn from_bus(self, bus_topic: impl Into<String>, bus_qos: BusQos) -> FromBus {
        FromBus {
            parent: self.parent,
            bus_topic: bus_topic.into(),
            bus_qos,
        }
    }
}

impl Ros2BridgeBuilder {
    /// Same-name ROS sensor subscription → bus stream.
    pub fn ros_to_bus(self, topic: impl Into<String>, mapper: impl IntoTopicMapper) -> Self {
        let topic = topic.into();
        self.from_ros(topic.clone(), RosQos::sensor_data())
            .to_bus(topic, BusQos::stream())
            .mapper(mapper)
            .add()
    }

    /// Same-name bus stream → reliable ROS publisher.
    pub fn bus_to_ros(self, topic: impl Into<String>, mapper: impl IntoTopicMapper) -> Self {
        let topic = topic.into();
        self.from_bus(topic.clone(), BusQos::stream())
            .to_ros(topic, RosQos::default())
            .mapper(mapper)
            .add()
    }

    /// Start a topic route; shorthand for [`Self::from_ros`] / [`Self::from_bus`] that
    /// reads the same as `.service()` and `.action()`.
    pub fn topic(self) -> Topic {
        Topic { parent: self }
    }

    pub fn from_ros(self, ros_topic: impl Into<String>, ros_qos: RosQos) -> FromRos {
        self.topic().from_ros(ros_topic, ros_qos)
    }

    pub fn from_bus(self, bus_topic: impl Into<String>, bus_qos: BusQos) -> FromBus {
        self.topic().from_bus(bus_topic, bus_qos)
    }
}

impl FromRos {
    pub fn to_bus(self, bus_topic: impl Into<String>, bus_qos: BusQos) -> FromRosToBus {
        FromRosToBus {
            parent: self.parent,
            ros_topic: self.ros_topic,
            ros_qos: self.ros_qos,
            bus_topic: bus_topic.into(),
            bus_qos,
        }
    }
}

impl FromRosToBus {
    pub fn mapper<M: IntoTopicMapper>(self, mapper: M) -> Ros2ToBusReady {
        let rust_name = std::any::type_name::<M>();
        let mapper = mapper.into_topic_mapper();
        let type_name = super::topic_mapper_label(&*mapper, rust_name);
        Ros2ToBusReady {
            parent: self.parent,
            ros_topic: self.ros_topic,
            ros_qos: self.ros_qos,
            bus_topic: self.bus_topic,
            bus_qos: self.bus_qos,
            mapper,
            type_name,
            lazy: false,
            idle_after: Some(IDLE_GRACE),
        }
    }
}

impl Ros2ToBusReady {
    /// Opt-in lazy ROS 2 subscription. Default is eager at `build()`.
    pub fn lazy(mut self) -> Self {
        self.lazy = true;
        self
    }

    /// Silence threshold for this route. Also the grace after the route becomes enabled.
    pub fn idle_after(mut self, after: Duration) -> Self {
        self.idle_after = Some(after);
        self
    }

    /// Do not warn when this route is quiet. For command topics and bus→ros routes with no publisher.
    pub fn no_idle_watch(mut self) -> Self {
        self.idle_after = None;
        self
    }

    pub fn add(self) -> Ros2BridgeBuilder {
        self.parent.push_route(
            self.ros_topic,
            self.bus_topic,
            self.mapper,
            self.type_name,
            Direction::Ros2ToBus,
            self.lazy,
            self.idle_after,
            self.ros_qos,
            self.bus_qos,
        )
    }
}

impl FromBus {
    pub fn to_ros(self, ros_topic: impl Into<String>, ros_qos: RosQos) -> FromBusToRos {
        FromBusToRos {
            parent: self.parent,
            ros_topic: ros_topic.into(),
            ros_qos,
            bus_topic: self.bus_topic,
            bus_qos: self.bus_qos,
        }
    }
}

impl FromBusToRos {
    pub fn mapper<M: IntoTopicMapper>(self, mapper: M) -> BusToRos2Ready {
        let rust_name = std::any::type_name::<M>();
        let mapper = mapper.into_topic_mapper();
        let type_name = super::topic_mapper_label(&*mapper, rust_name);
        BusToRos2Ready {
            parent: self.parent,
            ros_topic: self.ros_topic,
            ros_qos: self.ros_qos,
            bus_topic: self.bus_topic,
            bus_qos: self.bus_qos,
            mapper,
            type_name,
            idle_after: Some(IDLE_GRACE),
        }
    }
}

impl BusToRos2Ready {
    /// Silence threshold for this route. Also the grace after the route becomes enabled.
    pub fn idle_after(mut self, after: Duration) -> Self {
        self.idle_after = Some(after);
        self
    }

    /// Do not warn when this route is quiet. For command topics and routes with no publisher.
    pub fn no_idle_watch(mut self) -> Self {
        self.idle_after = None;
        self
    }

    pub fn add(self) -> Ros2BridgeBuilder {
        self.parent.push_route(
            self.ros_topic,
            self.bus_topic,
            self.mapper,
            self.type_name,
            Direction::BusToRos2,
            false,
            self.idle_after,
            self.ros_qos,
            self.bus_qos,
        )
    }
}
