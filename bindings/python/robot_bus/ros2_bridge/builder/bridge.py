"""Ros2Bridge runtime (rclpy wiring)."""

from __future__ import annotations

import logging
import signal
import threading
import time
import uuid
from typing import Any, Callable, Optional

import robot_bus

from ..registry import topic_bus_type_name
from .config import (
    LAZY_UNSUBSCRIBE_DELAY,
    SERVICE_CALL_TIMEOUT,
    ActionWireContext,
    DemandTracker,
    Direction,
    Ros2BridgeBuilder,
    RosContextPolicy,
    ServiceWireContext,
    TopicWireContext,
    hold_lazy_subscription,
    should_enable_ros_subscription,
    _ros_qos,
    _ros_service_qos,
    _topic_supports_lazy,
    TOPIC_DEMAND,
    TOPIC_DEMAND_SNAPSHOT,
    BRIDGES,
    EVENTS,
    SNAPSHOT_INTERVAL_S,
    mapper_type_name,
    direction_label,
)
from .client_pool import ClientPool
from .constants import RPC_ERROR_PREFIX
from .drop_stats import (
    RouteHealth,
    forward_bus_to_ros,
    forward_ros_to_bus,
    idle_duration_label,
    sum_drops,
    unix_ms,
)


def _wait_ros_future(
    future: Any, timeout: Optional[float], on_wait: Optional[Callable[[], None]] = None
) -> Any:
    """Wait while the background ROS executor progresses an rclpy Future.

    ``timeout is None`` waits until the future finishes. ``on_wait`` still runs
    on a short slice so a cancel flag is noticed.
    """
    deadline = None if timeout is None else time.monotonic() + timeout
    completed = threading.Event()
    # rclpy result() does not wait and has no timeout argument.
    future.add_done_callback(lambda _future: completed.set())
    while not future.done():
        if future.cancelled():
            raise RuntimeError("ROS future cancelled")
        if deadline is None:
            wait = 0.05 if on_wait is not None else None
        else:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("timed out waiting for ROS future")
            wait = min(0.05, remaining) if on_wait is not None else remaining
        if on_wait is not None:
            on_wait()
        completed.wait(wait)
    return future.result()


def _cancel_late_goal(future: Any) -> None:
    try:
        handle = future.result()
        if handle is not None and handle.accepted:
            handle.cancel_goal_async()
    except Exception as err:
        logging.getLogger("robot_bus.ros2_bridge").warning("late ROS goal cleanup: %s", err)


# action_msgs/GoalStatus terminal codes.
GOAL_STATUS_SUCCEEDED = 4
GOAL_STATUS_CANCELED = 5
GOAL_STATUS_ABORTED = 6


def _decode(cls: Any, payload: bytes) -> Any:
    """Parse a bus-side protobuf message; the library owns bytes, mappers see messages."""
    msg = cls()
    msg.ParseFromString(payload)
    return msg


class _Deadline:
    """One monotonic budget, including discovery, locking and response waits."""
    def __init__(self, timeout: float):
        self.end = time.monotonic() + timeout

    def remaining(self) -> float:
        remaining = self.end - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("ROS bridge RPC deadline exceeded")
        return remaining


class _RpcFailure(Exception):
    def __init__(self, status: str, message: str):
        super().__init__(message)
        self.status = status


def _failure_status(err: Exception) -> str:
    if isinstance(err, _RpcFailure):
        return err.status
    message = str(err).lower()
    if isinstance(err, TimeoutError) or "timed out" in message or "timeout" in message:
        return "timeout"
    if "cancelled" in message or "canceled" in message:
        return "cancelled"
    if "action rejected" in message:
        return "rejected"
    if "action aborted" in message:
        return "aborted"
    return "failed"


def _rpc_error_body(status: str, message: str) -> bytes:
    prefix = RPC_ERROR_PREFIX.get(status, RPC_ERROR_PREFIX["failed"])
    return prefix.encode() + b"\0" + message.encode("utf-8", errors="replace")


