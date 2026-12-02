"""Custom Ros2Bridge: ROS ``.srv`` + our bus ``.proto`` + mapper.

Two interface definitions (fields must match)::

    examples/ros2_bridge/ros2/my_pkg/srv/AddTwoInts.srv
    examples/ros2_bridge/proto/my_pkg/srv/v1/add_two_ints.proto

Also see ``ros2/my_pkg/msg/Sum.msg`` and ``ros2/my_pkg/action/Compute.action``
for the same dual-definition idea on topic / action shapes.

This process hosts a bus server and bridges ROS → bus. Runtime smoke uses
system ``example_interfaces/srv/AddTwoInts`` (identical fields) so you need not
colcon-build ``my_pkg`` first; swap ``type_name`` / ``ros_srv_type`` to
``my_pkg`` once that ROS package exists.

::

    source /opt/ros/humble/setup.bash
    python -m robot_bus.broker
    python3 examples/ros2_bridge/python/custom_add_two_ints.py

    ros2 service call /examples/add_two_ints example_interfaces/srv/AddTwoInts "{a: 2, b: 40}"
"""

from __future__ import annotations

import robot_bus
from example_interfaces.srv import AddTwoInts as RosAddTwoInts
from my_pkg.srv.v1 import add_two_ints_pb2 as pb
from robot_bus.ros2_bridge import BusQos, Ros2Bridge, RosQos, ServiceMapper


class AddTwoIntsServiceMapper(ServiceMapper):
    """Glue: ROS AddTwoInts ↔ bus ``my_pkg.srv.v1`` protobuf (the bridge owns the bytes)."""

    bus_req = pb.AddTwoIntsRequest
    bus_resp = pb.AddTwoIntsResponse

    def type_name(self) -> str:
        # Smoke: system type with the same fields as ros2/my_pkg/srv/AddTwoInts.srv.
        # Production: return "my_pkg/srv/AddTwoInts" and import that ROS type.
        return "example_interfaces/srv/AddTwoInts"

    def ros_srv_type(self):
        return RosAddTwoInts

    def ros_req_to_bus(self, req) -> pb.AddTwoIntsRequest:
        return pb.AddTwoIntsRequest(a=int(req.a), b=int(req.b))

    def bus_req_to_ros(self, req: pb.AddTwoIntsRequest):
        out = RosAddTwoInts.Request()
        out.a = int(req.a)
        out.b = int(req.b)
        return out

    def ros_resp_to_bus(self, resp) -> pb.AddTwoIntsResponse:
        return pb.AddTwoIntsResponse(sum=int(resp.sum))

    def bus_resp_to_ros(self, resp: pb.AddTwoIntsResponse):
        out = RosAddTwoInts.Response()
        out.sum = int(resp.sum)
        return out


def _on_add(req: pb.AddTwoIntsRequest) -> pb.AddTwoIntsResponse:
    return pb.AddTwoIntsResponse(sum=int(req.a) + int(req.b))


def main() -> None:
    if not robot_bus.ros2_available():
        raise SystemExit(
            "ROS 2 not available: source /opt/ros/humble|jazzy/setup.bash "
            "and install rclpy (just python-dev-ros2)"
        )

    bus = robot_bus.Node("examples_add_two_ints_bus")
    bus.create_service(
        "/examples/add_two_ints",
        _on_add,
        request_type=pb.AddTwoIntsRequest,
        response_type=pb.AddTwoIntsResponse,
    )

    bridge = (
        Ros2Bridge.new("examples_ros2_bridge_custom")
        .bus_tcp("localhost")
        .service()
        .from_ros("/examples/add_two_ints", RosQos.default())
        .to_bus("/examples/add_two_ints", BusQos.stream())
        .mapper(AddTwoIntsServiceMapper())
        .timeout(5.0)
        .add()
        .build()
    )

    print(
        "custom my_pkg AddTwoInts bridge on /examples/add_two_ints "
        "(ROS client -> in-process bus server; Ctrl+C to stop)"
    )
    try:
        # Bridge spins ROS on a background thread. Drive the bus *server* here;
        # bridge.spin_once is also safe (idle bus client is tolerated).
        with bridge:
            while True:
                bus.spin_once(0.01)
                bridge.spin_once(0.01)
    except KeyboardInterrupt:
        pass
    finally:
        bus.shutdown()


if __name__ == "__main__":
    main()
