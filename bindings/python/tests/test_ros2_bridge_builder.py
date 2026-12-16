"""Minimal unit tests for Python Ros2Bridge builder (no ROS spin required)."""

from __future__ import annotations

try:
    import pytest
except ImportError:  # pragma: no cover - CI uses pytest

    class pytest:  # type: ignore[no-redef]
        @staticmethod
        def raises(exc, match=None):
            class _Ctx:
                def __enter__(self):
                    return self

                def __exit__(self, t, v, tb):
                    if t is None:
                        raise AssertionError("did not raise")
                    if not issubclass(t, exc):
                        return False
                    if match and match not in str(v):
                        raise AssertionError(f"{v!r} does not contain {match!r}")
                    return True

            return _Ctx()

        @staticmethod
        def importorskip(name):
            try:
                __import__(name)
            except ImportError as err:
                print(f"skip {name}: {err}")
                raise SystemExit(0) from err


def _qos_ros():
    from robot_bus.ros2_bridge import RosQos

    return RosQos.keep_last(10).reliable()


def _qos_bus():
    from robot_bus.ros2_bridge import BusQos

    return BusQos.stream()


class Dummy:
    def ros_msg_type(self):
        return object

    def ros_to_bus(self, _msg) -> bytes:
        return b""

    def bus_to_ros(self, _payload: bytes):
        return None


def test_topic_qos_presets():
    from robot_bus.ros2_bridge import RosQos

    assert RosQos.sensor_data() == RosQos.keep_last(5).best_effort()
    assert RosQos.default() == RosQos.keep_last(10).reliable()
    assert RosQos.latched() == RosQos.keep_last(1).reliable().transient_local()
    from robot_bus.ros2_bridge import BusQos

    assert BusQos.stream() == BusQos.depth(8)
    assert BusQos.depth(0).hwm == 1
    assert BusQos.stream().console_label() == "keep_last(8).best_effort"
    assert RosQos.sensor_data().is_best_effort is True
    assert RosQos.default().is_reliable is True
    assert RosQos.latched().is_transient_local is True
    assert RosQos.default().console_label() == "keep_last(10).reliable"
    assert RosQos.latched().console_label() == "keep_last(1).reliable.transient_local"


def test_topic_qos_requires_reliability():
    from robot_bus.ros2_bridge import RosQos

    q = RosQos.keep_last(10).reliable()
    assert q.depth == 10
    assert q.is_reliable is True
    assert q.is_volatile is True
    assert q.is_transient_local is False
    be = RosQos.keep_last(5).best_effort()
    assert be.is_best_effort is True
    latched = RosQos.keep_last(1).reliable().transient_local()
    assert latched.is_transient_local is True
    assert latched.is_volatile is False
    assert latched.is_reliable is True
    assert latched.depth == 1


def test_compact_topic_routes():
    from robot_bus.ros2_bridge import Direction, Ros2Bridge, StdMsgsStringMapper

    b = (Ros2Bridge.new("compact")
         .ros_to_bus("/imu", "sensor_msgs/msg/Imu")
         .bus_to_ros("/text", StdMsgsStringMapper()))
    imu, text = b._routes
    assert imu["direction"] == Direction.Ros2ToBus
    assert imu["ros_qos"].is_best_effort and imu["ros_qos"].depth == 5
    assert text["direction"] == Direction.BusToRos2
    assert text["ros_qos"].is_reliable and text["ros_qos"].depth == 10
    for route in b._routes:
        assert route["ros_topic"] == route["bus_topic"]
        assert route["bus_qos"].hwm == 8
        assert not route["lazy"]


def test_incomplete_topic_qos_rejected():
    from robot_bus.ros2_bridge import Ros2Bridge, RosQos

    with pytest.raises(TypeError, match="RosQos"):
        Ros2Bridge.new("t").from_ros("/a", RosQos.keep_last(10))


def test_builder_accepts_concrete_mappers_without_build():
    pytest.importorskip("std_msgs")
    pytest.importorskip("std_srvs")
    from robot_bus.ros2_bridge import (
        Ros2Bridge,
        StdMsgsStringMapper,
        TriggerServiceMapper,
    )

    b = (
        Ros2Bridge.new("t")
        .from_ros("/chatter", _qos_ros())
        .to_bus("/chatter", _qos_bus())
        .mapper(StdMsgsStringMapper())
        .add()
        .service()
        .from_ros("/reset", _qos_ros())
        .to_bus("/reset", _qos_bus())
        .mapper(TriggerServiceMapper())
        .timeout(2.0)
        .add()
    )
    assert len(b._routes) == 1
    assert len(b._services) == 1