class Ros2Bridge:
    def __init__(self) -> None:
        self._owns_context = False
        self._bus: Any = None
        self._rpc_bus: Any = None
        self._bus_executor: Any = None
        self._executor_error: Optional[Exception] = None
        self._ros_node: Any = None
        self._executor: Any = None
        self._spin_thread: Optional[threading.Thread] = None
        self._halt = threading.Event()
        self._keep_alive: list[Any] = []
        self._lazy_routes: dict[str, dict[str, Any]] = {}
        self._eager_bus_topics: set[str] = set()
        self._demand = DemandTracker()
        self._first_spin_at: Optional[float] = None
        self._callback_group: Any = None
        self._console_routes: list[dict[str, Any]] = []
        self._bridge_id = ""
        self._bridge_name = ""
        self._bridges_pub: Any = None
        self._events_pub: Any = None
        self._last_snapshot_at: Optional[float] = None
        self._event_seq = 0

    @staticmethod
    def new(name: str) -> Ros2BridgeBuilder:
        return Ros2BridgeBuilder(name)

    @classmethod
    def _from_builder(cls, builder: Ros2BridgeBuilder) -> "Ros2Bridge":
        try:
            import rclpy
            from rclpy.callback_groups import ReentrantCallbackGroup
            from rclpy.executors import MultiThreadedExecutor
        except ImportError as err:
            raise RuntimeError(
                "ROS 2 not available: source Humble/Jazzy and install rclpy"
            ) from err

        owns_context = False
        if not rclpy.ok():
            rclpy.init()
            owns_context = builder._ros_context is RosContextPolicy.OWNED

        self = cls()
        self._owns_context = owns_context
        self._bus = builder._bus_factory(f"{builder._name}_bus")
        self._rpc_bus = builder._bus_factory(f"{builder._name}_rpc")
        # Bus→ROS handlers run here, up to `concurrency` at a time per route.
        rpc_threads = max(
            4,
            sum(
                int(r.get("concurrency", 1))
                for r in (*builder._services, *builder._actions)
                if r["direction"] == Direction.BusToRos2
            ),
        )
        self._bus_executor = robot_bus.MultiThreadedExecutor(num_threads=rpc_threads)
        self._bus_executor.add_node(self._rpc_bus)
        self._ros_node = rclpy.create_node(builder._name)
        self._callback_group = ReentrantCallbackGroup()
        self._executor = MultiThreadedExecutor()
        self._executor.add_node(self._ros_node)
        self._bridge_id = str(uuid.uuid4())  # hyphenated v4, same as Rust / C++
        self._bridge_name = builder._name

        for route in builder._routes:
            self._wire_topic(route)
        for svc in builder._services:
            self._wire_service(svc)
        for act in builder._actions:
            self._wire_action(act)

        self._log_route_table()
        self._bridges_pub = self._bus.create_publisher(BRIDGES)
        self._events_pub = self._bus.create_publisher(EVENTS)
        self._keep_alive.extend((self._bridges_pub, self._events_pub))

        if self._lazy_routes:
            self._subscribe_demand()

        self._spin_thread = threading.Thread(
            target=self._ros_spin, name="ros2_bridge_spin", daemon=True
        )
        self._spin_thread.start()
        return self

    def _ros_spin(self) -> None:
        try:
            self._executor.spin()
        except Exception as err:
            # Ctrl+C / rclpy.shutdown() invalidates the context under the executor: expected.
            if not (self._halt.is_set() or self._ros_context_shut_down()):
                self._executor_error = err
                logging.getLogger("robot_bus.ros2_bridge").exception("ROS executor failed")
        else:
            if not (self._halt.is_set() or self._ros_context_shut_down()):
                self._executor_error = RuntimeError("ROS executor stopped unexpectedly")

    def _check_executor(self) -> None:
        if self._executor_error is not None:
            raise RuntimeError(f"ROS executor failed: {self._executor_error}") from self._executor_error

    def spin(self) -> None:
        while not self._halt.is_set():
            self.spin_once(None)

    def run(self) -> None:
        """Spin until Ctrl+C, SIGTERM or ROS shutdown, then ``shutdown()``."""
        stop = threading.Event()
        prev_sigterm = None
        if threading.current_thread() is threading.main_thread():
            prev_sigterm = signal.signal(signal.SIGTERM, lambda *_: stop.set())
        try:
            while not stop.is_set() and not self._halt.is_set():
                if self._ros_context_shut_down():
                    break
                self.spin_once(None)
        except KeyboardInterrupt:
            pass
        except RuntimeError:
            # rclpy's SIGINT handler shuts the context down, which stops the executor.
            if not (self._halt.is_set() or self._ros_context_shut_down()):
                raise
        finally:
            if prev_sigterm is not None:
                signal.signal(signal.SIGTERM, prev_sigterm)
            self.shutdown()

    def _ros_context_shut_down(self) -> bool:
        context = getattr(self._ros_node, "context", None)
        if context is None:
            return False
        try:
            return not context.ok()
        except Exception:  # noqa: BLE001
            return False

    def spin_once(self, timeout: Optional[float] = 0.01) -> None:
        if self._halt.is_set():
            raise RuntimeError("Ros2Bridge is shut down")
        self._check_executor()
        if self._first_spin_at is None:
            self._first_spin_at = time.monotonic()
        # Bound idle polling so executor failures and RPC replies remain observable.
        poll = min(timeout, 0.01) if timeout is not None and timeout >= 0 else 0.01
        # A bus node with nothing registered (e.g. only ROS→bus publishers) raises
        # immediately instead of waiting; that is normal for a bridge.
        idle = 0
        for bus, wait in ((self._rpc_bus, 0.0), (self._bus, poll)):
            if bus is None:
                continue
            try:
                bus.spin_once(wait)
            except Exception as err:  # noqa: BLE001
                if "nothing registered" not in str(err):
                    raise
                idle += 1
        if idle == (self._rpc_bus is not None) + 1:
            time.sleep(poll)  # nothing blocked above; avoid a busy loop in run()/spin()
        self._check_executor()
        self._apply_lazy()
        self._publish_observe()

    def has_ros_subscription(self, bus_topic: str) -> bool:
        if bus_topic in self._lazy_routes:
            return self._lazy_routes[bus_topic]["sub"] is not None
        return bus_topic in self._eager_bus_topics

    def drop_stats(self) -> dict[str, int]:
        return sum_drops(r["health"] for r in self._console_routes if r["kind"] == "topic")

    def _log_route_table(self) -> None:
        log = logging.getLogger("robot_bus.ros2_bridge")
        lines = [f"ros2_bridge '{self._bridge_name}' routes:"]
        for row in self._console_routes:
            ty = row["type_name"] or "-"
            lazy = "  lazy" if row["lazy"] else ""
            source, target = (row["ros_name"], row["bus_name"]) if row["direction"] == "ros→bus" else (row["bus_name"], row["ros_name"])
            lines.append(
                f"  {row['kind']:<7} {row['direction']:<8} {source} → "
                f"{target}  {ty}  ros={row['ros_qos']}  bus={row['bus_qos']}{lazy}"
            )
        log.info("\n".join(lines))

    def _route_enabled(self, row: dict[str, Any]) -> bool:
        if not row["lazy"]:
            return True
        return self.has_ros_subscription(row["bus_name"])

    def _publish_observe(self) -> None:
        now = time.monotonic()
        if self._last_snapshot_at is not None and now - self._last_snapshot_at < SNAPSHOT_INTERVAL_S:
            return
        self._last_snapshot_at = now
        if self._bridges_pub is None:
            return
        try:
            from robot_bus.robot_bus_interfaces.msg.v1 import (
                BridgeSnapshot,
                ConsoleEvent,
            )
        except ImportError:
            return
        snap = BridgeSnapshot()
        snap.bridge_id = self._bridge_id
        snap.bridge_name = self._bridge_name
        for row in self._console_routes:
            enabled = self._route_enabled(row)
            health: RouteHealth = row["health"]
            health.set_enabled(enabled)
            idle = bool(row["watch_idle"] and health.is_idle(enabled))
            proto = snap.routes.add()
            proto.kind = row["kind"]
            proto.direction = row["direction"]
            proto.ros_name = row["ros_name"]
            proto.bus_name = row["bus_name"]
            proto.type_name = row["type_name"]
            proto.ros_qos = row["ros_qos"]
            proto.bus_qos = row["bus_qos"]
            proto.lazy = row["lazy"]
            proto.enabled = enabled
            proto.rx = health.rx
            proto.tx = health.tx
            proto.convert_fail = health.convert_fail
            proto.decode_fail = health.decode_fail
            proto.publish_fail = health.publish_fail
            proto.last_rx_ms = health.last_rx_ms
            proto.idle = idle
            for key, value in health.rpc_snapshot().items():
                setattr(proto, key, value)
        try:
            self._bridges_pub.publish(snap.SerializeToString())
        except Exception:  # noqa: BLE001
            pass
        log = logging.getLogger("robot_bus.ros2_bridge")
        for row in self._console_routes:
            if not row["watch_idle"]:
                continue
            health = row["health"]
            enabled = self._route_enabled(row)
            health.set_enabled(enabled)
            if not health.take_idle_event(enabled):
                continue
            msg = (
                f"no traffic on {row['direction']} {row['ros_name']} for "
                f"{idle_duration_label(int(health.idle_after_ms))}; "
                "check source traffic, connection, direction and ROS QoS"
            )
            log.warning("ros2_bridge/%s: %s", self._bridge_name, msg)
            if self._events_pub is None:
                continue
            self._event_seq += 1
            ev = ConsoleEvent()
            ev.id = f"bridge-idle-{self._event_seq}"
            ev.ts = unix_ms()
            ev.level = "WARN"
            ev.source = f"ros2_bridge/{self._bridge_name}"
            ev.message = msg
            try:
                self._events_pub.publish(ev.SerializeToString())
            except Exception:  # noqa: BLE001
                pass

    def __enter__(self) -> "Ros2Bridge":
        return self

    def __exit__(self, *_exc: Any) -> None:
        self.shutdown()

    def shutdown(self) -> None:
        """Stop ROS spinning and release ROS / bus resources. Idempotent."""
        self._halt.set()
        if self._bus_executor is not None:
            self._bus_executor.shutdown()
            self._rpc_bus = None
            self._bus_executor = None
        if self._executor is not None:
            try:
                self._executor.shutdown()
            except Exception:  # noqa: BLE001
                pass
        if self._spin_thread is not None:
            self._spin_thread.join(timeout=2.0)
            self._spin_thread = None
        if self._executor is not None and self._ros_node is not None:
            try:
                self._executor.remove_node(self._ros_node)
            except Exception:  # noqa: BLE001
                pass
        if self._ros_node is not None:
            try:
                self._ros_node.destroy_node()
            except Exception:  # noqa: BLE001
                pass
            self._ros_node = None
        self._executor = None
        if self._bus is not None:
            try:
                self._bus.shutdown()
            except Exception:  # noqa: BLE001
                pass
            self._bus = None
        if self._owns_context:
            self._owns_context = False
            try:
                import rclpy

                if rclpy.ok():
                    rclpy.shutdown()
            except Exception:  # noqa: BLE001
                pass

    close = shutdown

    def _subscribe_demand(self) -> None:
        def on_demand(payload: bytes) -> None:
            try:
                from robot_bus.robot_bus_interfaces.msg.v1 import TopicDemand
            except ImportError:
                return
            msg = TopicDemand()
            msg.ParseFromString(payload)
            self._demand.apply_count(
                msg.topic, int(msg.subscribers), int(msg.revision), time.monotonic(), msg.broker_instance
            )

        def on_snapshot(payload: bytes) -> None:
            try:
                from robot_bus.robot_bus_interfaces.msg.v1 import TopicDemandSnapshot
            except ImportError:
                return
            msg = TopicDemandSnapshot()
            msg.ParseFromString(payload)
            counts = {row.topic: int(row.subscribers) for row in msg.topics}
            self._demand.apply_snapshot(
                counts, int(msg.revision), time.monotonic(), msg.broker_instance, msg.transport_filters
            )

        self._keep_alive.append(self._bus.create_subscription(TOPIC_DEMAND, on_demand))
        self._keep_alive.append(self._bus.create_subscription(TOPIC_DEMAND_SNAPSHOT, on_snapshot))

    def _apply_lazy(self) -> None:
        if not self._lazy_routes:
            return
        now = time.monotonic()
        if self._first_spin_at is not None:
            self._demand.note_started(self._first_spin_at)
        self._demand.tick(now)
        for bus_topic, route in self._lazy_routes.items():
            n = self._demand.subscribers(bus_topic)
            want = should_enable_ros_subscription(True, self._demand.console_live, n)
            keep, zero_since = hold_lazy_subscription(
                want,
                route["sub"] is not None,
                route.get("zero_since"),
                now,
                LAZY_UNSUBSCRIBE_DELAY,
            )
            route["zero_since"] = zero_since
            sub = route["sub"]
            if keep and sub is None:
                route["sub"] = route["create"]()
            elif not keep and sub is not None:
                try:
                    self._ros_node.destroy_subscription(sub)
                except Exception:  # noqa: BLE001
                    pass
                route["sub"] = None

    def _wire_topic(self, route: dict[str, Any]) -> None:
        mapper = route["mapper"]
        ros_topic = route["ros_topic"]
        bus_topic = route["bus_topic"]
        direction = route["direction"]
        lazy = route["lazy"]
        health = RouteHealth()
        health.watch_stale = not route["ros_qos"].is_transient_local
        watch_idle = bool(route.get("watch_idle", True))
        idle_after_s = route.get("idle_after_s")
        if watch_idle and idle_after_s is not None:
            health.set_idle_after_ms(int(float(idle_after_s) * 1000))
        else:
            watch_idle = False
            health.set_idle_after_ms(None)
        self._console_routes.append(
            {
                "kind": "topic",
                "direction": direction_label(direction),
                "ros_name": ros_topic,
                "bus_name": bus_topic,
                "type_name": mapper_type_name(mapper),
                "ros_qos": route["ros_qos"].console_label(),
                "bus_qos": route["bus_qos"].console_label(),
                "lazy": lazy,
                "watch_idle": watch_idle,
                "health": health,
            }
        )

        bus_type = topic_bus_type_name(mapper)
        if bus_type:
            self._bus.register_topic_type(bus_topic, bus_type)

        if callable(getattr(mapper, "attach", None)) and not _topic_supports_lazy(mapper):
            ctx = TopicWireContext(
                self._ros_node,
                self._bus,
                ros_topic,
                bus_topic,
                direction,
                self._keep_alive,
                qos=_ros_qos(route["ros_qos"]),
                bus_qos_depth=route["bus_qos"].hwm,
                health=health,
            )
            mapper.attach(ctx)
            if direction == Direction.Ros2ToBus:
                self._eager_bus_topics.add(bus_topic)
            return

        msg_type = mapper.ros_msg_type()
        ros_qos = _ros_qos(route["ros_qos"])
        bus_depth = route["bus_qos"].hwm
        if direction == Direction.BusToRos2:
            ros_pub = self._ros_node.create_publisher(msg_type, ros_topic, ros_qos)

            def on_bus(payload: bytes, m=mapper, pub=ros_pub, h=health) -> None:
                forward_bus_to_ros(ros_topic, m.bus_to_ros, pub.publish, payload, h)

            sub_kw: dict[str, Any] = {"qos_depth": bus_depth}
            self._keep_alive.append(self._bus.create_subscription(bus_topic, on_bus, **sub_kw))
            self._keep_alive.append(ros_pub)
            return

        pub_kw: dict[str, Any] = {"qos_depth": bus_depth}
        bus_pub = self._bus.create_publisher(bus_topic, **pub_kw)
        lock = threading.Lock()

        def create_sub(
            m=mapper, t=msg_type, rt=ros_topic, pub=bus_pub, mtx=lock, rq=ros_qos, h=health
        ) -> Any:
            def on_ros(msg, pub=pub, mtx=mtx, m=m, h=h) -> None:
                def publish(payload: bytes) -> None:
                    with mtx:
                        pub.publish(payload)

                forward_ros_to_bus(rt, m.ros_to_bus, publish, msg, h)

            return self._ros_node.create_subscription(t, rt, on_ros, rq)

        if lazy:
            self._lazy_routes[bus_topic] = {"create": create_sub, "sub": None, "zero_since": None}
            self._keep_alive.append(bus_pub)
            return

        self._keep_alive.append(create_sub())
        self._keep_alive.append(bus_pub)
        self._eager_bus_topics.add(bus_topic)

    def _wire_service(self, route: dict[str, Any]) -> None:
        mapper = route["mapper"]
        health = RouteHealth()
        health.set_idle_after_ms(None)
        self._console_routes.append(
            {
                "kind": "service",
                "direction": direction_label(route["direction"]),
                "ros_name": route["ros_service"],
                "bus_name": route["bus_service"],
                "type_name": mapper_type_name(mapper),
                "ros_qos": route["ros_qos"].console_label(),
                "bus_qos": route["bus_qos"].console_label(),
                "lazy": False,
                "watch_idle": False,
                "health": health,
            }
        )
        if callable(getattr(mapper, "attach", None)) and not callable(
            getattr(mapper, "ros_srv_type", None)
        ):
            ctx = ServiceWireContext(
                self._ros_node,
                self._bus,
                route["ros_service"],
                route["bus_service"],
                route["direction"],
                route["timeout"],
                self._callback_group,
                self._keep_alive,
                _ros_service_qos(route["ros_qos"]),
                bus_qos_depth=route["bus_qos"].hwm,
                health=health,
            )
            mapper.attach(ctx)
            return

        srv_type = mapper.ros_srv_type()
        timeout = route["timeout"]
        ros_qos = _ros_service_qos(route["ros_qos"])
        if route["direction"] == Direction.Ros2ToBus:
            bus_node = self._rpc_bus or self._bus
            pool = ClientPool.create(
                lambda: bus_node.create_client(
                    route["bus_service"], qos_depth=route["bus_qos"].hwm
                ),
                route.get("concurrency", 1),
            )

            def on_ros(request, response, m=mapper, clients=pool) -> Any:
                health.rpc_start()
                deadline = _Deadline(timeout)
                try:
                    req_bytes = m.ros_req_to_bus(request).SerializeToString()
                    with clients.acquire(deadline.remaining()) as client:
                        resp_bytes = client.call(req_bytes, deadline.remaining())
                    out = m.bus_resp_to_ros(_decode(m.bus_resp, resp_bytes))
                    health.rpc_finish()
                    return out
                except Exception as err:  # noqa: BLE001
                    health.rpc_finish(_failure_status(err), str(err), log=False)
                    # ROS services have no error channel. Use the mapper's failure
                    # shape (e.g. Trigger success=False) when it has one; otherwise
                    # send nothing, so the caller times out instead of reading a
                    # default-valued response as a real result.
                    err_fn = getattr(m, "error_response", None)
                    replied = False
                    failure = None
                    if callable(err_fn):
                        try:
                            failure = err_fn(f"bus call failed: {err}")
                            replied = failure is not None
                        except Exception:  # noqa: BLE001
                            pass
                    if health.should_log_warn():
                        log = logging.getLogger("robot_bus.ros2_bridge")
                        (log.warning if replied else log.error)(
                            "service %s: bus call failed: %s; %s",
                            route["ros_service"],
                            err,
                            "replied with the mapper's error_response"
                            if replied
                            else "no reply sent, the ROS client will time out "
                            "(add error_response to the mapper to reply instead)",
                        )
                    return failure if replied else _NO_REPLY

            srv = self._ros_node.create_service(
                srv_type,
                route["ros_service"],
                on_ros,
                qos_profile=ros_qos,
                callback_group=self._callback_group,
            )
            _skip_no_reply(srv)
            self._keep_alive.extend((pool, srv))
            return

        ros_client = self._ros_node.create_client(
            srv_type,
            route["ros_service"],
            qos_profile=ros_qos,
            callback_group=self._callback_group,
        )

        def on_bus(payload: bytes, m=mapper, client=ros_client) -> bytes:
            health.rpc_start()
            deadline = _Deadline(timeout)
            future = None
            try:
                if not client.wait_for_service(timeout_sec=deadline.remaining()):
                    raise TimeoutError("timed out waiting for ROS service")
                req = m.bus_req_to_ros(_decode(m.bus_req, payload))
                future = client.call_async(req)
                resp = _wait_ros_future(future, deadline.remaining())
                out = m.ros_resp_to_bus(resp).SerializeToString()
                health.rpc_finish()
                return out
            except Exception as err:
                if future is not None and not future.done():
                    client.remove_pending_request(future)
                status = _failure_status(err)
                health.rpc_finish(status, str(err))
                return _rpc_error_body(status, str(err))

        self._keep_alive.append(
            (self._rpc_bus or self._bus).create_service(
                route["bus_service"], on_bus, qos_depth=route["bus_qos"].hwm
            )
        )
        self._keep_alive.append(ros_client)

    def _wire_action(self, route: dict[str, Any]) -> None:
        mapper = route["mapper"]
        health = RouteHealth()
        health.set_idle_after_ms(None)
        self._console_routes.append(
            {
                "kind": "action",
                "direction": direction_label(route["direction"]),
                "ros_name": route["ros_action"],
                "bus_name": route["bus_action"],
                "type_name": mapper_type_name(mapper),
                "ros_qos": route["ros_qos"].console_label(),
                "bus_qos": route["bus_qos"].console_label(),
                "lazy": False,
                "watch_idle": False,
                "health": health,
            }
        )
        if callable(getattr(mapper, "attach", None)) and not callable(
            getattr(mapper, "ros_action_type", None)
        ):
            ctx = ActionWireContext(
                self._ros_node,
                self._bus,
                route["ros_action"],
                route["bus_action"],
                route["direction"],
                route["accept_timeout"],
                route.get("result_timeout"),
                self._callback_group,
                self._keep_alive,
                route["ros_qos"],
                bus_qos_depth=route["bus_qos"].hwm,
                health=health,
            )
            mapper.attach(ctx)
            return

        from rclpy.action import ActionClient, ActionServer, CancelResponse, GoalResponse

        act_type = mapper.ros_action_type()
        accept_timeout = route["accept_timeout"]
        result_timeout = route.get("result_timeout")
        srv_qos = _ros_service_qos(route["ros_qos"])
        fb_qos = _ros_qos(route["ros_qos"])
        if route["direction"] == Direction.Ros2ToBus:
            bus_node = self._rpc_bus or self._bus
            pool = ClientPool.create(
                lambda: bus_node.create_action_client(
                    route["bus_action"], qos_depth=route["bus_qos"].hwm
                ),
                route.get("concurrency", 1),
            )
            live_goals: dict[int, Any] = {}
            live_lock = threading.Lock()

            def cancel_cb(goal_handle, goals=live_goals, mtx=live_lock):
                with mtx:
                    handle = goals.get(id(goal_handle))
                if handle is not None:
                    try:
                        handle.cancel()
                    except Exception:
                        pass
                return CancelResponse.ACCEPT

            def execute_cb(
                goal_handle,
                m=mapper,
                clients=pool,
                goals=live_goals,
                goals_mtx=live_lock,
            ):
                goal = goal_handle.request
                health.rpc_start()
                accept = _Deadline(accept_timeout)
                handle = None
                try:
                    goal_bytes = m.ros_goal_to_bus(goal).SerializeToString()

                    def on_fb(body: bytes, gh=goal_handle, mm=m) -> None:
                        try:
                            fb = mm.bus_feedback_to_ros(_decode(mm.bus_feedback, body))
                            gh.publish_feedback(fb)
                        except Exception:
                            pass

                    with clients.acquire(accept.remaining()) as client:
                        # send_goal's timeout cancels the bus goal. None leaves it running.
                        # result() uses the same value so this thread unblocks with it;
                        # it is not a second, sequential budget.
                        handle = client.send_goal(
                            goal_bytes, timeout=result_timeout, feedback_callback=on_fb
                        )
                    with goals_mtx:
                        goals[id(goal_handle)] = handle
                    if goal_handle.is_cancel_requested:
                        handle.cancel()
                    result_bytes = handle.result(timeout=result_timeout)
                    result = m.bus_result_to_ros(_decode(m.bus_result, result_bytes))
                    if goal_handle.is_cancel_requested:
                        goal_handle.canceled()
                    else:
                        goal_handle.succeed()
                    health.rpc_finish("cancelled" if goal_handle.is_cancel_requested else "succeeded")
                    return result
                except Exception as err:
                    status = _failure_status(err)
                    health.rpc_finish(status, str(err))
                    if goal_handle.is_cancel_requested or status == "cancelled":
                        goal_handle.canceled()
                    else:
                        goal_handle.abort()
                    return act_type.Result()
                finally:
                    with goals_mtx:
                        goals.pop(id(goal_handle), None)

            server = ActionServer(
                self._ros_node,
                act_type,
                route["ros_action"],
                execute_callback=execute_cb,
                goal_callback=lambda _g: GoalResponse.ACCEPT,
                cancel_callback=cancel_cb,
                callback_group=self._callback_group,
                goal_service_qos_profile=srv_qos,
                result_service_qos_profile=srv_qos,
                cancel_service_qos_profile=srv_qos,
                feedback_pub_qos_profile=fb_qos,
            )
            self._keep_alive.extend((pool, server))
            return

        ros_client = ActionClient(
            self._ros_node,
            act_type,
            route["ros_action"],
            callback_group=self._callback_group,
            goal_service_qos_profile=srv_qos,
            result_service_qos_profile=srv_qos,
            cancel_service_qos_profile=srv_qos,
            feedback_sub_qos_profile=fb_qos,
        )

        def on_bus(payload: bytes, ctx, m=mapper, client=ros_client) -> bytes:
            health.rpc_start()
            goal_handle = None
            cancel_sent = False
            # One deadline for the server and for acceptance. The result wait
            # starts afterwards and is unlimited unless result_timeout is set.
            accept = _Deadline(accept_timeout)
            try:
                goal = m.bus_goal_to_ros(_decode(m.bus_goal, payload))
                def check_cancel() -> None:
                    if ctx.cancel_requested():
                        raise _RpcFailure("cancelled", "cancelled before ROS goal acceptance")

                check_cancel()
                # Humble's wait_for_server sleeps in 250 ms increments.
                while not client.server_is_ready():
                    check_cancel()
                    left = accept.end - time.monotonic()
                    if left <= 0:
                        raise TimeoutError("timed out waiting for ROS action server")
                    time.sleep(min(0.02, left))

                def on_fb(fb_msg, mm=m) -> None:
                    try:
                        ctx.publish_feedback(mm.ros_feedback_to_bus(fb_msg.feedback).SerializeToString())
                    except Exception as err:
                        health.record_convert_fail()
                        if health.should_log_warn():
                            logging.getLogger("robot_bus.ros2_bridge").warning("action feedback: %s", err)

                check_cancel()
                accept.remaining()
                send_future = client.send_goal_async(goal, feedback_callback=on_fb)
                try:
                    goal_handle = _wait_ros_future(send_future, accept.remaining(), check_cancel)
                except (TimeoutError, _RpcFailure):
                    # add_done_callback also covers acceptance racing the timeout.
                    send_future.add_done_callback(_cancel_late_goal)
                    raise
                if goal_handle is None or not goal_handle.accepted:
                    raise _RpcFailure("rejected", "ROS action rejected goal")
                result_future = goal_handle.get_result_async()

                def forward_cancel() -> None:
                    nonlocal cancel_sent
                    if ctx.cancel_requested() and not cancel_sent:
                        goal_handle.cancel_goal_async()
                        cancel_sent = True

                wrapped = _wait_ros_future(result_future, result_timeout, forward_cancel)
                status = getattr(wrapped, "status", None)
                if status != GOAL_STATUS_SUCCEEDED:
                    outcome = {
                        GOAL_STATUS_CANCELED: "cancelled",
                        GOAL_STATUS_ABORTED: "aborted",
                    }.get(status, "failed")
                    raise _RpcFailure(outcome, f"ROS action ended with status {status}")
                out = m.ros_result_to_bus(wrapped.result).SerializeToString()
                health.rpc_finish()
                return out
            except Exception as err:
                status = _failure_status(err)
                if status == "timeout" and goal_handle is not None and not cancel_sent:
                    try:
                        goal_handle.cancel_goal_async()
                    except Exception:
                        pass
                health.rpc_finish(status, str(err))
                return _rpc_error_body(status, str(err))

        self._keep_alive.append(
            (self._rpc_bus or self._bus).create_action_server(
                route["bus_action"],
                on_bus,
                qos_depth=route["bus_qos"].hwm,
            )
        )
        self._keep_alive.append(ros_client)


_NO_REPLY = object()


def _skip_no_reply(srv: Any) -> None:
    """Make a rclpy service skip ``send_response`` when the callback returns ``_NO_REPLY``."""
    send = srv.send_response

    def send_response(response: Any, header: Any) -> None:
        if response is not _NO_REPLY:
            send(response, header)

    srv.send_response = send_response
