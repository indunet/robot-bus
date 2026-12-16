"""Live ROS 2 check that action accept and result timeouts are separate.

Skips without rclpy. The Jazzy container runs it with the sourced ROS environment.
"""

from __future__ import annotations

import os
import subprocess
import sys
import threading
import time

import pytest

_STEP_S = 0.3
_ACCEPT_S = 0.8


def _require_ros():
    pytest.importorskip("rclpy")
    import robot_bus

    if robot_bus.Node is None or not hasattr(robot_bus, "RobotBusBroker"):
        pytest.skip("native robot_bus is required")
    if not robot_bus.ros2_available():
        pytest.skip("rclpy is not importable")
    return robot_bus


def _ephemeral_binds() -> dict:
    return {
        "message_xsub_bind": "tcp://127.0.0.1:0",
        "message_xpub_bind": "tcp://127.0.0.1:0",
        "service_frontend_bind": "tcp://127.0.0.1:0",
        "service_backend_bind": "tcp://127.0.0.1:0",
        "action_frontend_bind": "tcp://127.0.0.1:0",
        "action_backend_bind": "tcp://127.0.0.1:0",
        "api_listen": "127.0.0.1:0",
        "tcp_only": True,
        "no_console": True,
        "no_docs": True,
        # Ephemeral binds are on 127.0.0.1. Without this, discover advertises the
        # container bridge address and action workers block connecting to it.
        "advertise_host": "127.0.0.1",
    }


def _read_lines(proc: subprocess.Popen, lines: list[str]) -> None:
    assert proc.stdout is not None
    for line in proc.stdout:
        lines.append(line.strip())


def _wait_line(lines: list[str], prefix: str, timeout: float) -> str:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for line in lines:
            if line.startswith(prefix):
                return line
        time.sleep(0.02)
    raise AssertionError(f"timed out waiting for {prefix!r}; saw {lines}")


def _ros_child(mode: str, action: str) -> subprocess.Popen:
    env = os.environ.copy()
    return subprocess.Popen(
        [sys.executable, __file__, mode, action],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )


def test_accept_timeout_does_not_cap_goal_execution():
    robot_bus = _require_ros()
    from robot_bus.ros2_bridge import BusQos, FibonacciActionMapper, Ros2Bridge, RosQos

    os.environ["ROS_DOMAIN_ID"] = str(20 + (os.getpid() % 200))
    os.environ["ROS_AUTOMATIC_DISCOVERY_RANGE"] = "LOCALHOST"
    os.environ["PYTHONUNBUFFERED"] = "1"
    suffix = f"{os.getpid()}"
    ros_name = f"/slow_fib_{suffix}"
    bus_long = f"/slow_fib_long_{suffix}"
    bus_deadline = f"/slow_fib_deadline_{suffix}"
    bus_missing = f"/slow_fib_missing_{suffix}"
    ros_from = f"/slow_fib_from_ros_{suffix}"
    bus_slow = f"/slow_fib_bus_{suffix}"

    server = _ros_child("--ros-server", ros_name)
    server_lines: list[str] = []
    threading.Thread(target=_read_lines, args=(server, server_lines), daemon=True).start()
    try:
        _wait_line(server_lines, "READY", 10.0)
        with robot_bus.RobotBusBroker.start(**_ephemeral_binds()) as broker:
            api = f"http://{broker.api_listen}"
            ros_qos, bus_qos = RosQos.default(), BusQos.stream()
            bridge = (
                Ros2Bridge.new(f"timeout_{suffix}")
                .bus_discover(api, timeout=5.0)
                .action()
                .from_bus(bus_long, bus_qos)
                .to_ros(ros_name, ros_qos)
                .mapper(FibonacciActionMapper())
                .accept_timeout(_ACCEPT_S)
                .add()
                .action()
                .from_bus(bus_deadline, bus_qos)
                .to_ros(ros_name, ros_qos)
                .mapper(FibonacciActionMapper())
                .accept_timeout(_ACCEPT_S)
                .result_timeout(0.5)
                .add()
                .action()
                .from_bus(bus_missing, bus_qos)
                .to_ros(f"/no_such_action_{suffix}", ros_qos)
                .mapper(FibonacciActionMapper())
                .accept_timeout(0.5)
                .add()
                .action()
                .from_ros(ros_from, ros_qos)
                .to_bus(bus_slow, bus_qos)
                .mapper(FibonacciActionMapper())
                .accept_timeout(0.5)
                .add()
                .build()
            )
            # The bridge node is bound to this thread. Drive it here, and let the
            # caller node live on its own thread (PyNode cannot cross threads).
            stop = threading.Event()
            box: list[BaseException | None] = []

            def scenario() -> None:
                try:
                    _run_clients(
                        robot_bus,
                        api,
                        suffix,
                        bus_long,
                        bus_deadline,
                        bus_missing,
                        ros_from,
                        bus_slow,
                        server_lines,
                    )
                except BaseException as err:
                    box.append(err)
                else:
                    box.append(None)
                finally:
                    stop.set()

            threading.Thread(target=scenario, daemon=True).start()
            try:
                while not stop.wait(0.01):
                    bridge.spin_once(0.01)
            finally:
                bridge.shutdown()
            if box and box[0] is not None:
                raise box[0]
    finally:
        server.terminate()
        server.wait(timeout=5)