def test_lazy_defaults_off():
    from robot_bus.ros2_bridge import Direction, Ros2Bridge

    b = (
        Ros2Bridge.new("t")
        .from_ros("/a", _qos_ros())
        .to_bus("/a", _qos_bus())
        .mapper(Dummy())
        .add()
    )
    assert b._routes[0]["lazy"] is False
    assert b._routes[0]["direction"] == Direction.Ros2ToBus


def test_lazy_opt_in_ros2_to_bus():
    from robot_bus.ros2_bridge import Direction, Ros2Bridge

    b = (
        Ros2Bridge.new("t")
        .from_ros("/cam", _qos_ros())
        .to_bus("/cam", _qos_bus())
        .mapper(Dummy())
        .lazy()
        .add()
    )
    assert b._routes[0]["lazy"] is True
    assert b._routes[0]["direction"] == Direction.Ros2ToBus


def test_from_bus_to_ros():
    from robot_bus.ros2_bridge import Direction, Ros2Bridge

    b = (
        Ros2Bridge.new("t")
        .from_bus("/a", _qos_bus())
        .to_ros("/a", _qos_ros())
        .mapper(Dummy())
        .add()
    )
    assert b._routes[0]["direction"] == Direction.BusToRos2
    assert b._routes[0]["lazy"] is False


def test_lazy_rejects_attach_only_mapper():
    from robot_bus.ros2_bridge import Ros2Bridge

    class AttachOnly:
        def attach(self, ctx) -> None:
            raise AssertionError("should not attach during add()")

    b = (
        Ros2Bridge.new("t")
        .from_ros("/a", _qos_ros())
        .to_bus("/a", _qos_bus())
        .mapper(AttachOnly())
        .lazy()
        .add()
    )
    with pytest.raises(ValueError, match="lazy"):
        b.build()


def test_lazy_and_eager_routes_independent():
    from robot_bus.ros2_bridge import Ros2Bridge

    b = (
        Ros2Bridge.new("t")
        .from_ros("/a", _qos_ros())
        .to_bus("/a", _qos_bus())
        .mapper(Dummy())
        .add()
        .from_ros("/b", _qos_ros())
        .to_bus("/b", _qos_bus())
        .mapper(Dummy())
        .lazy()
        .add()
    )
    assert b._routes[0]["lazy"] is False
    assert b._routes[1]["lazy"] is True


def test_qos_stored_per_endpoint():
    from robot_bus.ros2_bridge import BusQos, Ros2Bridge, RosQos

    ros = RosQos.keep_last(20).best_effort()
    bus = BusQos.depth(4)
    b = Ros2Bridge.new("t").from_ros("/a", ros).to_bus("/a", bus).mapper(Dummy()).add()
    assert b._routes[0]["ros_qos"] == ros
    assert b._routes[0]["bus_qos"] == bus

    latched = RosQos.keep_last(1).reliable().transient_local()
    b2 = (
        Ros2Bridge.new("t")
        .from_ros("/tf_static", latched)
        .to_bus("/tf_static", bus)
        .mapper(Dummy())
        .add()
    )
    assert b2._routes[0]["ros_qos"] == latched
    assert b2._routes[0]["ros_qos"].is_transient_local is True

    latched = RosQos.keep_last(1).reliable().transient_local()
    b2 = (
        Ros2Bridge.new("t")
        .from_ros("/tf_static", latched)
        .to_bus("/tf_static", bus)
        .mapper(Dummy())
        .add()
    )
    assert b2._routes[0]["ros_qos"] == latched
    assert b2._routes[0]["ros_qos"].is_transient_local is True


def test_bus_endpoint_requires_bus_qos():
    from robot_bus.ros2_bridge import Ros2Bridge, RosQos

    with pytest.raises(TypeError, match="BusQos"):
        Ros2Bridge.new("t").from_ros("/a", _qos_ros()).to_bus("/a", RosQos.default())


