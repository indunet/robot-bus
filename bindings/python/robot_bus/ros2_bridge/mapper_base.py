"""Explicit interfaces for custom service / action mappers.

The bus side is described by protobuf message classes (``bus_req`` / ``bus_resp`` for
services, ``bus_goal`` / ``bus_feedback`` / ``bus_result`` for actions); the bridge owns
the byte encoding, so a mapper is pure ROS <-> protobuf conversion and never touches
``bytes``.
"""

from __future__ import annotations

from abc import ABC, abstractmethod
from typing import Any, Optional


class ServiceMapper(ABC):
    """ROS service <-> bus service codec."""

    #: protobuf class of the bus request / response
    bus_req: type
    bus_resp: type

    @abstractmethod
    def type_name(self) -> str: ...

    @abstractmethod
    def ros_srv_type(self) -> Any: ...

    @abstractmethod
    def ros_req_to_bus(self, req: Any) -> Any: ...

    @abstractmethod
    def bus_req_to_ros(self, req: Any) -> Any: ...

    @abstractmethod
    def ros_resp_to_bus(self, resp: Any) -> Any: ...

    @abstractmethod
    def bus_resp_to_ros(self, resp: Any) -> Any: ...

    def error_response(self, message: str) -> Optional[Any]:
        """ROS response to send when bridging a ROS client's call fails.

        ROS services have no error channel, so the default is ``None``: no reply is
        sent and the ROS caller times out, instead of reading a default-valued
        response as a real result. Return a response when its type can express
        failure (for example ``success = False``).
        """
        return None


class ActionMapper(ABC):
    """ROS action <-> bus action codec."""

    #: protobuf class of the bus goal / feedback / result
    bus_goal: type
    bus_feedback: type
    bus_result: type

    @abstractmethod
    def type_name(self) -> str: ...

    @abstractmethod
    def ros_action_type(self) -> Any: ...

    @abstractmethod
    def ros_goal_to_bus(self, goal: Any) -> Any: ...

    @abstractmethod
    def bus_goal_to_ros(self, goal: Any) -> Any: ...

    @abstractmethod
    def ros_feedback_to_bus(self, feedback: Any) -> Any: ...

    @abstractmethod
    def bus_feedback_to_ros(self, feedback: Any) -> Any: ...

    @abstractmethod
    def ros_result_to_bus(self, result: Any) -> Any: ...

    @abstractmethod
    def bus_result_to_ros(self, result: Any) -> Any: ...
