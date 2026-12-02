"""Builtin: `example_interfaces/action/Fibonacci`."""

from __future__ import annotations

from robot_bus.example_interfaces.action.v1 import (
    FibonacciFeedback,
    FibonacciGoal,
    FibonacciResult,
)
from robot_bus.ros2_bridge.mapper_base import ActionMapper


class FibonacciActionMapper(ActionMapper):
    bus_goal = FibonacciGoal
    bus_feedback = FibonacciFeedback
    bus_result = FibonacciResult

    def type_name(self) -> str:
        return "example_interfaces/action/Fibonacci"

    def ros_action_type(self):
        from example_interfaces.action import Fibonacci

        return Fibonacci

    def ros_goal_to_bus(self, goal) -> FibonacciGoal:
        return FibonacciGoal(order=int(goal.order))

    def bus_goal_to_ros(self, goal: FibonacciGoal):
        from example_interfaces.action import Fibonacci

        out = Fibonacci.Goal()
        out.order = goal.order
        return out

    def ros_feedback_to_bus(self, feedback) -> FibonacciFeedback:
        return FibonacciFeedback(sequence=list(feedback.sequence))

    def bus_feedback_to_ros(self, feedback: FibonacciFeedback):
        from example_interfaces.action import Fibonacci

        out = Fibonacci.Feedback()
        out.sequence = list(feedback.sequence)
        return out

    def ros_result_to_bus(self, result) -> FibonacciResult:
        return FibonacciResult(sequence=list(result.sequence))

    def bus_result_to_ros(self, result: FibonacciResult):
        from example_interfaces.action import Fibonacci

        out = Fibonacci.Result()
        out.sequence = list(result.sequence)
        return out
