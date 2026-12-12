"""Same-process inproc requires a shared Context with the embedded broker.

Run after: just python-dev
  .venv/bin/python bindings/python/tests/test_inproc_context.py
"""

from __future__ import annotations

import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import redirect_stderr
from io import StringIO
from threading import Event
from unittest import TestCase


def _inproc_binds() -> dict[str, object]:
    """Ephemeral TCP binds (`:0`), but keep inproc (tcp_only=False)."""
    return {
        "message_xsub_bind": "tcp://127.0.0.1:0",
        "message_xpub_bind": "tcp://127.0.0.1:0",
        "service_frontend_bind": "tcp://127.0.0.1:0",
        "service_backend_bind": "tcp://127.0.0.1:0",
        "action_frontend_bind": "tcp://127.0.0.1:0",
        "action_backend_bind": "tcp://127.0.0.1:0",
        "api_listen": "127.0.0.1:0",
        "tcp_only": False,
        "no_console": True,
    }


def test_inproc_pubsub_with_shared_context() -> None:
    import robot_bus

    ctx = robot_bus.Context()
    with robot_bus.RobotBusBroker.start(context=ctx, **_inproc_binds()):
        time.sleep(0.15)

        hits: list[bytes] = []
        sub = robot_bus.Node.inproc_with_context(ctx, "inproc-sub")
        assert sub.wait_for_broker(1.0)
        assert sub.connection_state == "connected"

        def on_msg(payload: bytes) -> None:
            hits.append(bytes(payload))

        sub.create_subscription("/inproc/demo", on_msg)
        # Background Rust thread (PyNode is unsendable — do not spin from a Python thread).
        sub.start()
        time.sleep(0.1)

        pub = robot_bus.Node.inproc_with_context(ctx, "inproc-pub")
        topic = pub.create_publisher("/inproc/demo")
        deadline = time.time() + 5.0
        while not hits and time.time() < deadline:
            topic.publish(b"hello-inproc")
            time.sleep(0.02)

        assert hits, "subscription callback did not fire"
        assert hits[0] == b"hello-inproc"

        sub.shutdown()
        sub.stop()
        sub.wait()


def test_inproc_action_goal_handle() -> None:
    import robot_bus

    ctx = robot_bus.Context()
    with robot_bus.RobotBusBroker.start(context=ctx, **_inproc_binds()):
        server = robot_bus.Node.inproc_with_context(ctx, "inproc-action-server")

        def on_goal(body: bytes, context) -> bytes:
            context.publish_feedback(b"step:" + body)
            return b"done:" + body

        server.create_action_server("/inproc/action", on_goal)
        server.start()
        time.sleep(0.1)

        client = robot_bus.Node.inproc_with_context(
            ctx, "inproc-action-client"
        )
        action = client.create_action_client("/inproc/action")
        feedback: list[bytes] = []
        goal = action.send_goal(
            b"move",
            feedback_callback=lambda body: feedback.append(bytes(body)),
        )

        assert goal.action_name == "/inproc/action"
        assert goal.goal_id
        assert bytes(goal.result(timeout=3.0)) == b"done:move"
        assert feedback == [b"step:move"]

        server.shutdown()
        server.stop()
        server.wait()


def test_typed_action_feedback_then_cancel() -> None:
    import robot_bus
    from google.protobuf.wrappers_pb2 import BoolValue, Int32Value, StringValue

    ctx = robot_bus.Context()
    with robot_bus.RobotBusBroker.start(context=ctx, **_inproc_binds()):
        server = robot_bus.Node.inproc_with_context(ctx, "live-server")
        client = robot_bus.Node.inproc_with_context(ctx, "live-client")
        types = dict(goal_type=Int32Value, feedback_type=StringValue, result_type=BoolValue)
        feedback_received = Event()
        stop = server.shutdown_handle()

        def on_goal(goal, context):
            context.publish_feedback(StringValue(value=f"{context.goal_id()}:{goal.value}"))
            deadline = time.monotonic() + 4.0
            while not context.cancel_requested() and time.monotonic() < deadline:
                time.sleep(0.01)
            return BoolValue(value=context.cancel_requested())

        server.create_action_server("/live", on_goal, **types)
        action = client.create_action_client("/live", **types)

        def on_feedback(message):
            if message.value == "test-goal:30":
                feedback_received.set()

        goal = action.send_goal(
            Int32Value(value=30), goal_id="test-goal", feedback_callback=on_feedback,
        )

        def cancel_after_feedback():
            try:
                assert feedback_received.wait(3.0), "expected feedback while handler was running"
                goal.cancel()
                return goal.result(timeout=3.0)
            finally:
                stop.shutdown()

        # Bound spin even if it regresses to holding the GIL and starves the workers.
        server.create_timer(7.0, stop.shutdown)
        with ThreadPoolExecutor(max_workers=1) as pool:
            result = pool.submit(cancel_after_feedback)
            server.spin()
            assert result.result().value, "handler did not observe cancellation"


def test_streaming_error_is_not_an_empty_result() -> None:
    import robot_bus
    from google.protobuf.wrappers_pb2 import BoolValue, StringValue

    ctx = robot_bus.Context()
    with robot_bus.RobotBusBroker.start(context=ctx, **_inproc_binds()):
        server = robot_bus.Node.inproc_with_context(ctx, "validation-server")
        client = robot_bus.Node.inproc_with_context(ctx, "validation-client")
        types = dict(goal_type=BoolValue, feedback_type=StringValue, result_type=BoolValue)

        def on_goal(goal, context):
            return StringValue() if goal.value else BoolValue()

        server.create_action_server("/validate", on_goal, **types)
        server.start()
        try:
            action = client.create_action_client("/validate", **types)
            assert action.send_goal(BoolValue()).result(timeout=3.0) == BoolValue()
            with redirect_stderr(StringIO()) as errors:
                with TestCase().assertRaisesRegex(RuntimeError, "action aborted"):
                    action.send_goal(BoolValue(value=True)).result(timeout=3.0)
            assert "RESULT must be BoolValue" in errors.getvalue()
        finally:
            client.shutdown()
            server.shutdown()
            server.stop()
            server.wait()


def main() -> int:
    try:
        import robot_bus
    except ImportError as err:
        raise SystemExit(f"native robot_bus is required (run: just python-dev): {err}") from err
    if robot_bus.Node is None or not hasattr(robot_bus, "Context"):
        raise SystemExit("native robot_bus is required (run: just python-dev)")

    test_inproc_pubsub_with_shared_context()
    test_inproc_action_goal_handle()
    test_typed_action_feedback_then_cancel()
    test_streaming_error_is_not_an_empty_result()
    print("ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
