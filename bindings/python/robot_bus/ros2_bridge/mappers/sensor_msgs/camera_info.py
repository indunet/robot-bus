"""Generated mapper for `sensor_msgs/msg/CameraInfo`."""

from __future__ import annotations

from robot_bus.ros2_bridge.mappers import _convert
from robot_bus.ros2_bridge.mappers.std_msgs.header import header_to_bus, header_to_ros
from robot_bus.ros2_bridge.mappers.sensor_msgs.region_of_interest import region_of_interest_to_bus, region_of_interest_to_ros

_BusMsg = None


def _bus_cls():
    global _BusMsg
    if _BusMsg is None:
        from robot_bus.sensor_msgs.msg.v1 import CameraInfo as BusMsg

        _BusMsg = BusMsg
    return _BusMsg


def camera_info_to_bus(msg):
    BusMsg = _bus_cls()
    bus = BusMsg()
    bus.header.CopyFrom(header_to_bus(msg.header))
    bus.height = msg.height
    bus.width = msg.width
    bus.distortion_model = str(msg.distortion_model)
    bus.d.extend(list(msg.d))
    bus.k.extend(list(msg.k))
    bus.r.extend(list(msg.r))
    bus.p.extend(list(msg.p))
    bus.binning_x = msg.binning_x
    bus.binning_y = msg.binning_y
    bus.roi.CopyFrom(region_of_interest_to_bus(msg.roi))
    return bus


def camera_info_to_ros(bus):
    from sensor_msgs.msg import CameraInfo as RosMsg

    out = RosMsg()
    out.header = header_to_ros(bus.header)
    out.height = bus.height
    out.width = bus.width
    out.distortion_model = str(bus.distortion_model)
    out.d = list(bus.d)
    _convert.check_len("sensor_msgs/CameraInfo.k", len(bus.k), 9)
    out.k = list(bus.k)
    _convert.check_len("sensor_msgs/CameraInfo.r", len(bus.r), 9)
    out.r = list(bus.r)
    _convert.check_len("sensor_msgs/CameraInfo.p", len(bus.p), 12)
    out.p = list(bus.p)
    out.binning_x = bus.binning_x
    out.binning_y = bus.binning_y
    out.roi = region_of_interest_to_ros(bus.roi)
    return out


class SensorMsgsCameraInfoMapper:
    _ros_type = None

    def ros_msg_type(self):
        cls = type(self)
        if cls._ros_type is None:
            from sensor_msgs.msg import CameraInfo as RosMsg

            cls._ros_type = RosMsg
        return cls._ros_type

    def ros_to_bus(self, msg) -> bytes:
        return camera_info_to_bus(msg).SerializeToString()

    def bus_to_ros(self, payload: bytes):
        BusMsg = _bus_cls()
        bus = BusMsg()
        bus.ParseFromString(payload)
        return camera_info_to_ros(bus)
