"""Fluent `Ros2Bridge` builder (rclpy + robot_bus.Node)."""

from __future__ import annotations

from enum import Enum, IntEnum
from typing import Any, Callable, Iterable, Optional

import robot_bus

from .constants import (  # noqa: F401  (generated; re-exported for the builder modules)
    ACTION_ACCEPT_TIMEOUT,
    ACTION_CONCURRENCY,
    BRIDGES,
    CONSOLE_DETECT_TIMEOUT,
    CONSOLE_LOSS_TIMEOUT,
    EVENTS,
    IDLE_GRACE_S,
    LAZY_UNSUBSCRIBE_DELAY,
    SERVICE_CALL_TIMEOUT,
    SERVICE_CONCURRENCY,
    SNAPSHOT_INTERVAL_S,
    TOPIC_DEMAND,
    TOPIC_DEMAND_SNAPSHOT,
    TOPICS_SNAPSHOT,
)


class RosContextPolicy(Enum):
    """Who owns the process-wide ``rclpy`` context."""

    #: Use the current context; initialise one if there is none, never shut it down (default).
    SHARED = "shared"
    #: Initialise the context if needed and shut it down when the bridge closes (only when
    #: this bridge initialised it).
    OWNED = "owned"


class Direction(IntEnum):
    Ros2ToBus = 0
    BusToRos2 = 1


class RosQosKeepLast:
    def __init__(self, depth: int) -> None:
        self._depth = _non_negative_depth(depth)

    def reliable(self) -> "RosQos":
        return RosQos(self._depth, False)

    def best_effort(self) -> "RosQos":
        return RosQos(self._depth, True)


def _non_negative_depth(depth: int) -> int:
    depth = int(depth)
    if depth < 0:
        raise ValueError(f"QoS depth must be >= 0, got {depth}")
    return depth


class RosQos:
    """QoS of a **ROS** endpoint: KeepLast depth, reliability and durability.

    Bus endpoints use :class:`BusQos` instead: the bus has no DDS reliability or
    durability, so those knobs do not exist there.

    Usual routes use named presets (``sensor_data``, ``default``, ``latched``).
    Custom depth still uses ``keep_last(n).reliable()`` / ``.best_effort()``.
    """

    def __init__(
        self, depth: int, best_effort: bool, transient_local: bool = False
    ) -> None:
        self._depth = _non_negative_depth(depth)
        self._best_effort = bool(best_effort)
        self._transient_local = bool(transient_local)

    @staticmethod
    def keep_last(depth: int) -> RosQosKeepLast:
        return RosQosKeepLast(depth)

    @staticmethod
    def sensor_data() -> "RosQos":
        """ROS ``SensorDataQoS``: KeepLast 5, best effort, volatile."""
        return RosQos.keep_last(5).best_effort()

    @staticmethod
    def default() -> "RosQos":
        """ROS ``qos_profile_default`` / ``ServicesQoS``: KeepLast 10, reliable, volatile.

        Not ROS ``SystemDefaultsQoS`` (RMW/DDS vendor defaults).
        """
        return RosQos.keep_last(10).reliable()

    @staticmethod
    def latched() -> "RosQos":
        """Latched ROS topics such as ``/tf_static``: KeepLast 1, reliable, transient local."""
        return RosQos.keep_last(1).reliable().transient_local()

    @property
    def depth(self) -> int:
        return self._depth

    @property
    def is_best_effort(self) -> bool:
        return self._best_effort

    @property
    def is_reliable(self) -> bool:
        return not self._best_effort

    @property
    def is_transient_local(self) -> bool:
        return self._transient_local

    @property
    def is_volatile(self) -> bool:
        return not self._transient_local

    def transient_local(self) -> "RosQos":
        """ROS ``TRANSIENT_LOCAL`` (latch), e.g. ``/tf_static``."""
        return RosQos(self._depth, self._best_effort, True)

    def volatile(self) -> "RosQos":
        """ROS ``VOLATILE`` (default). New subscribers only see later samples."""
        return RosQos(self._depth, self._best_effort, False)

    def console_label(self) -> str:
        rel = "best_effort" if self._best_effort else "reliable"
        s = f"keep_last({self._depth}).{rel}"
        if self._transient_local:
            s += ".transient_local"
        return s

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, RosQos):
            return NotImplemented
        return (
            self._depth == other._depth
            and self._best_effort == other._best_effort
            and self._transient_local == other._transient_local
        )