def _run_clients(
    robot_bus,
    api: str,
    suffix: str,
    bus_long: str,
    bus_deadline: str,
    bus_missing: str,
    ros_from: str,
    bus_slow: str,
    server_lines: list[str],
) -> None:
    from robot_bus.example_interfaces.action.v1 import (
        FibonacciFeedback,
        FibonacciGoal,
        FibonacciResult,
    )

    types = dict(
        goal_type=FibonacciGoal,
        feedback_type=FibonacciFeedback,
        result_type=FibonacciResult,
    )
    node = robot_bus.Node.discover(f"caller_{suffix}", "tcp", api_url=api, timeout=5.0)
    try:
        long_client = node.create_action_client(bus_long, **types)
        started = time.monotonic()
        result = long_client.send_goal(FibonacciGoal(order=6)).result(timeout=5.0)
        elapsed = time.monotonic() - started
        assert elapsed > 1.4, elapsed
        assert list(result.sequence) == [1, 1, 2, 3, 5]

        deadline = node.create_action_client(bus_deadline, **types)
        started = time.monotonic()
        with pytest.raises(RuntimeError, match="timed out"):
            deadline.send_goal(FibonacciGoal(order=8)).result(timeout=4.0)
        assert time.monotonic() - started < 2.0
        _wait_line(server_lines, "CANCELLED 8", 3.0)

        # The server only accepts this goal after the caller has timed out.
        with pytest.raises(RuntimeError, match="timed out"):
            long_client.send_goal(FibonacciGoal(order=9)).result(timeout=4.0)
        _wait_line(server_lines, "CANCELLED 9", 3.0)

        missing = node.create_action_client(bus_missing, **types)
        started = time.monotonic()
        with pytest.raises(RuntimeError, match="timed out"):
            missing.send_goal(FibonacciGoal(order=1)).result(timeout=3.0)
        missing_elapsed = time.monotonic() - started
        assert missing_elapsed < 1.2, missing_elapsed

        def on_slow(_goal, _ctx):
            time.sleep(1.2)
            return FibonacciResult(sequence=[1, 1, 2])

        node.create_action_server(bus_slow, on_slow, **types)
        caller = _ros_child("--ros-client", ros_from)
        caller_lines: list[str] = []
        threading.Thread(target=_read_lines, args=(caller, caller_lines), daemon=True).start()
        try:
            line = ""
            spin_deadline = time.monotonic() + 8.0
            while time.monotonic() < spin_deadline:
                node.spin_once(0.05)
                for item in caller_lines:
                    if item.startswith("ROS_RESULT"):
                        line = item
                        break
                if line:
                    break
            assert line, caller_lines
            _tag, elapsed_s, status_s = line.split()
            assert float(elapsed_s) > 0.9, line
            assert status_s == "4", line
        finally:
            caller.terminate()
            caller.wait(timeout=5)
    finally:
        node.shutdown()


def _serve(action: str) -> None:
    import rclpy
    from example_interfaces.action import Fibonacci
    from rclpy.action import ActionServer, CancelResponse, GoalResponse
    from rclpy.executors import MultiThreadedExecutor
    from rclpy.node import Node

    rclpy.init()
    node = Node("slow_fib_server")

    def execute(goal):
        for _ in range(int(goal.request.order)):
            if goal.is_cancel_requested:
                print("CANCELLED", goal.request.order, flush=True)
                goal.canceled()
                return Fibonacci.Result()
            time.sleep(_STEP_S)
        goal.succeed()
        print("SUCCEEDED", flush=True)
        return Fibonacci.Result(sequence=[1, 1, 2, 3, 5])

    def accept(goal):
        if goal.order == 9:
            time.sleep(_ACCEPT_S + 0.4)
        return GoalResponse.ACCEPT

    ActionServer(
        node,
        Fibonacci,
        action,
        execute,
        goal_callback=accept,
        cancel_callback=lambda _goal: CancelResponse.ACCEPT,
    )
    print("READY", flush=True)
    executor = MultiThreadedExecutor()
    executor.add_node(node)
    try:
        executor.spin()
    finally:
        node.destroy_node()
        rclpy.shutdown()


def _call(action: str) -> None:
    import rclpy
    from example_interfaces.action import Fibonacci
    from rclpy.action import ActionClient
    from rclpy.node import Node

    rclpy.init()
    node = Node("slow_fib_caller")
    client = ActionClient(node, Fibonacci, action)
    try:
        if not client.wait_for_server(timeout_sec=5.0):
            print("ERROR no server", flush=True)
            return
        goal = Fibonacci.Goal()
        goal.order = 1
        started = time.monotonic()
        send = client.send_goal_async(goal)
        rclpy.spin_until_future_complete(node, send, timeout_sec=5.0)
        handle = send.result()
        if handle is None or not handle.accepted:
            print("ERROR rejected", flush=True)
            return
        result = handle.get_result_async()
        rclpy.spin_until_future_complete(node, result, timeout_sec=5.0)
        wrapped = result.result()
        print(f"ROS_RESULT {time.monotonic() - started:.3f} {int(wrapped.status)}", flush=True)
    finally:
        node.destroy_node()
        rclpy.shutdown()


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--ros-server":
        _serve(sys.argv[2])
    elif len(sys.argv) == 3 and sys.argv[1] == "--ros-client":
        _call(sys.argv[2])
