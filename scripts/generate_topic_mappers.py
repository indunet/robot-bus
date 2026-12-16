#!/usr/bin/env python3
"""Generate typed ROS↔protobuf topic mappers.

Reads proto/*/msg/v1/*.proto plus existing mapper file headers, then rewrites:

- Rust: crates/robot-bus-ros2/src/mappers/<pkg>/<msg>.rs (except gold samples)
- Python: bindings/python/robot_bus/ros2_bridge/mappers/<pkg>/<msg>.py
- C++: bindings/cpp/include/robot_bus/ros2_bridge/mappers/<pkg>/<msg>.hpp
  and umbrella bindings/cpp/include/robot_bus/ros2_bridge_topic_mappers.hpp

Only packages in CORE_BRIDGE_PACKAGES are generated. Extension stacks
(nav2 / control / foxglove / apriltag) are not bridge builtins — users write
Typed*Mapper themselves. Service/action builtins stay hand-written.
"""

from __future__ import annotations

import re
import shutil
import subprocess
from collections import defaultdict
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PROTO = ROOT / "proto"
MAPPERS = ROOT / "crates" / "robot-bus-ros2" / "src" / "mappers"
GENERATED = ROOT / "crates" / "robot-bus" / "src" / "generated"

GOLD = {
    MAPPERS / "std_msgs" / "string.rs",
    MAPPERS / "std_msgs" / "empty.rs",
    MAPPERS / "sensor_msgs" / "image.rs",
    MAPPERS / "sensor_msgs" / "range.rs",  # Jazzy adds variance.
    MAPPERS / "nav_msgs" / "occupancy_grid.rs",
}

# Humble/Jazzy distro-common interface packages only (bridge builtins).
CORE_BRIDGE_PACKAGES = frozenset(
    {
        "action_msgs",
        "builtin_interfaces",
        "diagnostic_msgs",
        "geometry_msgs",
        "nav_msgs",
        "sensor_msgs",
        "shape_msgs",
        "std_msgs",
        "stereo_msgs",
        "tf2_msgs",
        "trajectory_msgs",
        "unique_identifier_msgs",
        "visualization_msgs",
    }
)

INT8_BYTES = {
    ("nav_msgs/msg/OccupancyGrid", "data"),
    ("nav_msgs/msg/OccupancyGridUpdate", "data"),
    ("std_msgs/msg/Int8MultiArray", "data"),
}

OCTET_BOOL = {
    ("sensor_msgs/msg/Image", "is_bigendian"),
}

# ROS integer field overrides: (Rust field type, to_bus expr, to_ros expr)
WRAPPER_CAST = {
    ("std_msgs/msg/Int8", "data"): ("i8", "{ros} as i32", "{bus} as i8"),
    ("std_msgs/msg/Int16", "data"): ("i16", "{ros} as i32", "{bus} as i16"),
    ("std_msgs/msg/UInt8", "data"): ("u8", "u32::from({ros})", "{bus} as u8"),
    ("std_msgs/msg/UInt16", "data"): ("u16", "u32::from({ros})", "{bus} as u16"),
    ("std_msgs/msg/Byte", "data"): ("u8", "u32::from({ros})", "{bus} as u8"),
    ("std_msgs/msg/Char", "data"): ("u8", "u32::from({ros})", "{bus} as u8"),
    ("sensor_msgs/msg/PointField", "datatype"): ("u8", "u32::from({ros})", "{bus} as u8"),
    ("sensor_msgs/msg/NavSatStatus", "status"): ("i8", "i32::from({ros})", "{bus} as i8"),
    ("sensor_msgs/msg/NavSatStatus", "service"): ("u16", "u32::from({ros})", "{bus} as u16"),
    ("action_msgs/msg/GoalStatus", "status"): ("i8", "i32::from({ros})", "{bus} as i8"),
}

# ROS fixed-size arrays (`T[N]`) and bounded sequences (`T[<=N]`) that arrive as protobuf
# `repeated`/`bytes`. The wire format cannot express the bound, so every language checks it
# before converting instead of silently padding / truncating.
# (ros_type, field) -> ("exact" | "max", N)
FIXED_ARRAYS = {
    ("geometry_msgs/msg/PoseWithCovariance", "covariance"): ("exact", 36),
    ("geometry_msgs/msg/TwistWithCovariance", "covariance"): ("exact", 36),
    ("geometry_msgs/msg/AccelWithCovariance", "covariance"): ("exact", 36),
    ("sensor_msgs/msg/Imu", "orientation_covariance"): ("exact", 9),
    ("sensor_msgs/msg/Imu", "angular_velocity_covariance"): ("exact", 9),
    ("sensor_msgs/msg/Imu", "linear_acceleration_covariance"): ("exact", 9),
    ("sensor_msgs/msg/MagneticField", "magnetic_field_covariance"): ("exact", 9),
    ("sensor_msgs/msg/NavSatFix", "position_covariance"): ("exact", 9),
    ("sensor_msgs/msg/CameraInfo", "k"): ("exact", 9),
    ("sensor_msgs/msg/CameraInfo", "r"): ("exact", 9),
    ("sensor_msgs/msg/CameraInfo", "p"): ("exact", 12),
    ("shape_msgs/msg/Plane", "coef"): ("exact", 4),
    ("shape_msgs/msg/MeshTriangle", "vertex_indices"): ("exact", 3),
    ("shape_msgs/msg/SolidPrimitive", "dimensions"): ("max", 3),
    ("unique_identifier_msgs/msg/UUID", "uuid"): ("exact", 16),
}

# Filled by main(): ros_type -> Msg, used to follow nested messages when deciding
# whether a mapper needs a length check.
ALL_MSGS: dict = {}
_NEEDS_CHECK_MEMO: dict[str, bool] = {}


def needs_check(ros_type: str, existing: dict, _stack: tuple = ()) -> bool:
    """True when converting `ros_type` bus→ROS can hit a fixed-array bound."""
    if ros_type in _NEEDS_CHECK_MEMO:
        return _NEEDS_CHECK_MEMO[ros_type]
    msg = ALL_MSGS.get(ros_type)
    result = False
    if msg is not None and ros_type not in _stack:
        for f in msg.fields:
            if (ros_type, f.name) in FIXED_ARRAYS:
                result = True
            elif (
                f.nested_ros_type
                and f.nested_ros_type in existing
                and needs_check(f.nested_ros_type, existing, _stack + (ros_type,))
            ):
                result = True
            if result:
                break
    _NEEDS_CHECK_MEMO[ros_type] = result
    return result