class BusQos:
    """QoS of a **bus** endpoint: only the KeepLast depth (the ZMQ high-water mark).

    There is no reliability or durability to choose, so a bus endpoint cannot be
    configured with something the transport does not provide.
    """

    STREAM_DEPTH = 8

    def __init__(self, depth: int) -> None:
        self._depth = max(1, int(depth))

    @staticmethod
    def stream() -> "BusQos":
        """Typical streaming endpoint: KeepLast 8 (STREAM high-water mark)."""
        return BusQos(BusQos.STREAM_DEPTH)

    @staticmethod
    def depth(n: int) -> "BusQos":  # type: ignore[override]
        """KeepLast ``n`` (clamped to at least 1)."""
        return BusQos(n)

    @property
    def hwm(self) -> int:
        return self._depth

    def console_label(self) -> str:
        return f"keep_last({self._depth}).best_effort"

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, BusQos):
            return NotImplemented
        return self._depth == other._depth

    def __hash__(self) -> int:
        return hash(self._depth)

    def __repr__(self) -> str:
        return f"BusQos.depth({self._depth})"


def should_enable_ros_subscription(
    lazy: bool, console_live: Optional[bool], subscribers: int
) -> bool:
    if not lazy:
        return True
    if console_live is None:
        return False
    if console_live is False:
        return True
    return subscribers > 0


class DemandTracker:
    """Subscriber counts from ``TopicDemand`` and the 1 Hz snapshot.

    A message older than ``applied_revision`` does not change counts. Every
    decoded message still refreshes ``last_demand_at``.
    """

    def __init__(self) -> None:
        self.counts: dict[str, int] = {}
        self.instance = ""
        self.previous_instance = ""
        self.filters: set[str] = set()
        self.applied_revision = 0
        self.console_live: Optional[bool] = None
        self.last_demand_at: Optional[float] = None
        self.started_at: Optional[float] = None

    def subscribers(self, topic: str) -> int:
        if topic in self.counts:
            return self.counts[topic]
        return int(
            topic in self.filters
            or any(topic[: i + 1] in self.filters for i, ch in enumerate(topic) if ch == "/")
        )

    def note_started(self, now: float) -> None:
        if self.started_at is None:
            self.started_at = now

    def apply_count(
        self, topic: str, subscribers: int, revision: int, now: float, instance: str = ""
    ) -> None:
        if self.instance and instance != self.instance:
            return  # Only a full snapshot may switch brokers.
        self.instance = instance
        self._mark_live(now)
        if revision < self.applied_revision:
            return
        self.applied_revision = revision
        if subscribers <= 0:
            self.counts.pop(topic, None)
        else:
            self.counts[topic] = int(subscribers)

    def apply_snapshot(
        self,
        counts: dict[str, int],
        revision: int,
        now: float,
        instance: str = "",
        filters: Iterable[str] = (),
    ) -> None:
        if instance != self.instance:
            if not instance or instance == self.previous_instance:
                return
            self.previous_instance, self.instance = self.instance, instance
            self.applied_revision = 0
        self._mark_live(now)
        if revision < self.applied_revision:
            return
        self.applied_revision = revision
        self.filters = set(filters)
        self.counts = {name: int(n) for name, n in counts.items() if int(n) > 0}

    def tick(
        self,
        now: float,
        detect_timeout: float = CONSOLE_DETECT_TIMEOUT,
        loss_timeout: float = CONSOLE_LOSS_TIMEOUT,
    ) -> None:
        if self.console_live is None:
            if self.started_at is not None and now - self.started_at >= detect_timeout:
                self.console_live = False
        elif self.console_live is True:
            if self.last_demand_at is not None and now - self.last_demand_at >= loss_timeout:
                self.console_live = False
                self.applied_revision = 0
                self.counts.clear()
                self.filters.clear()
                self.instance = self.previous_instance = ""

    def _mark_live(self, now: float) -> None:
        self.last_demand_at = now
        self.console_live = True


