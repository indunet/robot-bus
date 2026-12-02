//! Typed mapper for `shape_msgs/msg/Plane`.

use crate::mapper::TypedTopicMapper;

pub(crate) fn plane_to_bus(
    msg: ros_env::shape_msgs::msg::Plane,
) -> robot_bus::shape_msgs::msg::v1::Plane {
    robot_bus::shape_msgs::msg::v1::Plane {
        coef: crate::mappers::convert::f64_seq(msg.coef),
    }
}

/// Rejects payloads that do not fit this message's fixed-size ROS arrays.
pub(crate) fn plane_check(
    bus: &robot_bus::shape_msgs::msg::v1::Plane,
) -> robot_bus::errors::Result<()> {
    crate::mappers::convert::check_len("shape_msgs/Plane.coef", bus.coef.len(), 4)?;
    Ok(())
}

pub(crate) fn plane_to_ros(
    bus: robot_bus::shape_msgs::msg::v1::Plane,
) -> ros_env::shape_msgs::msg::Plane {
    ros_env::shape_msgs::msg::Plane {
        coef: crate::mappers::convert::FromF64Seq::from_f64_seq(bus.coef),
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ShapeMsgsPlaneMapper;

impl TypedTopicMapper for ShapeMsgsPlaneMapper {
    type Ros = ros_env::shape_msgs::msg::Plane;
    type Bus = robot_bus::shape_msgs::msg::v1::Plane;

    fn ros_to_bus(&self, msg: Self::Ros) -> robot_bus::errors::Result<Self::Bus> {
        Ok(plane_to_bus(msg))
    }

    fn bus_to_ros(&self, msg: Self::Bus) -> robot_bus::errors::Result<Self::Ros> {
        plane_check(&msg)?;
        Ok(plane_to_ros(msg))
    }
}
