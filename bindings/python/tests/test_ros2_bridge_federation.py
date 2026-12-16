"""A remote-only subscriber should wake a lazy route without a local subscriber."""

import json
import time
import urllib.request
from contextlib import ExitStack

import pytest

from test_federation_opts import _ephemeral_binds


def test_remote_only_lazy_topic(monkeypatch):
    rclpy = pytest.importorskip("rclpy")
    import robot_bus as bus
    if bus.RobotBusBroker is None:
        pytest.skip("native broker required")

    from std_msgs.msg import String
    from robot_bus.std_msgs.msg.v1 import String as BusString
    from robot_bus.ros2_bridge import BusQos, Ros2Bridge, RosQos
    from robot_bus.ros2_bridge.builder import bridge as runtime

    monkeypatch.setattr(runtime, "LAZY_UNSUBSCRIBE_DELAY", 0.1)
    topic = "/sensors/text"
    with ExitStack() as stack:
        def broker(**options):
            return stack.enter_context(bus.RobotBusBroker.start(
                **_ephemeral_binds(advertise_host="127.0.0.1", **options)
            ))

        source = broker(broker_id="source", no_console=False)
        remote = broker(broker_id="remote", peers=[source.api_listen])
        api = "http://" + source.api_listen
        bridge = (
            Ros2Bridge.new("lazy_federation")
            .bus_discover(api)
            .from_ros(topic, RosQos.default())
            .to_bus(topic, BusQos.stream())
            .mapper("std_msgs/msg/String").lazy().add().build()
        )
        stack.callback(bridge.shutdown)
        node = rclpy.create_node("lazy_source")
        stack.callback(node.destroy_node)
        pub = node.create_publisher(String, topic, 10)

        def until(predicate):
            deadline = time.monotonic() + 6
            while not predicate():
                assert time.monotonic() < deadline, "lazy subscription did not converge"
                bridge.spin_once(0.01)
                pub.publish(String(data="hello"))

        until(lambda: bridge._demand.console_live is True)
        assert not bridge.has_ros_subscription(topic)
        with urllib.request.urlopen(api + "/api/v1/topics", timeout=3) as response:
            row = next(t for t in json.load(response)["topics"] if t["name"] == topic)
        assert row["typeName"] == BusString.DESCRIPTOR.full_name
        assert row["subscribers"] == 0

        # Raw SUB exercises the same path as CLI echo, with no Node metadata.
        listener = bus.Subscriber(remote.message_xpub_bind)
        listener.subscribe(topic)
        try:
            until(lambda: bridge.has_ros_subscription(topic) and pub.get_subscription_count() > 0)
            assert bridge._demand.subscribers(topic) == 1
            # Let the ROS executor publish before the blocking raw receive.
            until(lambda: bridge._console_routes[0]["health"].tx > 0)
            name, payload = listener.receive(timeout=3)
            assert name == topic
            assert BusString.FromString(payload).data == "hello"
        finally:
            listener.unsubscribe(topic)
        until(lambda: not bridge.has_ros_subscription(topic))