def hold_lazy_subscription(
    want: bool,
    has_sub: bool,
    zero_since: Optional[float],
    now: float,
    delay: float,
) -> tuple[bool, Optional[float]]:
    """Return ``(subscription should exist, zero_since to store)``.

    Turning on is immediate. A zero count keeps an existing subscription until
    ``delay`` has passed, and a returning subscriber cancels that teardown.
    """
    if want or not has_sub:
        return want, None
    since = now if zero_since is None else zero_since
    if now - since >= delay:
        return False, None
    return True, since


def _ros_qos_profile(qos: RosQos, services: bool = False) -> Any:
    """rclpy ``QoSProfile`` for a ROS endpoint; ``services`` starts from the services default."""
    from rclpy.qos import (
        DurabilityPolicy,
        HistoryPolicy,
        QoSProfile,
        ReliabilityPolicy,
        qos_profile_services_default,
    )

    extra: dict[str, Any] = {}
    if services:
        base = qos_profile_services_default
        extra = dict(
            lifespan=base.lifespan,
            deadline=base.deadline,
            liveliness=base.liveliness,
            liveliness_lease_duration=base.liveliness_lease_duration,
            avoid_ros_namespace_conventions=base.avoid_ros_namespace_conventions,
        )
    return QoSProfile(
        history=HistoryPolicy.KEEP_LAST,
        depth=qos.depth,
        reliability=(
            ReliabilityPolicy.BEST_EFFORT if qos.is_best_effort else ReliabilityPolicy.RELIABLE
        ),
        durability=(
            DurabilityPolicy.TRANSIENT_LOCAL
            if qos.is_transient_local
            else DurabilityPolicy.VOLATILE
        ),
        **extra,
    )


def _ros_qos(qos: RosQos) -> Any:
    return _ros_qos_profile(qos)


def _ros_service_qos(qos: RosQos) -> Any:
    return _ros_qos_profile(qos, services=True)


def _require_ros_qos(qos: Any, who: str) -> RosQos:
    if not isinstance(qos, RosQos):
        raise TypeError(
            f"{who} requires RosQos (preset or keep_last(n).reliable() / .best_effort())"
        )
    return qos


def _require_bus_qos(qos: Any, who: str) -> BusQos:
    if not isinstance(qos, BusQos):
        raise TypeError(f"{who} requires BusQos (BusQos.stream() or BusQos.depth(n))")
    return qos


def _topic_supports_lazy(mapper: Any) -> bool:
    return callable(getattr(mapper, "ros_msg_type", None)) and callable(
        getattr(mapper, "ros_to_bus", None)
    )


def ros_interface_name(t: Any) -> Optional[str]:
    """``geometry_msgs/msg/Twist`` for an rclpy interface class, else None."""
    name = getattr(t, "__name__", None)
    parts = str(getattr(t, "__module__", "")).split(".")
    if name and len(parts) >= 2 and parts[1] in ("msg", "srv", "action"):
        return f"{parts[0]}/{parts[1]}/{name}"
    return None


def mapper_type_name(mapper: Any) -> str:
    fn = getattr(mapper, "type_name", None)
    if callable(fn):
        try:
            return str(fn())
        except TypeError:
            pass
    for attr in ("ros_msg_type", "ros_srv_type", "ros_action_type"):
        ros = getattr(mapper, attr, None)
        if not callable(ros):
            continue
        try:
            t = ros()
        except Exception:  # noqa: BLE001
            continue
        return ros_interface_name(t) or str(getattr(t, "__name__", type(mapper).__name__))
    return type(mapper).__name__


def direction_label(direction: Direction) -> str:
    return "ros→bus" if direction == Direction.Ros2ToBus else "bus→ros"


