"""OccupancyGrid-style int8[] ↔ proto bytes without per-cell Python ints."""

from __future__ import annotations

import array
import importlib.util
from pathlib import Path

_CONVERT_PATH = (
    Path(__file__).resolve().parents[1]
    / "robot_bus"
    / "ros2_bridge"
    / "mappers"
    / "_convert.py"
)
_spec = importlib.util.spec_from_file_location("_ros2_bridge_convert", _CONVERT_PATH)
assert _spec is not None and _spec.loader is not None
_convert = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_convert)
i8_seq_to_bytes = _convert.i8_seq_to_bytes
bytes_to_i8_seq = _convert.bytes_to_i8_seq
check_len = _convert.check_len
check_max_len = _convert.check_max_len


def test_i8_seq_roundtrip_array():
    src = array.array("b", [0, 1, -1, 100, -128, 127])
    raw = i8_seq_to_bytes(src)
    assert raw == bytes([0, 1, 255, 100, 128, 127])
    back = bytes_to_i8_seq(raw)
    assert isinstance(back, array.array)
    assert back.typecode == "b"
    assert list(back) == list(src)


def test_i8_seq_from_list_and_empty():
    raw = i8_seq_to_bytes([0, -1, 127])
    assert raw == bytes([0, 255, 127])
    assert bytes(bytes_to_i8_seq(b"")) == b""
    assert i8_seq_to_bytes(b"") == b""


def test_bytes_to_i8_seq_is_not_list():
    out = bytes_to_i8_seq(bytes(range(256)))
    assert not isinstance(out, list)
    assert len(out) == 256
    assert out[0] == 0
    assert out[128] == -128
    assert out[255] == -1


def test_fixed_array_length_is_enforced():
    check_len("sensor_msgs/Imu.orientation_covariance", 9, 9)
    for bad in (0, 6, 10):
        try:
            check_len("sensor_msgs/Imu.orientation_covariance", bad, 9)
        except ValueError as err:
            assert "orientation_covariance" in str(err)
            assert "exactly 9" in str(err) and f"got {bad}" in str(err)
        else:
            raise AssertionError(f"len {bad} must be rejected")


def test_bounded_sequence_length_is_enforced():
    check_max_len("shape_msgs/SolidPrimitive.dimensions", 0, 3)
    check_max_len("shape_msgs/SolidPrimitive.dimensions", 3, 3)
    try:
        check_max_len("shape_msgs/SolidPrimitive.dimensions", 4, 3)
    except ValueError as err:
        assert "at most 3" in str(err)
    else:
        raise AssertionError("len 4 must be rejected")


def test_generated_mappers_check_every_fixed_array():
    """Every FIXED_ARRAYS entry in the generator must be enforced by the Python mapper."""
    import re

    root = Path(__file__).resolve().parents[1] / "robot_bus" / "ros2_bridge" / "mappers"
    generator = Path(__file__).resolve().parents[3] / "scripts" / "generate_topic_mappers.py"
    table = re.findall(
        r'\("(\w+)/msg/(\w+)", "(\w+)"\): \("(exact|max)", (\d+)\)', generator.read_text()
    )
    assert len(table) >= 15
    for pkg, name, field, kind, n in table:
        stem = re.sub(r"(?<!^)(?=[A-Z])", "_", name).lower().replace("u_u_i_d", "uuid")
        text = (root / pkg / f"{stem}.py").read_text()
        helper = "check_len" if kind == "exact" else "check_max_len"
        assert f'_convert.{helper}("{pkg}/{name}.{field}"' in text, (pkg, name, field)
        assert f"), {n})" in text