def test_build_rejects_invalid_topic_routes():
    from robot_bus.ros2_bridge import Ros2Bridge

    def add(b, ros, bus, to_bus=True):
        t = b.topic()
        if to_bus:
            return t.from_ros(ros, _qos_ros()).to_bus(bus, _qos_bus()).mapper(Dummy()).add()
        return t.from_bus(bus, _qos_bus()).to_ros(ros, _qos_ros()).mapper(Dummy()).add()

    with pytest.raises(ValueError, match="at least one"):
        Ros2Bridge.new("t").build()

    dup = add(add(Ros2Bridge.new("t"), "/a", "/a"), "/a", "/a")
    assert any("twice" in p for p in dup.problems())

    loop = add(add(Ros2Bridge.new("t"), "/a", "/a"), "/b", "/a", to_bus=False)
    assert any("feedback loop" in p for p in loop.problems())

    fan_in = add(add(Ros2Bridge.new("t"), "/a", "/x"), "/b", "/x")
    assert any("fed by two ROS topics" in p for p in fan_in.problems())

    ok = add(add(Ros2Bridge.new("t"), "/a", "/a"), "/b", "/b")
    assert ok.problems() == []


def test_service_from_bus_to_ros():
    from robot_bus.ros2_bridge import Direction, Ros2Bridge

    class DummyService:
        def type_name(self) -> str:
            return "test/srv/Dummy"

    b = (
        Ros2Bridge.new("t")
        .service()
        .from_bus("/a", _qos_bus())
        .to_ros("/a", _qos_ros())
        .mapper(DummyService())
        .timeout(1.0)
        .add()
    )
    assert b._services[0]["direction"] == Direction.BusToRos2
    assert b._services[0]["timeout"] == 1.0
    assert b._services[0]["ros_qos"] == _qos_ros()
    assert b._services[0]["bus_qos"] == _qos_bus()


def test_action_stores_ros_qos():
    from robot_bus.ros2_bridge import Direction, Ros2Bridge

    class DummyAction:
        def type_name(self) -> str:
            return "test/action/Dummy"

    b = (
        Ros2Bridge.new("t")
        .action()
        .from_ros("/f", _qos_ros())
        .to_bus("/f", _qos_bus())
        .mapper(DummyAction())
        .add()
    )
    assert b._actions[0]["direction"] == Direction.Ros2ToBus
    assert b._actions[0]["ros_qos"] == _qos_ros()
    assert b._actions[0]["bus_qos"] == _qos_bus()


def test_action_accept_and_result_timeouts():
    from robot_bus.ros2_bridge import ACTION_ACCEPT_TIMEOUT, Direction, Ros2Bridge

    class DummyAction:
        def type_name(self) -> str:
            return "test/action/Dummy"

    default = (
        Ros2Bridge.new("t")
        .action()
        .from_ros("/f", _qos_ros())
        .to_bus("/f", _qos_bus())
        .mapper(DummyAction())
        .add()
    )
    assert default._actions[0]["accept_timeout"] == ACTION_ACCEPT_TIMEOUT
    assert default._actions[0]["result_timeout"] is None

    limited = (
        Ros2Bridge.new("t")
        .action()
        .from_bus("/f", _qos_bus())
        .to_ros("/f", _qos_ros())
        .mapper(DummyAction())
        .accept_timeout(1.5)
        .result_timeout(8.0)
        .add()
    )
    assert limited._actions[0]["direction"] == Direction.BusToRos2
    assert limited._actions[0]["accept_timeout"] == 1.5
    assert limited._actions[0]["result_timeout"] == 8.0


def test_service_qos_required_on_ros_endpoint():
    from robot_bus.ros2_bridge import Ros2Bridge, RosQos

    class DummyService:
        def type_name(self) -> str:
            return "test/srv/Dummy"

    with pytest.raises(TypeError, match="RosQos"):
        (
            Ros2Bridge.new("t")
            .service()
            .from_ros("/a", RosQos.keep_last(10))
            .to_bus("/a", _qos_bus())
            .mapper(DummyService())
            .add()
        )


def test_service_qos_required_on_bus_endpoint():
    from robot_bus.ros2_bridge import Ros2Bridge, RosQos

    class DummyService:
        def type_name(self) -> str:
            return "test/srv/Dummy"

    with pytest.raises(TypeError, match="BusQos"):
        (
            Ros2Bridge.new("t")
            .service()
            .from_ros("/a", _qos_ros())
            .to_bus("/a", RosQos.default())
            .mapper(DummyService())
            .add()
        )


