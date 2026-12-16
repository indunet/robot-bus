"""ROS RPC wait regressions, runnable without ROS or the native extension."""

from concurrent.futures import Future
from contextlib import ExitStack
from types import ModuleType, SimpleNamespace
import threading
import time
import unittest
from unittest.mock import Mock, patch

from robot_bus.ros2_bridge import BusQos, Direction, RosQos
from robot_bus.ros2_bridge.builder import bridge as runtime

_UNSET = object()


class RosFuture(Future):
    """Match rclpy's argument-free, non-waiting result() API."""

    def done(self):
        # rclpy tracks CANCELLED separately from FINISHED.
        return super().done() and not self.cancelled()

    def result(self):
        if not self.done():
            raise AssertionError("result() called before completion")
        return super().result(timeout=0)


class Raw:
    """Stand-in protobuf message wrapping bytes (the bridge only needs (de)serialisation)."""

    def __init__(self, data=b""):
        self.data = data

    def SerializeToString(self):
        return self.data

    def ParseFromString(self, payload):
        self.data = payload


def ready(value):
    future = RosFuture()
    future.set_result(value)
    return future


class RpcWaitTests(unittest.TestCase):
    def setUp(self):
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        for name in ("_ros_qos", "_ros_service_qos"):
            self.stack.enter_context(patch.object(runtime, name, side_effect=lambda q: q))
        self.bridge = runtime.Ros2Bridge()
        self.bridge._bus = Mock()
        self.bridge._ros_node = Mock()
        self.addCleanup(self.bridge.close)
        self.mapper = SimpleNamespace(
            type_name=lambda: "test/Rpc",
            ros_srv_type=lambda: object,
            bus_req=Raw,
            bus_resp=Raw,
            bus_goal=Raw,
            bus_feedback=Raw,
            bus_result=Raw,
            bus_req_to_ros=lambda msg: msg.data,
            ros_resp_to_bus=lambda response: Raw(response),
            error_response=lambda message: message.encode(),
            ros_action_type=lambda: SimpleNamespace(Result=lambda: b"default-result"),
            bus_goal_to_ros=lambda msg: msg.data,
            ros_result_to_bus=lambda result: Raw(result),
            ros_feedback_to_bus=lambda feedback: Raw(feedback),
        )

    def route(self, timeout):
        return dict(
            mapper=self.mapper,
            direction=Direction.BusToRos2,
            ros_service="/service",
            bus_service="/service",
            ros_action="/action",
            bus_action="/action",
            ros_qos=RosQos.default(),
            bus_qos=BusQos.stream(),
            timeout=timeout,
        )

    def service_callback(self, future, timeout=0.5):
        client = self.bridge._ros_node.create_client.return_value
        client.wait_for_service.return_value = True
        client.call_async.return_value = future
        self.bridge._wire_service(self.route(timeout))
        return self.bridge._bus.create_service.call_args.args[1]

    @staticmethod
    def action_context():
        ctx = Mock()
        ctx.cancel_requested.return_value = False
        return ctx

    def action_callback(self, goal_future, timeout=0.5, result_timeout=_UNSET):
        action = ModuleType("rclpy.action")
        action.ActionClient = Mock()
        action.ActionServer = Mock()
        action.CancelResponse = Mock()
        action.GoalResponse = Mock()
        self.stack.enter_context(patch.dict("sys.modules", {"rclpy.action": action}))
        client = action.ActionClient.return_value
        client.server_is_ready.return_value = True
        client.send_goal_async.return_value = goal_future
        route = self.route(timeout)
        route["accept_timeout"] = timeout
        route["result_timeout"] = timeout if result_timeout is _UNSET else result_timeout
        self.bridge._wire_action(route)
        return self.bridge._bus.create_action_server.call_args.args[1], client

    def complete_later(self, future, value):
        timer = threading.Timer(0.02, future.set_result, args=(value,))
        timer.start()
        self.addCleanup(timer.join)

    def test_service_mapper_base_defaults_to_no_error_response(self):
        from robot_bus.ros2_bridge import ServiceMapper

        class Concrete(ServiceMapper):
            bus_req = bus_resp = Raw

            def type_name(self):
                return "test/Rpc"

            def ros_srv_type(self):
                return object

            ros_req_to_bus = bus_req_to_ros = ros_resp_to_bus = bus_resp_to_ros = (
                lambda self, x: x
            )

        self.assertIsNone(Concrete().error_response("boom"))
        with self.assertRaises(TypeError):
            ServiceMapper()

    def test_wait_ready_with_zero_timeout(self):
        self.assertEqual(runtime._wait_ros_future(ready(b"ready"), 0), b"ready")

    def test_wait_pending_future_times_out(self):
        with self.assertRaises(TimeoutError):
            runtime._wait_ros_future(RosFuture(), 0.01)

    def test_wait_propagates_future_exception(self):
        future = RosFuture()
        future.set_exception(ValueError("ROS response failed"))
        with self.assertRaisesRegex(ValueError, "ROS response failed"):
            runtime._wait_ros_future(future, 0.5)

    def test_wait_cancelled_future(self):
        future = RosFuture()
        future.cancel()
        with self.assertRaisesRegex(RuntimeError, "ROS future cancelled"):
            runtime._wait_ros_future(future, 0.5)

    def test_service_already_ready(self):
        callback = self.service_callback(ready(b"response"))
        self.assertEqual(callback(b"request"), b"response")

    def test_service_waits_for_response(self):
        future = RosFuture()
        callback = self.service_callback(future)
        self.complete_later(future, b"response")
        self.assertEqual(callback(b"request"), b"response")

    def test_service_timeout(self):
        future = RosFuture()
        callback = self.service_callback(future, timeout=0.01)
        self.assertTrue(callback(b"request").startswith(b"RPC_TIMEOUT\0"))
        stats = self.bridge._console_routes[-1]["health"].rpc_snapshot()
        self.assertEqual((stats["calls"], stats["failures"], stats["timeouts"]), (1, 1, 1))
        self.assertFalse(future.done())

    def ros_to_bus_callback(self, call_error, **mapper_overrides):
        """Wire a ROS-side proxy service whose bus call raises ``call_error``."""
        mapper = SimpleNamespace(
            type_name=lambda: "test/Rpc",
            ros_srv_type=lambda: object,
            bus_resp=Raw,
            ros_req_to_bus=lambda request: Raw(b"req"),
            bus_resp_to_ros=lambda msg: msg.data,
            **mapper_overrides,
        )
        route = dict(self.route(0.5), mapper=mapper, direction=Direction.Ros2ToBus)
        self.bridge._bus.create_client.return_value.call.side_effect = call_error
        srv = self.bridge._ros_node.create_service.return_value
        srv.send_response = inner = Mock()  # what rclpy would send through
        self.bridge._wire_service(route)
        callback = self.bridge._ros_node.create_service.call_args.args[2]
        return callback, srv, inner

    def test_ros_service_failure_without_error_response_sends_no_reply(self):
        callback, srv, _ = self.ros_to_bus_callback(RuntimeError("bus down"))
        with self.assertLogs("robot_bus.ros2_bridge", "ERROR") as logs:
            result = callback(object(), SimpleNamespace(sum=0))
        self.assertIs(result, runtime._NO_REPLY)
        self.assertIn("/service", logs.output[0])
        self.assertIn("bus down", logs.output[0])
        self.assertIn("no reply", logs.output[0])
        stats = self.bridge._console_routes[-1]["health"].rpc_snapshot()
        self.assertEqual((stats["calls"], stats["failures"]), (1, 1))

    def test_no_reply_marker_is_never_sent_to_ros(self):
        # Wrapper is installed on the real service object by _wire_service.
        callback, wired, inner = self.ros_to_bus_callback(RuntimeError("bus down"))
        self.assertIsNot(wired.send_response, inner)
        wired.send_response(runtime._NO_REPLY, "hdr")
        inner.assert_not_called()
        wired.send_response("real", "hdr")
        inner.assert_called_once_with("real", "hdr")

    def test_ros_service_failure_uses_error_response_when_present(self):
        class Resp:  # rclpy-style response message
            def __init__(self, success=True, message=""):
                self.success, self.message = success, message

        callback, _, _ = self.ros_to_bus_callback(
            TimeoutError("timed out"),
            error_response=lambda message: Resp(False, message),
        )
        with self.assertLogs("robot_bus.ros2_bridge", "WARNING"):
            result = callback(object(), Resp())
        self.assertFalse(result.success)
        self.assertIn("timed out", result.message)

    def test_broken_error_response_falls_back_to_no_reply(self):
        def broken(_message):
            raise ValueError("cannot build response")

        callback, _, _ = self.ros_to_bus_callback(RuntimeError("bus down"), error_response=broken)
        with self.assertLogs("robot_bus.ros2_bridge", "ERROR"):
            self.assertIs(callback(object(), SimpleNamespace()), runtime._NO_REPLY)

    def test_ros_service_failure_logs_are_rate_limited(self):
        callback, _, _ = self.ros_to_bus_callback(RuntimeError("bus down"))
        with self.assertLogs("robot_bus.ros2_bridge", "ERROR") as logs:
            for _ in range(5):
                callback(object(), SimpleNamespace())
        self.assertEqual(len(logs.output), 1)
        stats = self.bridge._console_routes[-1]["health"].rpc_snapshot()
        self.assertEqual(stats["failures"], 5)

    def test_ros_service_success_still_replies(self):
        callback, _, _ = self.ros_to_bus_callback(None)
        self.bridge._bus.create_client.return_value.call.side_effect = None
        self.bridge._bus.create_client.return_value.call.return_value = b"ok"
        self.assertEqual(callback(object(), SimpleNamespace(data=b"")), b"ok")

    def test_action_already_ready(self):
        handle = Mock()
        handle.get_result_async.return_value = ready(SimpleNamespace(status=4, result=b"result"))
        callback, client = self.action_callback(ready(handle))
        ctx = Mock()
        ctx.cancel_requested.return_value = False
        self.assertEqual(callback(b"goal", ctx), b"result")
        client.send_goal_async.assert_called_once()

    def test_action_waits_for_goal_acceptance_and_result(self):
        goal_future = RosFuture()
        result_future = RosFuture()
        handle = Mock()

        def get_result():
            self.complete_later(result_future, SimpleNamespace(status=4, result=b"result"))
            return result_future

        handle.get_result_async.side_effect = get_result
        callback, client = self.action_callback(goal_future)
        self.complete_later(goal_future, handle)
        ctx = Mock()
        ctx.cancel_requested.return_value = False
        self.assertEqual(callback(b"goal", ctx), b"result")
        feedback = client.send_goal_async.call_args.kwargs["feedback_callback"]
        feedback(SimpleNamespace(feedback=b"feedback"))
        ctx.publish_feedback.assert_called_once_with(b"feedback")

    def test_action_late_acceptance_cancelled_once(self):
        future = RosFuture()
        callback, _ = self.action_callback(future, timeout=0.01)
        ctx = Mock()
        ctx.cancel_requested.return_value = False
        self.assertTrue(callback(b"goal", ctx).startswith(b"RPC_TIMEOUT\0"))
        handle = Mock(accepted=True)
        future.set_result(handle)
        handle.cancel_goal_async.assert_called_once()
        handle.get_result_async.assert_not_called()

    def test_action_cancel_before_dispatch(self):
        callback, client = self.action_callback(RosFuture())
        ctx = Mock()
        ctx.cancel_requested.return_value = True
        self.assertTrue(callback(b"goal", ctx).startswith(b"CANCELLED\0"))
        client.send_goal_async.assert_not_called()

    def test_action_cancel_during_acceptance(self):
        future = RosFuture()
        callback, _ = self.action_callback(future)
        ctx = self.action_context()
        ctx.cancel_requested.side_effect = [False, False, True]
        self.assertTrue(callback(b"goal", ctx).startswith(b"CANCELLED\0"))
        handle = Mock(accepted=True)
        future.set_result(handle)
        handle.cancel_goal_async.assert_called_once()

    def test_action_goal_acceptance_timeout(self):
        callback, _ = self.action_callback(RosFuture(), timeout=0.01)
        self.assertTrue(callback(b"goal", self.action_context()).startswith(b"RPC_TIMEOUT\0"))

    def test_action_result_timeout(self):
        handle = Mock()
        handle.get_result_async.return_value = RosFuture()
        callback, _ = self.action_callback(ready(handle), timeout=0.01)
        ctx = Mock()
        ctx.cancel_requested.return_value = False
        self.assertTrue(callback(b"goal", ctx).startswith(b"RPC_TIMEOUT\0"))
        handle.cancel_goal_async.assert_called_once()

    def test_action_result_is_not_capped_by_accept_timeout(self):
        result_future = RosFuture()
        handle = Mock(accepted=True)
        handle.get_result_async.return_value = result_future
        callback, _ = self.action_callback(ready(handle), timeout=0.05, result_timeout=None)
        timer = threading.Timer(
            0.12, result_future.set_result, args=(SimpleNamespace(status=4, result=b"late"),)
        )
        timer.start()
        self.addCleanup(timer.join)
        ctx = Mock()
        ctx.cancel_requested.return_value = False
        self.assertEqual(callback(b"goal", ctx), b"late")
        handle.cancel_goal_async.assert_not_called()

    def test_action_server_and_accept_share_one_budget(self):
        callback, client = self.action_callback(RosFuture(), timeout=0.08, result_timeout=None)

        def slow_server():
            time.sleep(0.06)
            return True

        client.server_is_ready.side_effect = slow_server
        started = time.monotonic()
        body = callback(b"goal", self.action_context())
        elapsed = time.monotonic() - started
        self.assertTrue(body.startswith(b"RPC_TIMEOUT\0"))
        # A fresh timeout for acceptance would add another 0.08s after the server wait.
        self.assertLess(elapsed, 0.12)

    def test_action_forwards_cancel_while_waiting(self):
        result_future = RosFuture()
        handle = Mock()
        handle.get_result_async.return_value = result_future
        handle.cancel_goal_async.side_effect = lambda: result_future.set_result(
            SimpleNamespace(status=5, result=b"cancelled-result")
        )
        callback, _ = self.action_callback(ready(handle))
        ctx = Mock()
        ctx.cancel_requested.side_effect = [False, False, True]
        self.assertTrue(callback(b"goal", ctx).startswith(b"CANCELLED\0"))
        handle.cancel_goal_async.assert_called_once()

    def test_action_rejected_without_requesting_result(self):
        handle = Mock(accepted=False)
        callback, _ = self.action_callback(ready(handle))
        self.assertTrue(callback(b"goal", self.action_context()).startswith(b"ACTION_REJECTED\0"))
        handle.get_result_async.assert_not_called()
        stats = self.bridge._console_routes[-1]["health"].rpc_snapshot()
        self.assertEqual((stats["calls"], stats["rejected"], stats["failures"]), (1, 1, 1))

    def test_action_terminal_statuses_are_not_success_payloads(self):
        for status, prefix in [(5, b"CANCELLED\0"), (6, b"ACTION_ABORTED\0"), (0, b"RPC_FAILED\0")]:
            with self.subTest(status=status):
                handle = Mock(accepted=True)
                handle.get_result_async.return_value = ready(SimpleNamespace(status=status, result=b"payload"))
                callback, _ = self.action_callback(ready(handle))
                self.assertTrue(callback(b"goal", self.action_context()).startswith(prefix))
                health = self.bridge._console_routes[-1]["health"]
                self.assertEqual(health.tx, 0)
                self.assertEqual(health.calls, 1)

    def test_bus_cancelled_error_is_not_a_generic_failure(self):
        self.assertEqual(runtime._failure_status(RuntimeError("cancelled 'navigate'")), "cancelled")
        self.assertEqual(runtime._failure_status(RuntimeError("wait_result: cancelled 'ROS action'")), "cancelled")
        self.assertEqual(runtime._failure_status(RuntimeError("action aborted: stopped")), "aborted")
        self.assertEqual(runtime._failure_status(runtime._RpcFailure("rejected", "not accepted")), "rejected")

    def test_service_exception_is_reported_and_counted(self):
        future = RosFuture()
        future.set_exception(ValueError("broken response"))
        callback = self.service_callback(future)
        self.assertEqual(callback(b"request"), b"RPC_FAILED\0broken response")
        health = self.bridge._console_routes[-1]["health"]
        self.assertEqual((health.failures, health.timeouts, health.last_error), (1, 0, "broken response"))

    def test_snapshot_reports_rpc_outcomes(self):
        callback = self.service_callback(ready(b"response"))
        callback(b"request")
        self.bridge._bridges_pub = Mock()
        self.bridge._publish_observe()
        from robot_bus.robot_bus_interfaces.msg.v1 import BridgeSnapshot
        snap = BridgeSnapshot()
        snap.ParseFromString(self.bridge._bridges_pub.publish.call_args.args[0])
        self.assertEqual((snap.routes[0].calls, snap.routes[0].tx), (1, 1))
        self.assertEqual(snap.routes[0].last_status, "succeeded")

    def test_stream_stall_recovery_and_second_stall(self):
        from robot_bus.ros2_bridge.builder.drop_stats import RouteHealth
        health = RouteHealth()
        grace = health.idle_after_ms
        health._now_override_ms = 1_000
        health.set_enabled(True)
        health.record_rx()
        health._now_override_ms = 1_000 + grace
        self.assertTrue(health.take_idle_event(True))
        self.assertFalse(health.take_idle_event(True))
        health.record_rx()
        self.assertFalse(health.is_idle(True))
        health._now_override_ms = 1_000 + grace + grace
        self.assertTrue(health.take_idle_event(True))
        self.assertFalse(health.is_idle(False))

    def test_latched_topic_is_quiet_after_first_sample(self):
        from robot_bus.ros2_bridge.builder.drop_stats import RouteHealth
        health = RouteHealth()
        grace = health.idle_after_ms
        health.watch_stale = False
        health._now_override_ms = 20_000
        health.set_enabled(True)
        health._now_override_ms = 20_000 + grace
        self.assertTrue(health.is_idle(True))
        health.record_rx()
        health.last_rx_ms = 1
        health._now_override_ms = 20_000 + grace + grace
        self.assertFalse(health.is_idle(True))


if __name__ == "__main__":
    unittest.main()
