"""Generated mapper for `geometry_msgs/msg/AccelWithCovariance`."""

from __future__ import annotations

from robot_bus.ros2_bridge.mappers import _convert
from robot_bus.ros2_bridge.mappers.geometry_msgs.accel import accel_to_bus, accel_to_ros

_BusMsg = None


def _bus_cls():
    global _BusMsg
    if _BusMsg is None:
        from robot_bus.geometry_msgs.msg.v1 import AccelWithCovariance as BusMsg

        _BusMsg = BusMsg
    return _BusMsg


def accel_with_covariance_to_bus(msg):
    BusMsg = _bus_cls()
    bus = BusMsg()
    bus.accel.CopyFrom(accel_to_bus(msg.accel))
    bus.covariance.extend(list(msg.covariance))
    return bus


def accel_with_covariance_to_ros(bus):
    from geometry_msgs.msg import AccelWithCovariance as RosMsg

    out = RosMsg()
    out.accel = accel_to_ros(bus.accel)
    _convert.check_len("geometry_msgs/AccelWithCovariance.covariance", len(bus.covariance), 36)
    out.covariance = list(bus.covariance)
    return out


class GeometryMsgsAccelWithCovarianceMapper:
    _ros_type = None

    def ros_msg_type(self):
        cls = type(self)
        if cls._ros_type is None:
            from geometry_msgs.msg import AccelWithCovariance as RosMsg

            cls._ros_type = RosMsg
        return cls._ros_type

    def ros_to_bus(self, msg) -> bytes:
        return accel_with_covariance_to_bus(msg).SerializeToString()

    def bus_to_ros(self, payload: bytes):
        BusMsg = _bus_cls()
        bus = BusMsg()
        bus.ParseFromString(payload)
        return accel_with_covariance_to_ros(bus)
