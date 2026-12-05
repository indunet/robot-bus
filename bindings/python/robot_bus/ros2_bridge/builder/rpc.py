"""Service / action fluent stages for Ros2BridgeBuilder."""

from __future__ import annotations

from typing import Any, Optional

from .config import (
    ACTION_ACCEPT_TIMEOUT,
    ACTION_CONCURRENCY,
    SERVICE_CALL_TIMEOUT,
    SERVICE_CONCURRENCY,
    Direction,
    Ros2BridgeBuilder,
    BusQos,
    RosQos,
    _require_bus_qos,
    _require_ros_qos,
)
from ..registry import resolve_mapper

class Service:
    def __init__(self, parent: Ros2BridgeBuilder) -> None:
        self._parent = parent

    def from_ros(self, ros_service: str, ros_qos: RosQos) -> "ServiceFromRos":
        return ServiceFromRos(self._parent, ros_service, _require_ros_qos(ros_qos, "from_ros"))

    def from_bus(self, bus_service: str, bus_qos: BusQos) -> "ServiceFromBus":
        qos = _require_bus_qos(bus_qos, "from_bus")
        return ServiceFromBus(self._parent, bus_service, qos)


class ServiceFromRos:
    def __init__(self, parent: Ros2BridgeBuilder, ros_service: str, ros_qos: RosQos) -> None:
        self._parent = parent
        self._ros_service = ros_service
        self._ros_qos = ros_qos

    def to_bus(self, bus_service: str, bus_qos: BusQos) -> "ServicePair":
        qos = _require_bus_qos(bus_qos, "to_bus")
        return ServicePair(
            self._parent,
            self._ros_service,
            bus_service,
            self._ros_qos,
            qos,
            Direction.Ros2ToBus,
        )


class ServiceFromBus:
    def __init__(self, parent: Ros2BridgeBuilder, bus_service: str, bus_qos: BusQos) -> None:
        self._parent = parent
        self._bus_service = bus_service
        self._bus_qos = bus_qos

    def to_ros(self, ros_service: str, ros_qos: RosQos) -> "ServicePair":
        return ServicePair(
            self._parent,
            ros_service,
            self._bus_service,
            _require_ros_qos(ros_qos, "to_ros"),
            self._bus_qos,
            Direction.BusToRos2,
        )


class ServicePair:
    def __init__(
        self,
        parent: Ros2BridgeBuilder,
        ros_service: str,
        bus_service: str,
        ros_qos: RosQos,
        bus_qos: BusQos,
        direction: Direction,
    ) -> None:
        self._parent = parent
        self._ros_service = ros_service
        self._bus_service = bus_service
        self._ros_qos = ros_qos
        self._bus_qos = bus_qos
        self._direction = direction

    def mapper(self, mapper: Any) -> "ServiceReady":
        """Mapper object, or ROS type name such as ``"std_srvs/srv/Trigger"``."""
        return ServiceReady(
            self._parent,
            self._ros_service,
            self._bus_service,
            resolve_mapper(mapper, "srv"),
            self._direction,
            self._ros_qos,
            self._bus_qos,
        )


class ServiceReady:
    def __init__(
        self,
        parent: Ros2BridgeBuilder,
        ros_service: str,
        bus_service: str,
        mapper: Any,
        direction: Direction,
        ros_qos: RosQos,
        bus_qos: BusQos,
    ) -> None:
        self._parent = parent
        self._ros_service = ros_service
        self._bus_service = bus_service
        self._mapper = mapper
        self._direction = direction
        self._ros_qos = ros_qos
        self._bus_qos = bus_qos
        self._timeout = SERVICE_CALL_TIMEOUT
        self._concurrency = SERVICE_CONCURRENCY

    def timeout(self, timeout_secs: float) -> "ServiceReady":
        self._timeout = timeout_secs
        return self

    def concurrency(self, n: int) -> "ServiceReady":
        """Calls bridged in parallel on this route (each slot owns a bus client)."""
        self._concurrency = max(1, int(n))
        return self

    def add(self) -> Ros2BridgeBuilder:
        self._parent._services.append(
            {
                "ros_service": self._ros_service,
                "bus_service": self._bus_service,
                "mapper": self._mapper,
                "direction": self._direction,
                "timeout": self._timeout,
                "concurrency": self._concurrency,
                "ros_qos": self._ros_qos,
                "bus_qos": self._bus_qos,
            }
        )
        return self._parent


