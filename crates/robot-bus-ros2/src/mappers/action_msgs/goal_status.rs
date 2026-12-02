//! Typed mapper for `action_msgs/msg/GoalStatus`.

use crate::mapper::TypedTopicMapper;

pub(crate) fn goal_status_to_bus(
    msg: ros_env::action_msgs::msg::GoalStatus,
) -> robot_bus::action_msgs::msg::v1::GoalStatus {
    robot_bus::action_msgs::msg::v1::GoalStatus {
        goal_info: Some(crate::mappers::action_msgs::goal_info::goal_info_to_bus(
            msg.goal_info,
        )),
        status: i32::from(msg.status),
    }
}

/// Rejects payloads that do not fit this message's fixed-size ROS arrays.
pub(crate) fn goal_status_check(
    bus: &robot_bus::action_msgs::msg::v1::GoalStatus,
) -> robot_bus::errors::Result<()> {
    if let Some(item) = &bus.goal_info {
        crate::mappers::action_msgs::goal_info::goal_info_check(item)?;
    }
    Ok(())
}

pub(crate) fn goal_status_to_ros(
    bus: robot_bus::action_msgs::msg::v1::GoalStatus,
) -> ros_env::action_msgs::msg::GoalStatus {
    ros_env::action_msgs::msg::GoalStatus {
        goal_info: crate::mappers::action_msgs::goal_info::goal_info_to_ros(
            bus.goal_info.unwrap_or_default(),
        ),
        status: bus.status as i8,
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ActionMsgsGoalStatusMapper;

impl TypedTopicMapper for ActionMsgsGoalStatusMapper {
    type Ros = ros_env::action_msgs::msg::GoalStatus;
    type Bus = robot_bus::action_msgs::msg::v1::GoalStatus;

    fn ros_to_bus(&self, msg: Self::Ros) -> robot_bus::errors::Result<Self::Bus> {
        Ok(goal_status_to_bus(msg))
    }

    fn bus_to_ros(&self, msg: Self::Bus) -> robot_bus::errors::Result<Self::Ros> {
        goal_status_check(&msg)?;
        Ok(goal_status_to_ros(msg))
    }
}