SCALAR_ROS = {
    "bool": "bool",
    "int32": "i32",
    "int64": "i64",
    "uint32": "u32",
    "uint64": "u64",
    "sint32": "i32",
    "sint64": "i64",
    "fixed32": "u32",
    "fixed64": "u64",
    "sfixed32": "i32",
    "sfixed64": "i64",
    "float": "f32",
    "double": "f64",
}

RUST_KEYWORDS = {
    "as", "async", "await", "break", "const", "continue", "crate", "dyn",
    "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in",
    "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return",
    "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while",
}


@dataclass
class Field:
    name: str
    proto_type: str
    repeated: bool
    optional: bool
    is_bytes: bool
    is_string: bool
    is_timestamp: bool
    is_duration: bool
    is_enum: bool
    nested_ros_type: str | None


@dataclass
class Msg:
    ros_type: str
    package: str
    name: str
    proto_stem: str = ""
    fields: list[Field] = field(default_factory=list)


def snake(name: str) -> str:
    name = name.replace("TF", "Tf").replace("UV", "Uv").replace("UUID", "Uuid")
    name = name.replace("DOF", "Dof").replace("JSON", "Json").replace("RGBA", "Rgba")
    name = re.sub(r"([A-Z]+)([A-Z][a-z])", r"\1_\2", name)
    name = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", name)
    return name.replace("__", "_").lower()


def to_upper_camel(name: str) -> str:
    s = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", name)
    s = re.sub(r"([A-Z]+)([A-Z][a-z])", r"\1_\2", s)
    parts = re.split(r"[^a-zA-Z0-9]+", s)
    return "".join(p[:1].upper() + p[1:].lower() if p else "" for p in parts)


def to_snake_field(name: str) -> str:
    s = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", name)
    s = re.sub(r"([A-Z]+)([A-Z][a-z])", r"\1_\2", s)
    return s.replace("-", "_").lower()


def bus_field(name: str) -> str:
    s = to_snake_field(name)
    return f"r#{s}" if s in RUST_KEYWORDS else s


def ros_field(name: str) -> str:
    s = to_snake_field(name)
    return f"{s}_" if s in RUST_KEYWORDS else s


def collect_enum_names() -> set[str]:
    names: set[str] = set()
    for path in PROTO.rglob("*/msg/v1/*.proto"):
        text = path.read_text()
        for m in re.finditer(r"\benum\s+(\w+)\s*\{", text):
            names.add(m.group(1))
    return names


def load_prost_names() -> dict[str, str]:
    """Proto message name → prost Rust struct name."""
    out: dict[str, str] = {}
    if not GENERATED.is_dir():
        return out
    for path in GENERATED.rglob("*.rs"):
        text = path.read_text()
        for m in re.finditer(
            r'pub struct (\w+)\s*\{.*?const NAME:\s*&\'static str = "([^"]+)"',
            text,
            re.S,
        ):
            out[m.group(2)] = m.group(1)
    return out


def parse_proto_file(path: Path, enum_names: set[str]) -> list[Msg]:
    text = path.read_text()
    pkg_m = re.search(r"package\s+([\w.]+);", text)
    if not pkg_m:
        return []
    parts = pkg_m.group(1).split(".")
    package = parts[0]
    kind = parts[1] if len(parts) > 1 else "msg"
    if kind != "msg":
        return []

    msgs: list[Msg] = []
    # Only top-level messages (depth 0).
    i = 0
    depth = 0
    while i < len(text):
        if text[i] == "{":
            depth += 1
            i += 1
            continue
        if text[i] == "}":
            depth -= 1
            i += 1
            continue
        if depth == 0:
            m = re.match(r"\bmessage\s+(\w+)\s*\{", text[i:])
            if m:
                name = m.group(1)
                start = i + m.end()
                inner_depth = 1
                j = start
                while j < len(text) and inner_depth:
                    if text[j] == "{":
                        inner_depth += 1
                    elif text[j] == "}":
                        inner_depth -= 1
                    j += 1
                body = text[start : j - 1]
                msgs.append(
                    Msg(
                        ros_type=f"{package}/msg/{name}",
                        package=package,
                        name=name,
                        proto_stem=path.stem,
                        fields=parse_fields(body, package, enum_names),
                    )
                )
                i = j
                continue
        i += 1
    return msgs


def parse_fields(body: str, package: str, enum_names: set[str]) -> list[Field]:
    fields: list[Field] = []
    # Strip nested message/enum blocks so their contents are not parsed as fields.
    stripped = []
    i = 0
    while i < len(body):
        m = re.match(r"\b(message|enum)\s+\w+\s*\{", body[i:])
        if m:
            start = i + m.end()
            depth = 1
            j = start
            while j < len(body) and depth:
                if body[j] == "{":
                    depth += 1
                elif body[j] == "}":
                    depth -= 1
                j += 1
            i = j
            continue
        stripped.append(body[i])
        i += 1
    flat = re.sub(r"//.*?$", "", "".join(stripped), flags=re.M)

    for line in flat.split(";"):
        line = line.strip()
        if not line:
            continue
        fm = re.match(
            r"(repeated\s+|optional\s+)?([\w.]+)\s+(\w+)\s*=\s*\d+",
            line,
        )
        if not fm:
            continue
        prefix = (fm.group(1) or "").strip()
        repeated = prefix == "repeated"
        optional = prefix == "optional"
        ptype = fm.group(2)
        fname = fm.group(3)
        is_bytes = ptype == "bytes"
        is_string = ptype == "string"
        is_timestamp = ptype == "google.protobuf.Timestamp"
        is_duration = ptype == "google.protobuf.Duration"
        last = ptype.rsplit(".", 1)[-1]
        is_enum = (not is_timestamp and not is_duration
                   and ptype not in SCALAR_ROS
                   and ptype not in ("bytes", "string", "bool")
                   and last in enum_names)
        nested = None
        if (
            not is_timestamp
            and not is_duration
            and not is_enum
            and ptype not in SCALAR_ROS
            and ptype not in ("bytes", "string", "bool")
        ):
            if "." in ptype:
                segs = ptype.split(".")
                nested = f"{segs[0]}/msg/{segs[-1]}"
            else:
                nested = f"{package}/msg/{ptype}"
        fields.append(
            Field(
                name=fname,
                proto_type=ptype,
                repeated=repeated,
                optional=optional,
                is_bytes=is_bytes,
                is_string=is_string,
                is_timestamp=is_timestamp,
                is_duration=is_duration,
                is_enum=is_enum,
                nested_ros_type=nested,
            )
        )
    return fields