def test_drop_stats_are_summed_from_route_health():
    from google.protobuf.message import DecodeError

    from robot_bus.ros2_bridge.builder.drop_stats import (
        RouteHealth,
        forward_bus_to_ros,
        forward_ros_to_bus,
        sum_drops,
    )

    health = RouteHealth()
    other = RouteHealth()
    assert sum_drops([health, other]) == {"convert_fail": 0, "decode_fail": 0, "publish_fail": 0}

    published: list[bytes] = []

    def boom_convert(_msg) -> bytes:
        raise ValueError("bad ros")

    forward_ros_to_bus("/cam", boom_convert, published.append, object(), health)
    assert sum_drops([health, other])["convert_fail"] == 1
    assert published == []
    assert health.rx == 1
    assert health.tx == 0

    def boom_publish(_payload: bytes) -> None:
        raise RuntimeError("bus down")

    forward_ros_to_bus("/cam", lambda _m: b"ok", boom_publish, object(), other)
    assert sum_drops([health, other])["publish_fail"] == 1

    def boom_decode(_payload: bytes):
        raise DecodeError("truncated")

    forward_bus_to_ros("/cam", boom_decode, lambda _m: None, b"xx", other)
    assert sum_drops([health, other]) == {"convert_fail": 1, "decode_fail": 1, "publish_fail": 1}
    assert other.rx == 2
    assert other.tx == 0

    def boom_bus_convert(_payload: bytes):
        raise TypeError("mapper")

    forward_bus_to_ros("/cam", boom_bus_convert, lambda _m: None, b"xx", other)
    assert sum_drops([health, other]) == {"convert_fail": 2, "decode_fail": 1, "publish_fail": 1}


def test_route_health_idle_and_warn_rate_limit():
    from robot_bus.ros2_bridge.builder.drop_stats import RouteHealth, idle_duration_label

    health = RouteHealth()
    grace = health.idle_after_ms
    assert health.take_idle_event(False) is False
    health._now_override_ms = 2_000
    health.set_enabled(True)
    health._now_override_ms = 2_000 + grace
    assert health.take_idle_event(True) is True
    assert health.take_idle_event(True) is False
    health.record_rx()
    health.record_tx()
    assert health.is_idle(True) is False
    assert health.should_log_warn() is True
    assert health.should_log_warn() is False
    assert health.rx == 1
    assert health.tx == 1
    assert health.last_rx_ms > 0
    assert idle_duration_label(15_000) == "15s"


def test_idle_grace_follows_enable_and_ignores_wall_clock():
    from robot_bus.ros2_bridge.builder.drop_stats import RouteHealth

    health = RouteHealth()
    grace = health.idle_after_ms
    health._now_override_ms = 10_000
    health.set_enabled(True)
    health.record_rx()
    health.set_enabled(False)
    health.last_rx_ms = 1
    health._now_override_ms = 80_000
    health.set_enabled(True)
    assert health.is_idle(True) is False
    health._now_override_ms = 80_000 + grace
    assert health.is_idle(True) is True
    health.record_rx()
    health.last_rx_ms = 1
    health._now_override_ms = 80_000 + grace + 1
    assert health.is_idle(True) is False

    health.set_idle_after_ms(5_000)
    health.set_enabled(False)
    health._now_override_ms = 100_000
    health.set_enabled(True)
    health._now_override_ms = 104_999
    assert health.is_idle(True) is False
    health._now_override_ms = 105_000
    assert health.is_idle(True) is True
    health.set_idle_after_ms(None)
    assert health.is_idle(True) is False


