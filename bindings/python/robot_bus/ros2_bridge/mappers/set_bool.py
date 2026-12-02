"""Builtin: `std_srvs/srv/SetBool`."""

from __future__ import annotations

from robot_bus.ros2_bridge.mapper_base import ServiceMapper
from robot_bus.std_srvs.srv.v1 import SetBoolRequest, SetBoolResponse


class SetBoolServiceMapper(ServiceMapper):
    bus_req = SetBoolRequest
    bus_resp = SetBoolResponse

    def type_name(self) -> str:
        return "std_srvs/srv/SetBool"

    def ros_srv_type(self):
        from std_srvs.srv import SetBool

        return SetBool

    def ros_req_to_bus(self, req) -> SetBoolRequest:
        return SetBoolRequest(data=bool(req.data))

    def bus_req_to_ros(self, req: SetBoolRequest):
        from std_srvs.srv import SetBool

        out = SetBool.Request()
        out.data = req.data
        return out

    def ros_resp_to_bus(self, resp) -> SetBoolResponse:
        return SetBoolResponse(success=bool(resp.success), message=str(resp.message))

    def bus_resp_to_ros(self, resp: SetBoolResponse):
        from std_srvs.srv import SetBool

        out = SetBool.Response()
        out.success = resp.success
        out.message = resp.message
        return out

    def error_response(self, message: str):
        from std_srvs.srv import SetBool

        out = SetBool.Response()
        out.success = False
        out.message = message
        return out