def load_all_msgs(enum_names: set[str]) -> dict[str, Msg]:
    by_type: dict[str, Msg] = {}
    for path in PROTO.rglob("*/msg/v1/*.proto"):
        for msg in parse_proto_file(path, enum_names):
            by_type[msg.ros_type] = msg
    return by_type


def existing_mappers() -> list[tuple[Path, str, str]]:
    out = []
    skip = {"mod.rs", "common.rs", "convert.rs"}
    for path in sorted(MAPPERS.rglob("*.rs")):
        if path.name in skip or path.parent.name in {
            "action",
            "service",
            "action_bridges",
            "service_bridges",
        }:
            continue
        if path.name in {"action_bridges.rs", "service_bridges.rs"}:
            continue
        pkg = path.parent.name
        if pkg not in CORE_BRIDGE_PACKAGES:
            continue
        text = path.read_text()
        sm = re.search(r"pub struct (\w+Mapper);", text)
        tm = re.search(r"//! Typed mapper for `([^`]+)`", text)
        if not sm or not tm:
            continue
        out.append((path, sm.group(1), tm.group(1)))
    return out


def convert_fn_name(path: Path) -> str:
    return path.stem


def nested_fn_path(ros_type: str, existing: dict[str, tuple[Path, str]]) -> str | None:
    if ros_type not in existing:
        return None
    path, _struct = existing[ros_type]
    rel = path.relative_to(MAPPERS)
    pkg = rel.parts[0]
    stem = rel.stem
    return f"crate::mappers::{pkg}::{stem}::{stem}"


def to_bus_expr(msg: Msg, f: Field, existing: dict[str, tuple[Path, str]]) -> str:
    ros = f"msg.{ros_field(f.name)}"
    key = (msg.ros_type, f.name)
    if key in WRAPPER_CAST:
        return WRAPPER_CAST[key][1].format(ros=ros, bus="unused")
    if key in OCTET_BOOL:
        return f"crate::mappers::convert::octet_to_bool({ros})"
    if f.is_timestamp:
        conv = "crate::mappers::convert::time_to_timestamp"
        if f.optional:
            return f"{ros}.map({conv})"
        return f"Some({conv}({ros}))"
    if f.is_duration:
        conv = "crate::mappers::convert::duration_to_proto"
        if f.optional:
            return f"{ros}.map({conv})"
        return f"Some({conv}({ros}))"
    if f.is_enum:
        return f"{ros} as i32"
    if f.is_bytes and key in INT8_BYTES:
        return f"crate::mappers::convert::i8_seq_to_bytes({ros})"
    if f.is_bytes:
        return f"crate::mappers::convert::IntoU8Vec::into_u8_vec({ros})"
    if f.is_string and f.repeated:
        return f"crate::mappers::convert::string_seq({ros})"
    if f.is_string:
        return f"crate::mappers::convert::from_ros_string({ros})"
    if f.nested_ros_type:
        base = nested_fn_path(f.nested_ros_type, existing)
        if not base:
            raise SystemExit(
                f"nested {f.nested_ros_type} for {msg.ros_type}.{f.name} has no mapper"
            )
        if f.repeated:
            return f"{ros}.into_iter().map({base}_to_bus).collect()"
        if f.optional:
            return f"{ros}.map({base}_to_bus)"
        return f"Some({base}_to_bus({ros}))"
    if f.repeated:
        if f.proto_type == "double":
            return f"crate::mappers::convert::f64_seq({ros})"
        if f.proto_type == "float":
            return f"crate::mappers::convert::f32_seq({ros})"
        if f.proto_type == "int32":
            return f"crate::mappers::convert::i32_seq({ros})"
        if f.proto_type == "int64":
            return f"crate::mappers::convert::i64_seq({ros})"
        if f.proto_type in ("uint32", "fixed32"):
            return f"crate::mappers::convert::u32_seq({ros})"
        return f"{ros}.into_iter().collect()"
    if f.optional and f.proto_type in SCALAR_ROS:
        return ros
    # ROS fields mapped to Protobuf int32/uint32 can use narrower integer types.
    if f.proto_type in ("int32", "uint32"):
        return f"{ros}.into()"
    return ros


def to_ros_expr(msg: Msg, f: Field, existing: dict[str, tuple[Path, str]]) -> str:
    bus = f"bus.{bus_field(f.name)}"
    key = (msg.ros_type, f.name)
    if key in WRAPPER_CAST:
        return WRAPPER_CAST[key][2].format(ros="unused", bus=bus)
    if key in OCTET_BOOL:
        return f"crate::mappers::convert::bool_to_octet({bus})"
    if f.is_timestamp:
        conv = "crate::mappers::convert::timestamp_to_time"
        if f.optional:
            return f"{bus}.map({conv})"
        return f"{conv}({bus}.unwrap_or_default())"
    if f.is_duration:
        conv = "crate::mappers::convert::proto_to_duration"
        if f.optional:
            return f"{bus}.map({conv})"
        return f"{conv}({bus}.unwrap_or_default())"
    if f.is_enum:
        return f"{bus} as i32"
    if f.is_bytes and key in INT8_BYTES:
        return f"crate::mappers::convert::bytes_to_i8_seq({bus})"
    if f.is_bytes:
        return f"crate::mappers::convert::FromByteSeq::from_byte_seq({bus})"
    if f.is_string and f.repeated:
        return f"crate::mappers::convert::ros_string_seq({bus})"
    if f.is_string:
        return f"crate::mappers::convert::to_ros_string({bus})"
    if f.nested_ros_type:
        base = nested_fn_path(f.nested_ros_type, existing)
        if f.repeated:
            return f"{bus}.into_iter().map({base}_to_ros).collect()"
        if f.optional:
            return f"{bus}.map({base}_to_ros)"
        return f"{base}_to_ros({bus}.unwrap_or_default())"
    if f.repeated and f.proto_type == "double":
        return f"crate::mappers::convert::FromF64Seq::from_f64_seq({bus})"
    if f.repeated and f.proto_type == "int32":
        return f"crate::mappers::convert::FromI32Seq::from_i32_seq({bus})"
    if f.repeated and f.proto_type in ("uint32", "fixed32"):
        return f"crate::mappers::convert::FromU32Seq::from_u32_seq({bus})"
    if f.repeated:
        return bus
    # Infer the integer width from the ROS field type.
    if f.proto_type in ("int32", "uint32"):
        return f"{bus} as _"
    return bus


