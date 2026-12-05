//! Builtin [`TypedActionMapper`] codec (Fibonacci): ROS IDL ↔ bus prost.

use crate::mapper::TypedActionMapper;
use robot_bus::errors::Result;
use robot_bus::example_interfaces::action::v1::{
    FibonacciFeedback as BusFibonacciFeedback, FibonacciGoal as BusFibonacciGoal,
    FibonacciResult as BusFibonacciResult,
};
use ros_env::example_interfaces::action as ros_act;

/// Builtin codec for `example_interfaces/action/Fibonacci`.
#[derive(Clone, Copy, Debug, Default)]
pub struct FibonacciActionMapper;

impl TypedActionMapper for FibonacciActionMapper {
    type Ros = ros_act::Fibonacci;
    type BusGoal = BusFibonacciGoal;
    type BusFeedback = BusFibonacciFeedback;
    type BusResultMsg = BusFibonacciResult;

    fn type_name(&self) -> &str {
        "example_interfaces/action/Fibonacci"
    }

    fn ros_goal_to_bus(&self, goal: &ros_act::Fibonacci_Goal) -> Result<BusFibonacciGoal> {
        Ok(BusFibonacciGoal { order: goal.order })
    }

    fn bus_goal_to_ros(&self, goal: &BusFibonacciGoal) -> Result<ros_act::Fibonacci_Goal> {
        Ok(ros_act::Fibonacci_Goal { order: goal.order })
    }

    fn ros_feedback_to_bus(
        &self,
        feedback: &ros_act::Fibonacci_Feedback,
    ) -> Result<BusFibonacciFeedback> {
        Ok(BusFibonacciFeedback {
            sequence: feedback.sequence.clone(),
        })
    }

    fn bus_feedback_to_ros(
        &self,
        feedback: &BusFibonacciFeedback,
    ) -> Result<ros_act::Fibonacci_Feedback> {
        Ok(ros_act::Fibonacci_Feedback {
            sequence: feedback.sequence.clone(),
        })
    }

    fn ros_result_to_bus(&self, result: &ros_act::Fibonacci_Result) -> Result<BusFibonacciResult> {
        Ok(BusFibonacciResult {
            sequence: result.sequence.clone(),
        })
    }

    fn bus_result_to_ros(&self, result: &BusFibonacciResult) -> Result<ros_act::Fibonacci_Result> {
        Ok(ros_act::Fibonacci_Result {
            sequence: result.sequence.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fibonacci_goal_feedback_result_roundtrip() {
        let m = FibonacciActionMapper;
        let bus_goal = m
            .ros_goal_to_bus(&ros_act::Fibonacci_Goal { order: 5 })
            .unwrap();
        assert_eq!(bus_goal.order, 5);
        assert_eq!(m.bus_goal_to_ros(&bus_goal).unwrap().order, 5);

        let ros_fb = ros_act::Fibonacci_Feedback {
            sequence: vec![0, 1, 1, 2],
        };
        let bus_fb = m.ros_feedback_to_bus(&ros_fb).unwrap();
        assert_eq!(bus_fb.sequence, vec![0, 1, 1, 2]);
        assert_eq!(
            m.bus_feedback_to_ros(&bus_fb).unwrap().sequence,
            vec![0, 1, 1, 2]
        );

        let ros_res = ros_act::Fibonacci_Result {
            sequence: vec![0, 1, 1, 2, 3],
        };
        let bus_res = m.ros_result_to_bus(&ros_res).unwrap();
        assert_eq!(bus_res.sequence, vec![0, 1, 1, 2, 3]);
        assert_eq!(
            m.bus_result_to_ros(&bus_res).unwrap().sequence,
            vec![0, 1, 1, 2, 3]
        );
    }
}
