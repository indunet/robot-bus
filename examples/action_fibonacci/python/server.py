"""Action server for /examples/fibonacci (example_interfaces Fibonacci)."""

from __future__ import annotations

import time

import robot_bus
from robot_bus.example_interfaces.action.v1 import (
    FibonacciFeedback,
    FibonacciGoal,
    FibonacciResult,
)


def on_fibonacci(
    goal: FibonacciGoal, ctx: robot_bus.TypedActionGoalContext[FibonacciFeedback]
) -> FibonacciResult:
    seq: list[int] = []
    start = time.monotonic()
    for i in range(goal.order):
        # Simulate one second of work per step, checking for cancellation more often.
        deadline = start + i + 1
        while True:
            if ctx.cancel_requested():
                return FibonacciResult(sequence=seq)
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            time.sleep(min(0.05, remaining))
        seq.append(i if i < 2 else seq[-1] + seq[-2])
        ctx.publish_feedback(FibonacciFeedback(sequence=seq))
    return FibonacciResult(sequence=seq)


def main() -> None:
    node = robot_bus.Node("examples_fibonacci_server")
    node.create_action_server(
        "/examples/fibonacci",
        on_fibonacci,
        goal_type=FibonacciGoal,
        feedback_type=FibonacciFeedback,
        result_type=FibonacciResult,
    )
    print("serving /examples/fibonacci (Ctrl+C to stop)")
    try:
        node.spin()
    except KeyboardInterrupt:
        node.shutdown()


if __name__ == "__main__":
    main()