def rust_ros_path(ros_type: str) -> str:
    pkg, _, name = ros_type.partition("/msg/")
    return f"ros_env::{pkg}::msg::{name}"


def rust_bus_path(ros_type: str, prost_names: dict[str, str]) -> str:
    pkg, _, name = ros_type.partition("/msg/")
    rust = prost_names.get(name, to_upper_camel(name))
    return f"robot_bus::{pkg}::msg::v1::{rust}"


def emit_mapper(
    path: Path,
    struct: str,
    msg: Msg,
    existing: dict[str, tuple[Path, str]],
    prost_names: dict[str, str],
) -> str:
    fn = convert_fn_name(path)
    ros_ty = rust_ros_path(msg.ros_type)
    bus_ty = rust_bus_path(msg.ros_type, prost_names)
    to_bus_fields = []
    to_ros_fields = []
    for f in msg.fields:
        to_bus_fields.append(f"        {bus_field(f.name)}: {to_bus_expr(msg, f, existing)},")
        to_ros_fields.append(f"        {ros_field(f.name)}: {to_ros_expr(msg, f, existing)},")
    to_bus_body = "\n".join(to_bus_fields)
    to_ros_body = "\n".join(to_ros_fields)
    fn_msg = "msg" if msg.fields else "_msg"
    fn_bus = "bus" if msg.fields else "_bus"
    if msg.fields:
        to_bus_init = f"{bus_ty} {{\n{to_bus_body}\n    }}"
        to_ros_init = f"{ros_ty} {{\n{to_ros_body}\n    }}"
    else:
        to_bus_init = f"{bus_ty} {{}}"
        to_ros_init = f"{ros_ty} {{}}"
    check_fn = ""
    check_call = ""
    if needs_check(msg.ros_type, existing):
        stmts = []
        for f in msg.fields:
            spec = FIXED_ARRAYS.get((msg.ros_type, f.name))
            label = f"{msg.ros_type.replace('/msg/', '/')}.{f.name}"
            if spec:
                helper = "check_len" if spec[0] == "exact" else "check_max_len"
                stmts.append(
                    f'    crate::mappers::convert::{helper}("{label}", bus.{bus_field(f.name)}.len(), {spec[1]})?;'
                )
            elif (
                f.nested_ros_type
                and f.nested_ros_type in existing
                and needs_check(f.nested_ros_type, existing)
            ):
                nested = f"{nested_fn_path(f.nested_ros_type, existing)}_check"
                if f.repeated:
                    stmts.append(
                        f"    for item in &bus.{bus_field(f.name)} {{\n        {nested}(item)?;\n    }}"
                    )
                else:
                    stmts.append(
                        f"    if let Some(item) = &bus.{bus_field(f.name)} {{\n        {nested}(item)?;\n    }}"
                    )
        check_body = "\n".join(stmts)
        check_fn = (
            f"/// Rejects payloads that do not fit this message's fixed-size ROS arrays.\n"
            f"pub(crate) fn {fn}_check({fn_bus}: &{bus_ty}) -> robot_bus::errors::Result<()> {{\n"
            f"{check_body}\n    Ok(())\n}}\n\n"
        ).replace(f"{fn_bus}: &{bus_ty}", f"bus: &{bus_ty}")
        check_call = f"{fn}_check(&msg)?;\n        "
    return f'''//! Typed mapper for `{msg.ros_type}`.

use crate::mapper::TypedTopicMapper;

pub(crate) fn {fn}_to_bus({fn_msg}: {ros_ty}) -> {bus_ty} {{
    {to_bus_init}
}}

{check_fn}pub(crate) fn {fn}_to_ros({fn_bus}: {bus_ty}) -> {ros_ty} {{
    {to_ros_init}
}}

#[derive(Clone, Copy, Debug, Default)]
pub struct {struct};

impl TypedTopicMapper for {struct} {{
    type Ros = {ros_ty};
    type Bus = {bus_ty};

    fn ros_to_bus(&self, msg: Self::Ros) -> robot_bus::errors::Result<Self::Bus> {{
        Ok({fn}_to_bus(msg))
    }}

    fn bus_to_ros(&self, msg: Self::Bus) -> robot_bus::errors::Result<Self::Ros> {{
        {check_call}Ok({fn}_to_ros(msg))
    }}
}}
'''


PY_MAPPERS = ROOT / "bindings" / "python" / "robot_bus" / "ros2_bridge" / "mappers"
CPP_MAPPERS = ROOT / "bindings" / "cpp" / "include" / "robot_bus" / "ros2_bridge" / "mappers"
CPP_CONVERT = CPP_MAPPERS / "convert.hpp"
CPP_UMBRELLA = (
    ROOT / "bindings" / "cpp" / "include" / "robot_bus" / "ros2_bridge_topic_mappers.hpp"
)

PY_GOLD_FILES = {
    PY_MAPPERS / "string.py",
    PY_MAPPERS / "image.py",
}
PY_GOLD_TYPES = {
    "std_msgs/msg/String",
    "sensor_msgs/msg/Image",
}
CPP_GOLD_TYPES = set(PY_GOLD_TYPES)

KEEP_PY_MANUAL = (
    "FibonacciActionMapper",
    "SensorMsgsImageMapper",
    "SetBoolServiceMapper",
    "StdMsgsStringMapper",
    "TriggerServiceMapper",
)


def py_mod_path(ros_type: str) -> tuple[str, str]:
    pkg, _, name = ros_type.partition("/msg/")
    return pkg, snake(name)


def nested_py_import(ros_type: str) -> tuple[str, str]:
    pkg, stem = py_mod_path(ros_type)
    return f"robot_bus.ros2_bridge.mappers.{pkg}.{stem}", stem