class Action:
    def __init__(self, parent: Ros2BridgeBuilder) -> None:
        self._parent = parent

    def from_ros(self, ros_action: str, ros_qos: RosQos) -> "ActionFromRos":
        return ActionFromRos(self._parent, ros_action, _require_ros_qos(ros_qos, "from_ros"))

    def from_bus(self, bus_action: str, bus_qos: BusQos) -> "ActionFromBus":
        qos = _require_bus_qos(bus_qos, "from_bus")
        return ActionFromBus(self._parent, bus_action, qos)


class ActionFromRos:
    def __init__(self, parent: Ros2BridgeBuilder, ros_action: str, ros_qos: RosQos) -> None:
        self._parent = parent
        self._ros_action = ros_action
        self._ros_qos = ros_qos

    def to_bus(self, bus_action: str, bus_qos: BusQos) -> "ActionPair":
        qos = _require_bus_qos(bus_qos, "to_bus")
        return ActionPair(
            self._parent,
            self._ros_action,
            bus_action,
            self._ros_qos,
            qos,
            Direction.Ros2ToBus,
        )


class ActionFromBus:
    def __init__(self, parent: Ros2BridgeBuilder, bus_action: str, bus_qos: BusQos) -> None:
        self._parent = parent
        self._bus_action = bus_action
        self._bus_qos = bus_qos

    def to_ros(self, ros_action: str, ros_qos: RosQos) -> "ActionPair":
        return ActionPair(
            self._parent,
            ros_action,
            self._bus_action,
            _require_ros_qos(ros_qos, "to_ros"),
            self._bus_qos,
            Direction.BusToRos2,
        )


class ActionPair:
    def __init__(
        self,
        parent: Ros2BridgeBuilder,
        ros_action: str,
        bus_action: str,
        ros_qos: RosQos,
        bus_qos: BusQos,
        direction: Direction,
    ) -> None:
        self._parent = parent
        self._ros_action = ros_action
        self._bus_action = bus_action
        self._ros_qos = ros_qos
        self._bus_qos = bus_qos
        self._direction = direction

    def mapper(self, mapper: Any) -> "ActionReady":
        """Mapper object, or ROS type name such as ``"example_interfaces/action/Fibonacci"``."""
        return ActionReady(
            self._parent,
            self._ros_action,
            self._bus_action,
            resolve_mapper(mapper, "action"),
            self._direction,
            self._ros_qos,
            self._bus_qos,
        )


class ActionReady:
    def __init__(
        self,
        parent: Ros2BridgeBuilder,
        ros_action: str,
        bus_action: str,
        mapper: Any,
        direction: Direction,
        ros_qos: RosQos,
        bus_qos: BusQos,
    ) -> None:
        self._parent = parent
        self._ros_action = ros_action
        self._bus_action = bus_action
        self._mapper = mapper
        self._direction = direction
        self._ros_qos = ros_qos
        self._bus_qos = bus_qos
        self._accept_timeout = ACTION_ACCEPT_TIMEOUT
        self._result_timeout: Optional[float] = None
        self._concurrency = ACTION_CONCURRENCY

    def accept_timeout(self, timeout_secs: float) -> "ActionReady":
        """Seconds to discover the server and accept the goal (one shared deadline)."""
        self._accept_timeout = timeout_secs
        return self

    def result_timeout(self, timeout_secs: Optional[float]) -> "ActionReady":
        """Seconds the goal may run after acceptance. ``None`` does not cancel it."""
        self._result_timeout = timeout_secs
        return self

    def concurrency(self, n: int) -> "ActionReady":
        """Goals bridged in parallel on this route (each slot owns a bus client)."""
        self._concurrency = max(1, int(n))
        return self

    def add(self) -> Ros2BridgeBuilder:
        self._parent._actions.append(
            {
                "ros_action": self._ros_action,
                "bus_action": self._bus_action,
                "mapper": self._mapper,
                "direction": self._direction,
                "accept_timeout": self._accept_timeout,
                "result_timeout": self._result_timeout,
                "concurrency": self._concurrency,
                "ros_qos": self._ros_qos,
                "bus_qos": self._bus_qos,
            }
        )
        return self._parent

