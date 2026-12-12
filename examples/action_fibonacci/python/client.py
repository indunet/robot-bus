"""Call /examples/fibonacci once."""

from __future__ import annotations

import argparse
from threading import Event

import robot_bus
from robot_bus.example_interfaces.action.v1 import (
    FibonacciFeedback,
    FibonacciGoal,
    FibonacciResult,
)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--order", type=int, default=5)
    parser.add_argument("--cancel-after", type=int, help="cancel after N feedback steps")
    args = parser.parse_args()
    if not 0 <= args.order <= 47:
        parser.error("--order must be 0..47 to fit the int32 sequence")
    if args.cancel_after is not None and not 0 < args.cancel_after < args.order:
        parser.error("--cancel-after must be positive and less than --order")

    node = robot_bus.Node("examples_fibonacci_client")
    client = node.create_action_client(
        "/examples/fibonacci",
        goal_type=FibonacciGoal,
        feedback_type=FibonacciFeedback,
        result_type=FibonacciResult,
    )
    if not client.wait_for_action_server(timeout=5.0):
        raise TimeoutError("Action /examples/fibonacci is not ready")
    progress_reached = Event()

    def on_feedback(fb: FibonacciFeedback) -> None:
        print(f"feedback: {list(fb.sequence)}", flush=True)
        if args.cancel_after is not None and len(fb.sequence) >= args.cancel_after:
            progress_reached.set()

    goal = client.send_goal(
        FibonacciGoal(order=args.order),
        feedback_callback=on_feedback,
        timeout=args.order + 10.0,
    )
    if args.cancel_after is not None:
        reached = progress_reached.wait(timeout=args.cancel_after + 5.0)
        goal.cancel()
        if not reached:
            raise TimeoutError("Timed out waiting for feedback")
    result = goal.result()
    print(f"result: {list(result.sequence)}")


if __name__ == "__main__":
    main()
