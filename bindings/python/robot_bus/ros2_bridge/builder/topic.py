"""Topic fluent stages for Ros2BridgeBuilder."""

from __future__ import annotations

from typing import Any

from .config import (
    Direction,
    Ros2BridgeBuilder,
    BusQos,
    RosQos,
    _require_bus_qos,
    _require_ros_qos,
)
from ..registry import resolve_mapper

class Topic:
    """After :meth:`Ros2BridgeBuilder.topic`: only ``from_ros`` / ``from_bus``."""

    def __init__(self, parent: Ros2BridgeBuilder) -> None:
        self._parent = parent

    def from_ros(self, ros_topic: str, ros_qos: RosQos) -> "FromRos":
        return FromRos(self._parent, ros_topic, _require_ros_qos(ros_qos, "from_ros"))

    def from_bus(self, bus_topic: str, bus_qos: BusQos) -> "FromBus":
        return FromBus(self._parent, bus_topic, _require_bus_qos(bus_qos, "from_bus"))


class FromRos:
    def __init__(self, parent: Ros2BridgeBuilder, ros_topic: str, ros_qos: RosQos) -> None:
        self._parent = parent
        self._ros_topic = ros_topic
        self._ros_qos = ros_qos

    def to_bus(self, bus_topic: str, bus_qos: BusQos) -> "FromRosToBus":
        qos = _require_bus_qos(bus_qos, "to_bus")
        return FromRosToBus(self._parent, self._ros_topic, self._ros_qos, bus_topic, qos)


class FromRosToBus:
    def __init__(
        self,
        parent: Ros2BridgeBuilder,
        ros_topic: str,
        ros_qos: RosQos,
        bus_topic: str,
        bus_qos: BusQos,
    ) -> None:
        self._parent = parent
        self._ros_topic = ros_topic
        self._ros_qos = ros_qos
        self._bus_topic = bus_topic
        self._bus_qos = bus_qos

    def mapper(self, mapper: Any) -> "Ros2ToBusReady":
        """Mapper object, or ROS type name such as ``"sensor_msgs/msg/Imu"``."""
        if mapper is None:
            raise ValueError("ros2 bridge route: mapper must not be None")
        return Ros2ToBusReady(
            self._parent,
            self._ros_topic,
            self._ros_qos,
            self._bus_topic,
            self._bus_qos,
            resolve_mapper(mapper, "msg"),
        )


class Ros2ToBusReady:
    def __init__(
        self,
        parent: Ros2BridgeBuilder,
        ros_topic: str,
        ros_qos: RosQos,
        bus_topic: str,
        bus_qos: BusQos,
        mapper: Any,
    ) -> None:
        self._parent = parent
        self._ros_topic = ros_topic
        self._ros_qos = ros_qos
        self._bus_topic = bus_topic
        self._bus_qos = bus_qos
        self._mapper = mapper
        self._lazy = False

    def lazy(self) -> "Ros2ToBusReady":
        self._lazy = True
        return self

    def add(self) -> Ros2BridgeBuilder:
        self._parent._routes.append(
            {
                "ros_topic": self._ros_topic,
                "bus_topic": self._bus_topic,
                "mapper": self._mapper,
                "direction": Direction.Ros2ToBus,
                "lazy": self._lazy,
                "ros_qos": self._ros_qos,
                "bus_qos": self._bus_qos,
            }
        )
        return self._parent


class FromBus:
    def __init__(self, parent: Ros2BridgeBuilder, bus_topic: str, bus_qos: BusQos) -> None:
        self._parent = parent
        self._bus_topic = bus_topic
        self._bus_qos = bus_qos

    def to_ros(self, ros_topic: str, ros_qos: RosQos) -> "FromBusToRos":
        return FromBusToRos(
            self._parent,
            ros_topic,
            _require_ros_qos(ros_qos, "to_ros"),
            self._bus_topic,
            self._bus_qos,
        )


class FromBusToRos:
    def __init__(
        self,
        parent: Ros2BridgeBuilder,
        ros_topic: str,
        ros_qos: RosQos,
        bus_topic: str,
        bus_qos: BusQos,
    ) -> None:
        self._parent = parent
        self._ros_topic = ros_topic
        self._ros_qos = ros_qos
        self._bus_topic = bus_topic
        self._bus_qos = bus_qos

    def mapper(self, mapper: Any) -> "BusToRos2Ready":
        """Mapper object, or ROS type name such as ``"geometry_msgs/msg/Twist"``."""
        if mapper is None:
            raise ValueError("ros2 bridge route: mapper must not be None")
        return BusToRos2Ready(
            self._parent,
            self._ros_topic,
            self._ros_qos,
            self._bus_topic,
            self._bus_qos,
            resolve_mapper(mapper, "msg"),
        )


class BusToRos2Ready:
    def __init__(
        self,
        parent: Ros2BridgeBuilder,
        ros_topic: str,
        ros_qos: RosQos,
        bus_topic: str,
        bus_qos: BusQos,
        mapper: Any,
    ) -> None:
        self._parent = parent
        self._ros_topic = ros_topic
        self._ros_qos = ros_qos
        self._bus_topic = bus_topic
        self._bus_qos = bus_qos
        self._mapper = mapper

    def add(self) -> Ros2BridgeBuilder:
        self._parent._routes.append(
            {
                "ros_topic": self._ros_topic,
                "bus_topic": self._bus_topic,
                "mapper": self._mapper,
                "direction": Direction.BusToRos2,
                "lazy": False,
                "ros_qos": self._ros_qos,
                "bus_qos": self._bus_qos,
            }
        )
        return self._parent

