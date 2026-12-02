"""Builtin: `std_srvs/srv/Trigger`."""

from __future__ import annotations

from robot_bus.ros2_bridge.mapper_base import ServiceMapper
from robot_bus.std_srvs.srv.v1 import TriggerRequest, TriggerResponse


class TriggerServiceMapper(ServiceMapper):
    bus_req = TriggerRequest
    bus_resp = TriggerResponse

    def type_name(self) -> str:
        return "std_srvs/srv/Trigger"

    def ros_srv_type(self):
        from std_srvs.srv import Trigger

        return Trigger

    def ros_req_to_bus(self, _req) -> TriggerRequest:
        return TriggerRequest()

    def bus_req_to_ros(self, _req: TriggerRequest):
        from std_srvs.srv import Trigger

        return Trigger.Request()

    def ros_resp_to_bus(self, resp) -> TriggerResponse:
        return TriggerResponse(success=bool(resp.success), message=str(resp.message))

    def bus_resp_to_ros(self, resp: TriggerResponse):
        from std_srvs.srv import Trigger

        out = Trigger.Response()
        out.success = resp.success
        out.message = resp.message
        return out

    def error_response(self, message: str):
        from std_srvs.srv import Trigger

        out = Trigger.Response()
        out.success = False
        out.message = message
        return out