def py_ros_to_bus_value(msg: Msg, f: Field) -> str:
    ros = f"msg.{f.name}"
    key = (msg.ros_type, f.name)
    if key in WRAPPER_CAST:
        return f"int({ros})"
    if key in OCTET_BOOL:
        return f"bool({ros})"
    if f.is_timestamp:
        return f"_convert.time_to_timestamp({ros})"
    if f.is_duration:
        return f"_convert.duration_to_proto({ros})"
    if f.is_enum:
        return f"int({ros})"
    if f.is_bytes and key in INT8_BYTES:
        return f"_convert.i8_seq_to_bytes({ros})"
    if f.is_bytes:
        return f"bytes({ros})"
    if f.is_string and f.repeated:
        return f"[str(x) for x in {ros}]"
    if f.is_string:
        return f"str({ros})"
    if f.nested_ros_type:
        _, stem = nested_py_import(f.nested_ros_type)
        fn = f"{stem}_to_bus"
        if f.repeated:
            return f"[{fn}(x) for x in {ros}]"
        return f"{fn}({ros})"
    if f.repeated:
        return f"list({ros})"
    return ros


def py_bus_to_ros_value(msg: Msg, f: Field, bus_expr: str) -> str:
    key = (msg.ros_type, f.name)
    if key in WRAPPER_CAST:
        return f"int({bus_expr})"
    if key in OCTET_BOOL:
        return f"int(bool({bus_expr}))"
    if f.is_timestamp:
        return f"_convert.timestamp_to_time({bus_expr})"
    if f.is_duration:
        return f"_convert.proto_to_duration({bus_expr})"
    if f.is_enum:
        return f"int({bus_expr})"
    if f.is_bytes and key in INT8_BYTES:
        return f"_convert.bytes_to_i8_seq({bus_expr})"
    if f.is_bytes:
        return f"bytes({bus_expr})"
    if f.is_string and f.repeated:
        return f"[str(x) for x in {bus_expr}]"
    if f.is_string:
        return f"str({bus_expr})"
    if f.nested_ros_type:
        _, stem = nested_py_import(f.nested_ros_type)
        fn = f"{stem}_to_ros"
        if f.repeated:
            return f"[{fn}(x) for x in {bus_expr}]"
        return f"{fn}({bus_expr})"
    if f.repeated:
        return f"list({bus_expr})"
    return bus_expr


def emit_python(struct: str, msg: Msg, existing: dict[str, tuple[Path, str]]) -> str:
    pkg, stem = py_mod_path(msg.ros_type)
    nested_imports = []
    seen = set()
    for f in msg.fields:
        if f.nested_ros_type and f.nested_ros_type in existing:
            mod, nstem = nested_py_import(f.nested_ros_type)
            if nstem not in seen:
                seen.add(nstem)
                nested_imports.append(
                    f"from {mod} import {nstem}_to_bus, {nstem}_to_ros"
                )
    nested_block = "\n".join(nested_imports)
    to_bus_lines = []
    to_ros_lines = []
    for f in msg.fields:
        val = py_ros_to_bus_value(msg, f)
        if f.nested_ros_type and not f.repeated:
            to_bus_lines.append(f"    bus.{f.name}.CopyFrom({val})")
        elif f.nested_ros_type and f.repeated:
            to_bus_lines.append(f"    bus.{f.name}.extend({val})")
        elif f.repeated and not f.is_bytes:
            to_bus_lines.append(f"    bus.{f.name}.extend({val})")
        else:
            to_bus_lines.append(f"    bus.{f.name} = {val}")
        b = f"bus.{f.name}"
        spec = FIXED_ARRAYS.get((msg.ros_type, f.name))
        if spec:
            helper = "check_len" if spec[0] == "exact" else "check_max_len"
            label = f"{msg.ros_type.replace('/msg/', '/')}.{f.name}"
            to_ros_lines.append(f'    _convert.{helper}("{label}", len({b}), {spec[1]})')
        to_ros_lines.append(f"    out.{f.name} = {py_bus_to_ros_value(msg, f, b)}")
    to_bus_body = "\n".join(to_bus_lines) if to_bus_lines else "    pass"
    to_ros_body = "\n".join(to_ros_lines) if to_ros_lines else "    pass"
    nested_extra = f"\n{nested_block}" if nested_block else ""
    return f'''"""Generated mapper for `{msg.ros_type}`."""

from __future__ import annotations

from robot_bus.ros2_bridge.mappers import _convert{nested_extra}

_BusMsg = None


def _bus_cls():
    global _BusMsg
    if _BusMsg is None:
        from robot_bus.{pkg}.msg.v1 import {msg.name} as BusMsg

        _BusMsg = BusMsg
    return _BusMsg


def {stem}_to_bus(msg):
    BusMsg = _bus_cls()
    bus = BusMsg()
{to_bus_body}
    return bus


def {stem}_to_ros(bus):
    from {pkg}.msg import {msg.name} as RosMsg

    out = RosMsg()
{to_ros_body}
    return out


class {struct}:
    _ros_type = None

    def ros_msg_type(self):
        cls = type(self)
        if cls._ros_type is None:
            from {pkg}.msg import {msg.name} as RosMsg

            cls._ros_type = RosMsg
        return cls._ros_type

    def ros_to_bus(self, msg) -> bytes:
        return {stem}_to_bus(msg).SerializeToString()

    def bus_to_ros(self, payload: bytes):
        BusMsg = _bus_cls()
        bus = BusMsg()
        bus.ParseFromString(payload)
        return {stem}_to_ros(bus)
'''


def cpp_ros_include(msg: Msg) -> str:
    _, stem = py_mod_path(msg.ros_type)
    return f"<{msg.package}/msg/{stem}.hpp>"


def cpp_bus_type(msg: Msg) -> str:
    # C++ protobuf namespaces follow proto `package` (e.g. geometry_msgs.msg.v1),
    # not the include prefix `robot_bus/`.
    return f"::{msg.package}::msg::v1::{msg.name}"


def cpp_ros_type(msg: Msg) -> str:
    return f"::{msg.package}::msg::{msg.name}"


def cpp_nested_fn(ros_type: str, existing: dict[str, tuple[Path, str]], kind: str) -> str:
    path, _ = existing[ros_type]
    stem = path.stem
    ns = ros_type.split("/")[0]
    return f"::robot_bus::ros2_bridge_mappers::{ns}::{stem}_{kind}"