def test_idle_after_and_no_idle_watch_on_routes():
    from robot_bus.ros2_bridge import Ros2Bridge

    watched = (
        Ros2Bridge.new("t")
        .from_ros("/cam", _qos_ros())
        .to_bus("/cam", _qos_bus())
        .mapper(Dummy())
        .idle_after(30)
        .add()
    )
    assert watched._routes[0]["watch_idle"] is True
    assert watched._routes[0]["idle_after_s"] == 30
    quiet = (
        Ros2Bridge.new("t")
        .from_bus("/cmd", _qos_bus())
        .to_ros("/cmd", _qos_ros())
        .mapper(Dummy())
        .no_idle_watch()
        .add()
    )
    assert quiet._routes[0]["watch_idle"] is False
    assert quiet._routes[0]["idle_after_s"] is None
    try:
        Ros2Bridge.new("t").from_ros("/a", _qos_ros()).to_bus("/a", _qos_bus()).mapper(Dummy()).idle_after(0)
        raise AssertionError("idle_after(0) should fail")
    except ValueError as err:
        assert "no_idle_watch" in str(err)


def test_forward_with_health_counts_route_and_bridge():
    from robot_bus.ros2_bridge.builder.drop_stats import (
        RouteHealth,
        forward_ros_to_bus,
    )

    health = RouteHealth()

    def boom(_msg) -> bytes:
        raise ValueError("bad ros")

    forward_ros_to_bus("/cam", boom, lambda _p: None, object(), health)
    assert health.convert_fail == 1
    assert health.rx == 1
    assert health.tx == 0


def test_bridge_snapshot_proto_roundtrip():
    from robot_bus.robot_bus_interfaces.msg.v1 import BridgeSnapshot

    snap = BridgeSnapshot()
    snap.bridge_id = "b1"
    snap.bridge_name = "cam_bridge"
    row = snap.routes.add()
    row.kind = "topic"
    row.direction = "ros→bus"
    row.ros_name = "/cam"
    row.bus_name = "/cam"
    row.convert_fail = 2
    row.idle = True
    out = BridgeSnapshot()
    out.ParseFromString(snap.SerializeToString())
    assert out.bridge_id == "b1"
    assert out.bridge_name == "cam_bridge"
    assert len(out.routes) == 1
    assert out.routes[0].ros_name == "/cam"
    assert out.routes[0].convert_fail == 2
    assert out.routes[0].idle is True


def test_ros2_bridge_drop_stats_starts_zero():
    from robot_bus.ros2_bridge import Ros2Bridge

    bridge = Ros2Bridge()
    assert bridge.drop_stats() == {"convert_fail": 0, "decode_fail": 0, "publish_fail": 0}


class _FakeBus:
    def __init__(self, on_spin=None):
        self.spins = 0
        self.shutdowns = 0
        self._on_spin = on_spin

    def spin_once(self, _timeout):
        self.spins += 1
        if self._on_spin is not None:
            self._on_spin(self.spins)

    def shutdown(self):
        self.shutdowns += 1


class _FakeContext:
    def __init__(self):
        self.alive = True

    def ok(self):
        return self.alive


class _FakeRosNode:
    def __init__(self):
        self.context = _FakeContext()
        self.destroyed = 0

    def destroy_node(self):
        self.destroyed += 1


def _bare_bridge(on_spin=None):
    from robot_bus.ros2_bridge import Ros2Bridge

    bridge = Ros2Bridge()
    bridge._bus = _FakeBus(on_spin)
    bridge._ros_node = _FakeRosNode()
    return bridge


def test_shutdown_idempotent_and_closes_bus():
    bridge = _bare_bridge()
    bus, ros = bridge._bus, bridge._ros_node
    bridge.shutdown()
    bridge.shutdown()
    bridge.close()
    assert bus.shutdowns == 1
    assert ros.destroyed == 1
    with pytest.raises(RuntimeError, match="shut down"):
        bridge.spin_once(0.0)


def test_context_manager_shuts_down():
    bridge = _bare_bridge()
    bus = bridge._bus
    with bridge as entered:
        assert entered is bridge
        bridge.spin_once(0.0)
    assert bus.shutdowns == 1


def test_run_stops_on_ros_shutdown():
    holder = {}

    def on_spin(n):
        if n == 3:
            holder["bridge"]._ros_node.context.alive = False

    bridge = _bare_bridge(on_spin)
    holder["bridge"] = bridge
    bus = bridge._bus
    bridge.run()
    assert bus.spins == 3
    assert bus.shutdowns == 1


def test_run_treats_ctrl_c_as_stop():
    def on_spin(_n):
        raise KeyboardInterrupt

    bridge = _bare_bridge(on_spin)
    bus = bridge._bus
    bridge.run()
    assert bus.shutdowns == 1