class TopicWireContext:
    def __init__(
        self,
        ros_node: Any,
        bus_node: Any,
        ros_topic: str,
        bus_topic: str,
        direction: Direction,
        keep_alive: list,
        qos: Any = 10,
        bus_qos_depth: Optional[int] = None,
        health: Any = None,
    ) -> None:
        self.ros_node = ros_node
        self.bus_node = bus_node
        self.ros_topic = ros_topic
        self.bus_topic = bus_topic
        self.direction = direction
        self.keep_alive = keep_alive
        self.qos = qos
        self.bus_qos_depth = bus_qos_depth
        self.health = health

    def retain(self, obj: Any) -> None:
        self.keep_alive.append(obj)


class ServiceWireContext:
    def __init__(
        self,
        ros_node: Any,
        bus_node: Any,
        ros_service: str,
        bus_service: str,
        direction: Direction,
        timeout_secs: float,
        callback_group: Any,
        keep_alive: list,
        ros_qos: Any = None,
        bus_qos_depth: Optional[int] = None,
        health: Any = None,
    ) -> None:
        self.ros_node = ros_node
        self.bus_node = bus_node
        self.ros_service = ros_service
        self.bus_service = bus_service
        self.direction = direction
        self.timeout_secs = timeout_secs
        self.callback_group = callback_group
        self.keep_alive = keep_alive
        self.ros_qos = ros_qos
        self.bus_qos_depth = bus_qos_depth
        self.health = health

    def retain(self, obj: Any) -> None:
        self.keep_alive.append(obj)


class ActionWireContext:
    def __init__(
        self,
        ros_node: Any,
        bus_node: Any,
        ros_action: str,
        bus_action: str,
        direction: Direction,
        accept_timeout_secs: float,
        result_timeout_secs: Optional[float],
        callback_group: Any,
        keep_alive: list,
        ros_qos: Any = None,
        bus_qos_depth: Optional[int] = None,
        health: Any = None,
    ) -> None:
        self.ros_node = ros_node
        self.bus_node = bus_node
        self.ros_action = ros_action
        self.bus_action = bus_action
        self.direction = direction
        self.accept_timeout_secs = accept_timeout_secs
        # ``None`` waits until the goal finishes or the caller cancels it.
        self.result_timeout_secs = result_timeout_secs
        self.callback_group = callback_group
        self.keep_alive = keep_alive
        self.ros_qos = ros_qos
        self.bus_qos_depth = bus_qos_depth
        self.health = health

    def retain(self, obj: Any) -> None:
        self.keep_alive.append(obj)


