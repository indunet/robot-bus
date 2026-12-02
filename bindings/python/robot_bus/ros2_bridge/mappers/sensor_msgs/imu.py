"""Generated mapper for `sensor_msgs/msg/Imu`."""

from __future__ import annotations

from robot_bus.ros2_bridge.mappers import _convert
from robot_bus.ros2_bridge.mappers.std_msgs.header import header_to_bus, header_to_ros
from robot_bus.ros2_bridge.mappers.geometry_msgs.quaternion import quaternion_to_bus, quaternion_to_ros
from robot_bus.ros2_bridge.mappers.geometry_msgs.vector3 import vector3_to_bus, vector3_to_ros

_BusMsg = None


def _bus_cls():
    global _BusMsg
    if _BusMsg is None:
        from robot_bus.sensor_msgs.msg.v1 import Imu as BusMsg

        _BusMsg = BusMsg
    return _BusMsg


def imu_to_bus(msg):
    BusMsg = _bus_cls()
    bus = BusMsg()
    bus.header.CopyFrom(header_to_bus(msg.header))
    bus.orientation.CopyFrom(quaternion_to_bus(msg.orientation))
    bus.orientation_covariance.extend(list(msg.orientation_covariance))
    bus.angular_velocity.CopyFrom(vector3_to_bus(msg.angular_velocity))
    bus.angular_velocity_covariance.extend(list(msg.angular_velocity_covariance))
    bus.linear_acceleration.CopyFrom(vector3_to_bus(msg.linear_acceleration))
    bus.linear_acceleration_covariance.extend(list(msg.linear_acceleration_covariance))
    return bus


def imu_to_ros(bus):
    from sensor_msgs.msg import Imu as RosMsg

    out = RosMsg()
    out.header = header_to_ros(bus.header)
    out.orientation = quaternion_to_ros(bus.orientation)
    _convert.check_len("sensor_msgs/Imu.orientation_covariance", len(bus.orientation_covariance), 9)
    out.orientation_covariance = list(bus.orientation_covariance)
    out.angular_velocity = vector3_to_ros(bus.angular_velocity)
    _convert.check_len("sensor_msgs/Imu.angular_velocity_covariance", len(bus.angular_velocity_covariance), 9)
    out.angular_velocity_covariance = list(bus.angular_velocity_covariance)
    out.linear_acceleration = vector3_to_ros(bus.linear_acceleration)
    _convert.check_len("sensor_msgs/Imu.linear_acceleration_covariance", len(bus.linear_acceleration_covariance), 9)
    out.linear_acceleration_covariance = list(bus.linear_acceleration_covariance)
    return out


class SensorMsgsImuMapper:
    _ros_type = None

    def ros_msg_type(self):
        cls = type(self)
        if cls._ros_type is None:
            from sensor_msgs.msg import Imu as RosMsg

            cls._ros_type = RosMsg
        return cls._ros_type

    def ros_to_bus(self, msg) -> bytes:
        return imu_to_bus(msg).SerializeToString()

    def bus_to_ros(self, payload: bytes):
        BusMsg = _bus_cls()
        bus = BusMsg()
        bus.ParseFromString(payload)
        return imu_to_ros(bus)