def test_run_reraises_executor_failure_and_shuts_down():
    def on_spin(_n):
        raise RuntimeError("ROS executor failed: boom")

    bridge = _bare_bridge(on_spin)
    bus = bridge._bus
    with pytest.raises(RuntimeError, match="boom"):
        bridge.run()
    assert bus.shutdowns == 1


def test_spin_once_tolerates_idle_buses_without_busy_looping():
    import time

    def idle(_n):
        raise RuntimeError("nothing registered; connect_subscriber, register worker, or create_timer first")

    bridge = _bare_bridge(idle)
    bridge._rpc_bus = _FakeBus(idle)
    t0 = time.monotonic()
    bridge.spin_once(0.05)  # polling is bounded to 10 ms
    assert time.monotonic() - t0 >= 0.009
    assert bridge._bus.spins == 1 and bridge._rpc_bus.spins == 1

    def broken(_n):
        raise RuntimeError("socket closed")

    bridge._rpc_bus = _FakeBus(broken)
    with pytest.raises(RuntimeError, match="socket closed"):
        bridge.spin_once(0.0)


def test_executor_error_after_ros_shutdown_is_not_reported():
    class Boom:
        def spin(self):
            raise RuntimeError("context is not valid")

    bridge = _bare_bridge()
    bridge._executor = Boom()
    bridge._ros_node.context.alive = False  # what rclpy's SIGINT handler does
    bridge._ros_spin()
    assert bridge._executor_error is None

    bridge = _bare_bridge()
    bridge._executor = Boom()
    bridge._ros_spin()  # context still valid: a real failure
    assert "not valid" in str(bridge._executor_error)


def test_mapper_type_name_from_ros_interface():
    from robot_bus.ros2_bridge.builder.config import mapper_type_name

    Twist = type("Twist", (), {"__module__": "geometry_msgs.msg._twist"})
    AddTwoInts = type("AddTwoInts", (), {"__module__": "example_interfaces.srv._add_two_ints"})

    class TopicMapper:
        def ros_msg_type(self):
            return Twist

    class ServiceMapper:
        def ros_srv_type(self):
            return AddTwoInts

    class Named(TopicMapper):
        def type_name(self):
            return "my_pkg/msg/Custom"

    assert mapper_type_name(TopicMapper()) == "geometry_msgs/msg/Twist"
    assert mapper_type_name(ServiceMapper()) == "example_interfaces/srv/AddTwoInts"
    assert mapper_type_name(Named()) == "my_pkg/msg/Custom"
    assert mapper_type_name(Dummy()) == "object"


def _builder():
    from robot_bus.ros2_bridge import Ros2Bridge

    return Ros2Bridge.new("t")


def test_mapper_by_type_name_for_every_kind():
    from robot_bus.ros2_bridge import (
        FibonacciActionMapper,
        GeometryMsgsTwistMapper,
        SensorMsgsImuMapper,
        StdMsgsColorRgbaMapper,
        TriggerServiceMapper,
    )

    b = (
        _builder()
        .from_ros("/imu", _qos_ros()).to_bus("/imu", _qos_bus())
        .mapper("sensor_msgs/msg/Imu").add()
        .from_bus("/cmd_vel", _qos_bus()).to_ros("/cmd_vel", _qos_ros())
        .mapper("geometry_msgs/Twist").add()
        .from_ros("/color", _qos_ros()).to_bus("/color", _qos_bus())
        .mapper("std_msgs/msg/ColorRGBA").add()
        .service().from_bus("/reset", _qos_bus()).to_ros("/reset", _qos_ros())
        .mapper("std_srvs/srv/Trigger").add()
        .action().from_bus("/fib", _qos_bus()).to_ros("/fib", _qos_ros())
        .mapper("example_interfaces/action/Fibonacci").add()
    )
    kinds = [type(r["mapper"]) for r in b._routes]
    assert kinds == [SensorMsgsImuMapper, GeometryMsgsTwistMapper, StdMsgsColorRgbaMapper]
    assert isinstance(b._services[0]["mapper"], TriggerServiceMapper)
    assert isinstance(b._actions[0]["mapper"], FibonacciActionMapper)


def test_every_builtin_mapper_has_a_type_name():
    from robot_bus.ros2_bridge import mappers, registry

    covered = {cls for _, cls in registry._load_builtin().values()}
    assert [e for e in mappers.__all__ if getattr(mappers, e) not in covered] == []


