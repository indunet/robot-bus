"""Cross-language conformance scenarios (tests/ros2_bridge_conformance), Python runner.

The same YAML scenarios are executed by the Rust and C++ runners; see
tests/ros2_bridge_conformance/README.md.
"""

from __future__ import annotations

from pathlib import Path

import pytest

yaml = pytest.importorskip("yaml")

SCENARIOS = Path(__file__).resolve().parents[3] / "tests" / "ros2_bridge_conformance" / "scenarios"


def _cases(suite: str):
    data = yaml.safe_load((SCENARIOS / f"{suite}.yaml").read_text())
    assert data["suite"] == suite
    return [pytest.param(c, id=c["name"]) for c in data["cases"]]


@pytest.mark.parametrize("case", _cases("rpc_error_body"))
def test_rpc_error_body(case):
    from robot_bus.ros2_bridge.builder.bridge import _rpc_error_body

    expected = case["body"].replace("\\0", "\0").encode()
    assert _rpc_error_body(case["status"], case["message"]) == expected


@pytest.mark.parametrize("case", _cases("demand"))
def test_demand(case):
    from robot_bus.ros2_bridge.builder.config import DemandTracker

    tracker = DemandTracker()
    tracker.apply_snapshot({"/old": 2}, 90, 0.0, "A")
    tracker.apply_snapshot({}, case["revision"], 1.0, case["instance"], [case["filter"]])
    tracker.apply_count("/old", 3, 89, 1.1, "A")
    assert tracker.subscribers(case["topic"]) == case["expected"]


class _TopicMapper:
    def ros_msg_type(self):
        return object

    def ros_to_bus(self, _msg) -> bytes:
        return b""

    def bus_to_ros(self, _payload: bytes):
        return None


class _RpcMapper:
    def type_name(self) -> str:
        return "test/rpc/Dummy"


def _builder(routes):
    from robot_bus.ros2_bridge import BusQos, Ros2Bridge, RosQos

    ros_qos = RosQos.keep_last(10).reliable()
    bus_qos = BusQos.depth(10)
    b = Ros2Bridge.new("conformance")
    for r in routes:
        to_bus = r["dir"] == "ros2bus"
        if r["kind"] == "topic":
            t, mapper = b.topic(), _TopicMapper()
        elif r["kind"] == "service":
            t, mapper = b.service(), _RpcMapper()
        else:
            t, mapper = b.action(), _RpcMapper()
        if to_bus:
            t = t.from_ros(r["ros"], ros_qos).to_bus(r["bus"], bus_qos)
        else:
            t = t.from_bus(r["bus"], bus_qos).to_ros(r["ros"], ros_qos)
        b = t.mapper(mapper).add()
    return b


@pytest.mark.parametrize("case", _cases("route_validation"))
def test_route_validation(case):
    problems = _builder(case["routes"]).problems()
    assert len(problems) == case["count"], problems
    for needle in case.get("problems", []):
        assert any(needle in p for p in problems), (needle, problems)