def cpp_to_bus_stmt(msg: Msg, f: Field, existing: dict[str, tuple[Path, str]]) -> str:
    ros = f"msg.{f.name}"
    key = (msg.ros_type, f.name)
    setter = f.name
    if key in WRAPPER_CAST:
        return f"  bus.set_{setter}(static_cast<int32_t>({ros}));"
    if key in OCTET_BOOL:
        return f"  bus.set_{setter}({ros} != 0);"
    if f.is_timestamp:
        return f"  *bus.mutable_{setter}() = ::robot_bus::ros2_bridge_mappers::time_to_timestamp({ros});"
    if f.is_duration:
        return f"  *bus.mutable_{setter}() = ::robot_bus::ros2_bridge_mappers::duration_to_proto({ros});"
    if f.is_enum:
        return f"  bus.set_{setter}(static_cast<int32_t>({ros}));"
    if f.is_bytes and key in INT8_BYTES:
        return (
            f"  bus.set_{setter}(reinterpret_cast<const char *>({ros}.data()), {ros}.size());"
        )
    if f.is_bytes:
        return (
            f"  bus.set_{setter}(reinterpret_cast<const char *>({ros}.data()), {ros}.size());"
        )
    if f.is_string and f.repeated:
        return (
            f"  for (const auto &x : {ros}) {{\n    bus.add_{setter}(x.c_str());\n  }}"
        )
    if f.is_string:
        return f"  bus.set_{setter}({ros}.c_str());"
    if f.nested_ros_type:
        fn = cpp_nested_fn(f.nested_ros_type, existing, "to_bus")
        if f.repeated:
            return (
                f"  for (const auto &x : {ros}) {{\n    *bus.add_{setter}() = {fn}(x);\n  }}"
            )
        return f"  *bus.mutable_{setter}() = {fn}({ros});"
    if f.repeated:
        return f"  for (auto x : {ros}) {{\n    bus.add_{setter}(x);\n  }}"
    if f.proto_type == "bool":
        return f"  bus.set_{setter}({ros});"
    return f"  bus.set_{setter}({ros});"


def cpp_to_ros_stmt(msg: Msg, f: Field, existing: dict[str, tuple[Path, str]]) -> str:
    stmt = _cpp_to_ros_stmt(msg, f, existing)
    spec = FIXED_ARRAYS.get((msg.ros_type, f.name))
    if not spec:
        return stmt
    helper = "check_len" if spec[0] == "exact" else "check_max_len"
    label = f"{msg.ros_type.replace('/msg/', '/')}.{f.name}"
    return (
        f'  ::robot_bus::ros2_bridge_mappers::{helper}("{label}", '
        f"static_cast<std::size_t>(bus.{f.name}().size()), {spec[1]});\n{stmt}"
    )


def _cpp_to_ros_stmt(msg: Msg, f: Field, existing: dict[str, tuple[Path, str]]) -> str:
    bus = f"bus.{f.name}()"
    key = (msg.ros_type, f.name)
    if key in WRAPPER_CAST:
        cpp_ty = {"i8": "int8_t", "i16": "int16_t", "u8": "uint8_t", "u16": "uint16_t"}.get(
            WRAPPER_CAST[key][0], "int32_t"
        )
        return f"  out.{f.name} = static_cast<{cpp_ty}>({bus});"
    if key in OCTET_BOOL:
        return f"  out.{f.name} = {bus} ? 1 : 0;"
    if f.is_timestamp:
        return f"  out.{f.name} = ::robot_bus::ros2_bridge_mappers::timestamp_to_time({bus});"
    if f.is_duration:
        return f"  out.{f.name} = ::robot_bus::ros2_bridge_mappers::proto_to_duration({bus});"
    if f.is_enum:
        return f"  out.{f.name} = {bus};"
    if f.is_bytes and key in INT8_BYTES:
        return f"  out.{f.name} = ::robot_bus::ros2_bridge_mappers::bytes_to_i8_seq({bus});"
    if f.is_bytes:
        return (
            f"  ::robot_bus::ros2_bridge_mappers::copy_seq(out.{f.name}, {bus});"
        )
    if f.is_string and f.repeated:
        return (
            f"  out.{f.name}.clear();\n"
            f"  for (const auto &x : {bus}) {{\n    out.{f.name}.push_back(x);\n  }}"
        )
    if f.is_string:
        return f"  out.{f.name} = {bus};"
    if f.nested_ros_type:
        fn = cpp_nested_fn(f.nested_ros_type, existing, "to_ros")
        if f.repeated:
            return (
                f"  out.{f.name}.clear();\n"
                f"  for (const auto &x : {bus}) {{\n    out.{f.name}.push_back({fn}(x));\n  }}"
            )
        return f"  out.{f.name} = {fn}({bus});"
    if f.repeated:
        return (
            f"  ::robot_bus::ros2_bridge_mappers::copy_seq(out.{f.name}, {bus});"
        )
    return f"  out.{f.name} = {bus};"


