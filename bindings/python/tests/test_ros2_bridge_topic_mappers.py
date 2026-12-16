"""Core distro topic mapper catalog (Humble/Jazzy common interfaces)."""

from __future__ import annotations

import re
from pathlib import Path

MAPPERS = Path(__file__).resolve().parents[1] / "robot_bus" / "ros2_bridge" / "mappers"
TYPE_NAME_RE = re.compile(r"`([a-z0-9_]+/msg/[A-Za-z0-9_]+)`")
EXTENSION_PREFIXES = (
    "foxglove_msgs/",
    "nav2_msgs/",
    "control_msgs/",
    "apriltag_msgs/",
)


def _type_names() -> set[str]:
    names: set[str] = set()
    for path in MAPPERS.rglob("*.py"):
        if path.name.startswith("_"):
            continue
        for match in TYPE_NAME_RE.finditer(path.read_text()):
            names.add(match.group(1))
    return names


def test_generated_topic_mapper_catalog():
    names = _type_names()
    assert 120 <= len(names) <= 130, f"expected ~125 core topic mappers, got {len(names)}"
    assert "geometry_msgs/msg/PoseStamped" in names
    assert "sensor_msgs/msg/Image" in names
    assert "std_msgs/msg/String" in names
    for name in names:
        assert not name.startswith(EXTENSION_PREFIXES), name


def test_builtin_topic_bus_names_match_protobuf_descriptors():
    from importlib import import_module
    from robot_bus.ros2_bridge.registry import resolve_mapper, topic_bus_type_name

    for name in _type_names():
        package, _, message = name.split("/")
        cls = getattr(import_module(f"robot_bus.{package}.msg.v1"), message)
        mapper = resolve_mapper(name, "msg")
        assert topic_bus_type_name(mapper) == cls.DESCRIPTOR.full_name, name


def test_pose_stamped_mapper_exists():
    from robot_bus.ros2_bridge import GeometryMsgsPoseStampedMapper

    assert GeometryMsgsPoseStampedMapper() is not None
    from robot_bus.ros2_bridge import __all__ as exports

    assert "GeometryMsgsPoseStampedMapper" in exports


if __name__ == "__main__":
    test_generated_topic_mapper_catalog()
    test_pose_stamped_mapper_exists()
    print("test_ros2_bridge_topic_mappers ok")