def test_mapper_type_name_errors_are_actionable():
    b = _builder().from_ros("/x", _qos_ros()).to_bus("/x", _qos_bus())
    with pytest.raises(ValueError, match="sensor_msgs/msg/Imu"):
        b.mapper("sensor_msgs/msg/Imuu")
    with pytest.raises(ValueError, match="register_mapper"):
        b.mapper("my_pkg/msg/Nope")
    with pytest.raises(ValueError, match="use it on .service()"):
        b.mapper("std_srvs/srv/Trigger")
    with pytest.raises(ValueError, match="pkg/msg/Name"):
        b.mapper("Twist")


def test_register_custom_mapper():
    from robot_bus.ros2_bridge import register_mapper, registry

    try:
        @register_mapper("my_pkg/msg/Sum")
        class SumMapper(Dummy):
            pass

        shared = Dummy()
        register_mapper("my_pkg/srv/AddTwoInts", shared)

        b = (
            _builder()
            .from_ros("/sum", _qos_ros()).to_bus("/sum", _qos_bus()).mapper("my_pkg/msg/Sum").add()
            .service().from_ros("/add", _qos_ros()).to_bus("/add", _qos_bus())
            .mapper("my_pkg/srv/AddTwoInts").add()
        )
        assert isinstance(b._routes[0]["mapper"], SumMapper)
        assert b._services[0]["mapper"] is shared

        register_mapper("my_pkg/msg/Sum", SumMapper)  # same mapper again is fine
        with pytest.raises(ValueError, match="override=True"):
            register_mapper("my_pkg/msg/Sum", Dummy)
        with pytest.raises(ValueError, match="override=True"):
            register_mapper("std_msgs/msg/String", Dummy)
        register_mapper("std_msgs/msg/String", Dummy, override=True)
        b = _builder().from_ros("/s", _qos_ros()).to_bus("/s", _qos_bus()).mapper("std_msgs/msg/String")
        assert type(b._mapper) is Dummy
    finally:
        registry._user.clear()


def test_ros2_available_checks_rclpy():
    import robot_bus

    try:
        import rclpy  # noqa: F401
    except ImportError:
        assert robot_bus.ros2_available() is False
    else:
        assert robot_bus.ros2_available() is True


if __name__ == "__main__":
    test_topic_qos_presets()
    test_topic_qos_requires_reliability()
    test_incomplete_topic_qos_rejected()
    test_lazy_defaults_off()
    test_lazy_opt_in_ros2_to_bus()
    test_from_bus_to_ros()
    test_lazy_rejects_attach_only_mapper()
    test_lazy_and_eager_routes_independent()
    test_qos_stored_per_endpoint()
    test_bus_endpoint_requires_bus_qos()
    test_build_rejects_invalid_topic_routes()
    test_service_from_bus_to_ros()
    test_service_qos_required_on_ros_endpoint()
    test_service_qos_required_on_bus_endpoint()
    test_action_stores_ros_qos()
    test_drop_stats_are_summed_from_route_health()
    test_route_health_idle_and_warn_rate_limit()
    test_idle_grace_follows_enable_and_ignores_wall_clock()
    test_idle_after_and_no_idle_watch_on_routes()
    test_forward_with_health_counts_route_and_bridge()
    test_bridge_snapshot_proto_roundtrip()
    test_ros2_bridge_drop_stats_starts_zero()
    test_shutdown_idempotent_and_closes_bus()
    test_context_manager_shuts_down()
    test_run_stops_on_ros_shutdown()
    test_run_treats_ctrl_c_as_stop()
    test_run_reraises_executor_failure_and_shuts_down()
    test_spin_once_tolerates_idle_buses_without_busy_looping()
    test_executor_error_after_ros_shutdown_is_not_reported()
    test_mapper_type_name_from_ros_interface()
    test_mapper_by_type_name_for_every_kind()
    test_every_builtin_mapper_has_a_type_name()
    test_mapper_type_name_errors_are_actionable()
    test_register_custom_mapper()
    test_ros2_available_checks_rclpy()
    try:
        test_builder_accepts_concrete_mappers_without_build()
    except SystemExit:
        pass
    print("test_ros2_bridge_builder ok")
