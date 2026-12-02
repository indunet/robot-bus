"""Built-in Ros2Bridge mappers: String topic, Trigger service, Fibonacci action.

Requires a sourced ROS 2 distro (Humble/Jazzy), ``rclpy``, and a running broker.

For the more common *custom* mapper pattern, see ``custom_add_two_ints.py``.
"""

from __future__ import annotations

import robot_bus
from robot_bus.ros2_bridge import (
    FibonacciActionMapper,
    Ros2Bridge,
    StdMsgsStringMapper,
    BusQos,
    RosQos,
    TriggerServiceMapper,
)


def main() -> None:
    if not robot_bus.ros2_available():
        raise SystemExit(
            "ROS 2 not available: source /opt/ros/humble|jazzy/setup.bash "
            "and install rclpy (just python-dev-ros2)"
        )

    bridge = (
        Ros2Bridge.new("examples_ros2_bridge_builtin")
        .bus_tcp("localhost")
        .from_ros("/examples/chatter", RosQos.default())
        .to_bus("/examples/chatter", BusQos.stream())
        .mapper(StdMsgsStringMapper())
        .add()
        .service()
        .from_ros("/examples/reset", RosQos.default())
        .to_bus("/examples/reset", BusQos.stream())
        .mapper(TriggerServiceMapper())
        .add()
        .action()
        .from_ros("/examples/fibonacci", RosQos.default())
        .to_bus("/examples/fibonacci", BusQos.stream())
        .mapper(FibonacciActionMapper())
        .add()
        .build()
    )
    print(
        "builtin bridge: /examples/chatter, /examples/reset, /examples/fibonacci "
        "(ROS publishes topics; ROS clients call bus services/actions; Ctrl+C to stop)"
    )
    bridge.run()


if __name__ == "__main__":
    main()