def emit_cpp_convert_hpp() -> str:
    return '''#pragma once

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <stdexcept>
#include <string>
#include <vector>

#ifdef ROBOT_BUS_HAS_ROS2
#include <builtin_interfaces/msg/duration.hpp>
#include <builtin_interfaces/msg/time.hpp>
#include <google/protobuf/duration.pb.h>
#include <google/protobuf/timestamp.pb.h>
#endif

namespace robot_bus {
namespace ros2_bridge_mappers {

/// Reject a payload that cannot fill a fixed-size ROS array (`T[N]`).
inline void check_len(const char *field, std::size_t actual, std::size_t expected) {
  if (actual != expected) {
    throw std::invalid_argument(std::string(field) + ": expected exactly " +
                                std::to_string(expected) + " elements, got " +
                                std::to_string(actual));
  }
}

/// Reject a payload that exceeds a bounded ROS sequence (`T[<=N]`).
inline void check_max_len(const char *field, std::size_t actual, std::size_t max) {
  if (actual > max) {
    throw std::invalid_argument(std::string(field) + ": expected at most " +
                                std::to_string(max) + " elements, got " +
                                std::to_string(actual));
  }
}

/// `std::vector` (and ROS bounded vectors) have `assign`; ROS fixed arrays do not.
template <typename Dst, typename Src>
auto copy_seq(Dst &dst, const Src &src, int)
    -> decltype(dst.assign(src.begin(), src.end()), void()) {
  dst.assign(src.begin(), src.end());
}

template <typename Dst, typename Src>
void copy_seq(Dst &dst, const Src &src, long) {
  using size_type = decltype(dst.size());
  const auto n = std::min(dst.size(), static_cast<size_type>(src.size()));
  std::copy_n(src.begin(), n, dst.begin());
}

template <typename Dst, typename Src>
void copy_seq(Dst &dst, const Src &src) {
  copy_seq(dst, src, 0);
}

inline std::string i8_seq_to_bytes(const std::vector<int8_t> &data) {
  if (data.empty()) {
    return {};
  }
  return std::string(reinterpret_cast<const char *>(data.data()), data.size());
}

inline std::vector<int8_t> bytes_to_i8_seq(const std::string &data) {
  if (data.empty()) {
    return {};
  }
  const auto *p = reinterpret_cast<const int8_t *>(data.data());
  return std::vector<int8_t>(p, p + data.size());
}

#ifdef ROBOT_BUS_HAS_ROS2
inline google::protobuf::Timestamp time_to_timestamp(const builtin_interfaces::msg::Time &t) {
  google::protobuf::Timestamp out;
  out.set_seconds(t.sec);
  out.set_nanos(static_cast<int32_t>(t.nanosec));
  return out;
}

inline builtin_interfaces::msg::Time timestamp_to_time(const google::protobuf::Timestamp &t) {
  builtin_interfaces::msg::Time out;
  out.sec = static_cast<int32_t>(t.seconds());
  out.nanosec = static_cast<uint32_t>(t.nanos());
  return out;
}

inline google::protobuf::Duration duration_to_proto(const builtin_interfaces::msg::Duration &d) {
  google::protobuf::Duration out;
  out.set_seconds(d.sec);
  out.set_nanos(d.nanosec);
  return out;
}

inline builtin_interfaces::msg::Duration proto_to_duration(const google::protobuf::Duration &d) {
  builtin_interfaces::msg::Duration out;
  out.sec = static_cast<int32_t>(d.seconds());
  out.nanosec = d.nanos();
  return out;
}
#endif

}  // namespace ros2_bridge_mappers
}  // namespace robot_bus
'''


def emit_cpp(struct: str, msg: Msg, existing: dict[str, tuple[Path, str]]) -> str:
    pkg, stem = py_mod_path(msg.ros_type)
    nested_includes = []
    seen = set()
    for f in msg.fields:
        if f.nested_ros_type and f.nested_ros_type in existing:
            npkg, nstem = py_mod_path(f.nested_ros_type)
            key = (npkg, nstem)
            if key not in seen:
                seen.add(key)
                nested_includes.append(
                    f'#include <robot_bus/ros2_bridge/mappers/{npkg}/{nstem}.hpp>'
                )
    nested_inc = "\n".join(nested_includes)
    to_bus_stmts = "\n".join(cpp_to_bus_stmt(msg, f, existing) for f in msg.fields)
    to_ros_stmts = "\n".join(cpp_to_ros_stmt(msg, f, existing) for f in msg.fields)
    bus_ty = cpp_bus_type(msg)
    ros_ty = cpp_ros_type(msg)
    ros_inc = cpp_ros_include(msg)
    has_ros = "defined(ROBOT_BUS_HAS_ROS2)"
    body = f'''#pragma once

#include <robot_bus/ros2_bridge_mappers.hpp>
#include <robot_bus/ros2_bridge/mappers/convert.hpp>
#include <robot_bus/{pkg}/msg/v1/{msg.proto_stem}.pb.h>
{nested_inc}

#if {has_ros}
#include {ros_inc}
#include <robot_bus/ros2_bridge_typed.hpp>
#endif

namespace robot_bus {{
namespace ros2_bridge_mappers {{
namespace {pkg} {{

#if {has_ros}
inline {bus_ty} {stem}_to_bus(const {ros_ty} &msg) {{
  {bus_ty} bus;
{to_bus_stmts}
  return bus;
}}

inline {ros_ty} {stem}_to_ros(const {bus_ty} &bus) {{
  {ros_ty} out;
{to_ros_stmts}
  return out;
}}
#endif

}}  // namespace {pkg}
}}  // namespace ros2_bridge_mappers
'''
    if msg.ros_type in CPP_GOLD_TYPES:
        return body + "}  // namespace robot_bus\n"
    body += f'''
#if {has_ros}
class {struct}
    : public TypedTopicMapper<{struct}, {ros_ty}, {bus_ty}> {{
 public:
  std::vector<uint8_t> ros_to_bus(const {ros_ty} &msg) const {{
    auto bus = ros2_bridge_mappers::{pkg}::{stem}_to_bus(msg);
    return encode_pb(bus);
  }}

  {ros_ty} bus_to_ros(BytesView payload) const {{
    {bus_ty} bus;
    bus.ParseFromArray(payload.data, static_cast<int>(payload.size));
    return ros2_bridge_mappers::{pkg}::{stem}_to_ros(bus);
  }}
}};
#else
struct {struct} : TopicMapper {{}};
#endif

}}  // namespace robot_bus
'''
    return body


def write_python_init(generated: list[tuple[str, str, str]]) -> None:
    """generated: (pkg, stem, struct) plus keep manual exports."""
    lines = [
        '"""Built-in and duck-typed ROS 2 ↔ robot-bus mappers."""',
        "",
        "from robot_bus.ros2_bridge.mappers.fibonacci import FibonacciActionMapper",
        "from robot_bus.ros2_bridge.mappers.image import SensorMsgsImageMapper",
        "from robot_bus.ros2_bridge.mappers.set_bool import SetBoolServiceMapper",
        "from robot_bus.ros2_bridge.mappers.string import StdMsgsStringMapper",
        "from robot_bus.ros2_bridge.mappers.trigger import TriggerServiceMapper",
        "",
    ]
    all_names = list(KEEP_PY_MANUAL)
    by_pkg: dict[str, list[tuple[str, str]]] = defaultdict(list)
    for pkg, stem, struct in generated:
        by_pkg[pkg].append((stem, struct))
        lines.append(
            f"from robot_bus.ros2_bridge.mappers.{pkg}.{stem} import {struct}"
        )
        all_names.append(struct)
    lines.append("")
    lines.append("__all__ = [")
    for name in all_names:
        lines.append(f'    "{name}",')
    lines.append("]")
    lines.append("")
    PY_MAPPERS.joinpath("__init__.py").write_text("\n".join(lines))
    for pkg, items in by_pkg.items():
        pkg_init = ["from __future__ import annotations", ""]
        exports = []
        for stem, struct in items:
            pkg_init.append(f"from .{stem} import {struct}")
            exports.append(struct)
        pkg_init.append("")
        pkg_init.append("__all__ = [")
        for name in exports:
            pkg_init.append(f'    "{name}",')
        pkg_init.append("]")
        pkg_init.append("")
        (PY_MAPPERS / pkg / "__init__.py").write_text("\n".join(pkg_init))


