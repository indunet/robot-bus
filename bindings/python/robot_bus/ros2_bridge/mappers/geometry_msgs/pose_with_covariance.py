"""Generated mapper for `geometry_msgs/msg/PoseWithCovariance`."""

from __future__ import annotations

from robot_bus.ros2_bridge.mappers import _convert
from robot_bus.ros2_bridge.mappers.geometry_msgs.pose import pose_to_bus, pose_to_ros

_BusMsg = None


def _bus_cls():
    global _BusMsg
    if _BusMsg is None:
        from robot_bus.geometry_msgs.msg.v1 import PoseWithCovariance as BusMsg

        _BusMsg = BusMsg
    return _BusMsg


def pose_with_covariance_to_bus(msg):
    BusMsg = _bus_cls()
    bus = BusMsg()
    bus.pose.CopyFrom(pose_to_bus(msg.pose))
    bus.covariance.extend(list(msg.covariance))
    return bus


def pose_with_covariance_to_ros(bus):
    from geometry_msgs.msg import PoseWithCovariance as RosMsg

    out = RosMsg()
    out.pose = pose_to_ros(bus.pose)
    _convert.check_len("geometry_msgs/PoseWithCovariance.covariance", len(bus.covariance), 36)
    out.covariance = list(bus.covariance)
    return out


class GeometryMsgsPoseWithCovarianceMapper:
    _ros_type = None

    def ros_msg_type(self):
        cls = type(self)
        if cls._ros_type is None:
            from geometry_msgs.msg import PoseWithCovariance as RosMsg

            cls._ros_type = RosMsg
        return cls._ros_type

    def ros_to_bus(self, msg) -> bytes:
        return pose_with_covariance_to_bus(msg).SerializeToString()

    def bus_to_ros(self, payload: bytes):
        BusMsg = _bus_cls()
        bus = BusMsg()
        bus.ParseFromString(payload)
        return pose_with_covariance_to_ros(bus)