class Ros2BridgeBuilder:
    def __init__(self, name: str) -> None:
        self._name = name
        self._bus_factory: Callable[[str], Any] = lambda n: robot_bus.Node.tcp(n, "localhost")
        self._routes: list[dict[str, Any]] = []
        self._services: list[dict[str, Any]] = []
        self._actions: list[dict[str, Any]] = []
        self._ros_context = RosContextPolicy.SHARED

    def ros_context(self, policy: RosContextPolicy) -> "Ros2BridgeBuilder":
        """Choose who owns the ``rclpy`` context (``RosContextPolicy.SHARED`` by default)."""
        if not isinstance(policy, RosContextPolicy):
            raise TypeError("ros_context requires a RosContextPolicy")
        self._ros_context = policy
        return self

    def bus_tcp(self, host: str = "localhost") -> "Ros2BridgeBuilder":
        self._bus_factory = lambda n, h=host: robot_bus.Node.tcp(n, h)
        return self

    def bus_ipc(self) -> "Ros2BridgeBuilder":
        self._bus_factory = lambda n: robot_bus.Node.ipc(n)
        return self

    def bus_ipc_at(self, dir: str) -> "Ros2BridgeBuilder":
        self._bus_factory = lambda n, d=dir: robot_bus.Node.ipc(n, d)
        return self

    def bus_discover(
        self, api_url: str = "", timeout: float = 0.0, broker_id: str = ""
    ) -> "Ros2BridgeBuilder":
        kwargs: dict[str, Any] = {}
        if api_url:
            kwargs["api_url"] = api_url
        if broker_id:
            kwargs["broker_id"] = broker_id
        if timeout > 0:
            kwargs["timeout"] = timeout

        def factory(name: str, kw: dict[str, Any] = kwargs) -> Any:
            return robot_bus.Node.discover(name, "tcp", **kw)

        self._bus_factory = factory
        return self

    def ros_to_bus(self, topic: str, mapper: Any) -> "Ros2BridgeBuilder":
        """Add a same-name ROS sensor subscription → bus stream."""
        return (self.from_ros(topic, RosQos.sensor_data())
                .to_bus(topic, BusQos.stream()).mapper(mapper).add())

    def bus_to_ros(self, topic: str, mapper: Any) -> "Ros2BridgeBuilder":
        """Add a same-name bus stream → reliable ROS publisher."""
        return (self.from_bus(topic, BusQos.stream())
                .to_ros(topic, RosQos.default()).mapper(mapper).add())

    def topic(self) -> "Topic":
        """Start a topic route; symmetric with :meth:`service` and :meth:`action`."""
        from .topic import Topic
        return Topic(self)

    def from_ros(self, ros_topic: str, ros_qos: RosQos) -> "FromRos":
        return self.topic().from_ros(ros_topic, ros_qos)

    def from_bus(self, bus_topic: str, bus_qos: BusQos) -> "FromBus":
        return self.topic().from_bus(bus_topic, bus_qos)

    def service(self) -> "Service":
        from .rpc import Service
        return Service(self)

    def action(self) -> "Action":
        from .rpc import Action
        return Action(self)

    def problems(self) -> list[str]:
        """Everything wrong with the configured routes (empty list when valid)."""
        problems: list[str] = []
        if not self._routes and not self._services and not self._actions:
            problems.append("Ros2Bridge requires at least one topic route, service, or action")

        # Each bus/ROS topic is bridged in one direction only (otherwise the bridge
        # would re-publish its own output), and a bus topic has one ROS source.
        seen: set[tuple] = set()
        bus_dirs: dict[str, Direction] = {}
        ros_dirs: dict[str, Direction] = {}
        bus_sources: dict[str, str] = {}
        for r in self._routes:
            key = (r["ros_topic"], r["bus_topic"], r["direction"])
            if key in seen:
                problems.append(
                    f"topic route {direction_label(r['direction'])} "
                    f"{r['ros_topic']} ↔ {r['bus_topic']} is added twice"
                )
            seen.add(key)
            prev = bus_dirs.setdefault(r["bus_topic"], r["direction"])
            if prev != r["direction"]:
                problems.append(
                    f"bus topic '{r['bus_topic']}' is bridged in both directions (feedback loop)"
                )
            prev = ros_dirs.setdefault(r["ros_topic"], r["direction"])
            if prev != r["direction"]:
                problems.append(
                    f"ROS topic '{r['ros_topic']}' is bridged in both directions (feedback loop)"
                )
            if r["direction"] == Direction.Ros2ToBus:
                other = bus_sources.setdefault(r["bus_topic"], r["ros_topic"])
                if other != r["ros_topic"]:
                    problems.append(
                        f"bus topic '{r['bus_topic']}' is fed by two ROS topics "
                        f"('{other}' and '{r['ros_topic']}')"
                    )
            if r["lazy"] and not _topic_supports_lazy(r["mapper"]):
                problems.append(
                    f"topic route {r['bus_topic']}: .lazy() is not supported for this custom "
                    "TopicMapper (attach-only); implement ros_msg_type/ros_to_bus"
                )

        # Whichever side the bridge *serves* must be unique: two servers cannot share a name.
        served: set[tuple] = set()
        for kind, rows, ros_key, bus_key in (
            ("service", self._services, "ros_service", "bus_service"),
            ("action", self._actions, "ros_action", "bus_action"),
        ):
            for r in rows:
                side, name = (
                    ("ROS", r[ros_key]) if r["direction"] == Direction.Ros2ToBus else ("bus", r[bus_key])
                )
                if (kind, side, name) in served:
                    problems.append(f"{side} {kind} '{name}' is served by two routes")
                served.add((kind, side, name))
        return problems

    def build(self) -> "Ros2Bridge":
        problems = self.problems()
        if problems:
            raise ValueError(
                "invalid ros2 bridge configuration:\n  - " + "\n  - ".join(problems)
            )
        from .bridge import Ros2Bridge
        return Ros2Bridge._from_builder(self)