def write_cpp_umbrella(headers: list[tuple[str, str]]) -> None:
    """Write one include-all header so ros2_bridge.hpp sees generated mappers."""
    lines = [
        "#pragma once",
        "",
        "// Generated by scripts/generate_topic_mappers.py. Do not edit.",
        "// Included from <robot_bus/ros2_bridge.hpp>.",
        "",
    ]
    for pkg, stem in sorted(headers):
        lines.append(f"#include <robot_bus/ros2_bridge/mappers/{pkg}/{stem}.hpp>")
    lines.append("")
    CPP_UMBRELLA.write_text("\n".join(lines), encoding="utf-8")


def emit_python_convert() -> str:
    return '''"""Shared field conversions for generated topic mappers."""

from __future__ import annotations

import array


def check_len(field: str, actual: int, expected: int) -> None:
    """Reject a payload that cannot fill a fixed-size ROS array (`T[N]`)."""
    if actual != expected:
        raise ValueError(f"{field}: expected exactly {expected} elements, got {actual}")


def check_max_len(field: str, actual: int, max_len: int) -> None:
    """Reject a payload that exceeds a bounded ROS sequence (`T[<=N]`)."""
    if actual > max_len:
        raise ValueError(f"{field}: expected at most {max_len} elements, got {actual}")


def i8_seq_to_bytes(data) -> bytes:
    """Bulk `int8[]` → proto `bytes` (no per-cell Python ints)."""
    if isinstance(data, (bytes, bytearray, memoryview)):
        return bytes(data)
    if isinstance(data, array.array) and data.typecode in ("b", "B"):
        return data.tobytes()
    return array.array("b", data).tobytes()


def bytes_to_i8_seq(data: bytes):
    """Bulk proto `bytes` → ROS `int8[]` as `array.array('b')`."""
    return array.array("b", data)


def time_to_timestamp(t):
    from google.protobuf.timestamp_pb2 import Timestamp

    out = Timestamp()
    out.seconds = int(t.sec)
    out.nanos = int(t.nanosec)
    return out


def timestamp_to_time(ts):
    from builtin_interfaces.msg import Time

    out = Time()
    out.sec = int(ts.seconds)
    out.nanosec = int(ts.nanos)
    return out


def duration_to_proto(d):
    from google.protobuf.duration_pb2 import Duration

    out = Duration()
    out.seconds = int(d.sec)
    out.nanos = int(d.nanosec)
    return out


def proto_to_duration(d):
    from builtin_interfaces.msg import Duration

    out = Duration()
    out.sec = int(d.seconds)
    out.nanosec = int(d.nanos)
    return out
'''


def format_rust(paths: list[Path]) -> None:
    """Best-effort rustfmt so regenerated files produce no formatting churn."""
    exe = shutil.which("rustfmt") or str(Path.home() / ".cargo" / "bin" / "rustfmt")
    if not Path(exe).exists():
        print("warning: rustfmt not found; generated Rust mappers are unformatted")
        return
    for i in range(0, len(paths), 50):
        subprocess.run(
            [exe, "--edition", "2021", *map(str, paths[i : i + 50])], check=True
        )


def main() -> None:
    enum_names = collect_enum_names()
    prost_names = load_prost_names()
    all_msgs = load_all_msgs(enum_names)
    ALL_MSGS.update(all_msgs)
    mappers = existing_mappers()
    existing_by_type = {ros: (path, struct) for path, struct, ros in mappers}

    missing = []
    for path, struct, ros_type in mappers:
        if ros_type not in all_msgs:
            missing.append((path, ros_type))
    if missing:
        raise SystemExit(
            "proto missing for:\n"
            + "\n".join(f"  {p}: {t}" for p, t in missing)
        )

    written = 0
    skipped = 0
    for path, struct, ros_type in mappers:
        if path in GOLD:
            skipped += 1
            continue
        msg = all_msgs[ros_type]
        path.write_text(emit_mapper(path, struct, msg, existing_by_type, prost_names))
        written += 1

    format_rust([p for p, _, _ in mappers if p not in GOLD])

    PY_MAPPERS.mkdir(parents=True, exist_ok=True)
    (PY_MAPPERS / "_convert.py").write_text(emit_python_convert())
    CPP_MAPPERS.mkdir(parents=True, exist_ok=True)
    CPP_CONVERT.write_text(emit_cpp_convert_hpp())

    py_generated: list[tuple[str, str, str]] = []
    cpp_headers: list[tuple[str, str]] = []
    py_written = 0
    cpp_written = 0
    for path, struct, ros_type in mappers:
        msg = all_msgs[ros_type]
        pkg, stem = py_mod_path(ros_type)
        dest = PY_MAPPERS / pkg / f"{stem}.py"
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(emit_python(struct, msg, existing_by_type))
        if ros_type not in PY_GOLD_TYPES:
            py_generated.append((pkg, stem, struct))
        py_written += 1
        dest = CPP_MAPPERS / pkg / f"{stem}.hpp"
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(emit_cpp(struct, msg, existing_by_type))
        cpp_headers.append((pkg, stem))
        cpp_written += 1

    write_python_init(py_generated)
    write_cpp_umbrella(cpp_headers)
    print(
        f"wrote {written} rust mappers (skipped {skipped} gold), "
        f"{py_written} python, {cpp_written} cpp, umbrella {CPP_UMBRELLA.name}"
    )


if __name__ == "__main__":
    main()
