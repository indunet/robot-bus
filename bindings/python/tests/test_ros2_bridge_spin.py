"""Spin-loop and lazy-fallback regressions, runnable without ROS or the native extension."""

import threading
import time
import unittest
from unittest.mock import Mock, patch

from robot_bus.ros2_bridge.builder.client_pool import ClientPool

from robot_bus.ros2_bridge.builder import bridge as runtime
from robot_bus.ros2_bridge.builder.config import (
    CONSOLE_DETECT_TIMEOUT,
    CONSOLE_LOSS_TIMEOUT,
    LAZY_UNSUBSCRIBE_DELAY,
    DemandTracker,
    hold_lazy_subscription,
    should_enable_ros_subscription,
)


class SpinTests(unittest.TestCase):
    def make_bridge(self):
        bridge = runtime.Ros2Bridge()
        bridge._ros_node = Mock()
        self.addCleanup(bridge.close)
        return bridge

    def test_nothing_registered_does_not_busy_loop(self):
        bridge = self.make_bridge()
        bridge._bus = Mock()
        bridge._bus.spin_once.side_effect = RuntimeError(
            "nothing registered; connect_subscriber, register worker, or create_timer first"
        )
        started = time.monotonic()
        for _ in range(5):
            bridge.spin_once(0.01)
        elapsed = time.monotonic() - started
        # Every call must wait roughly one poll interval instead of returning at once.
        self.assertGreaterEqual(elapsed, 0.04)
        self.assertEqual(bridge._bus.spin_once.call_count, 5)

    def test_other_bus_errors_are_not_swallowed(self):
        bridge = self.make_bridge()
        bridge._bus = Mock()
        bridge._bus.spin_once.side_effect = RuntimeError("socket closed")
        with self.assertRaisesRegex(RuntimeError, "socket closed"):
            bridge.spin_once(0.01)


class LazyFallbackTests(unittest.TestCase):
    def test_policy_table(self):
        self.assertTrue(should_enable_ros_subscription(False, None, 0))
        # Unknown console state: stay off until we know.
        self.assertFalse(should_enable_ros_subscription(True, None, 0))
        # No console at all: behave like an eager route.
        self.assertTrue(should_enable_ros_subscription(True, False, 0))
        # Console is live: follow subscriber demand.
        self.assertFalse(should_enable_ros_subscription(True, True, 0))
        self.assertTrue(should_enable_ros_subscription(True, True, 2))

    def test_lazy_route_becomes_eager_without_console(self):
        bridge = runtime.Ros2Bridge()
        bridge._ros_node = Mock()
        self.addCleanup(bridge.close)
        created = []
        bridge._lazy_routes["/bus/cam"] = {
            "sub": None,
            "create": lambda: created.append(1) or object(),
        }
        bridge._first_spin_at = time.monotonic()
        bridge._apply_lazy()
        self.assertEqual(created, [], "must wait for the console before subscribing")
        self.assertFalse(bridge.has_ros_subscription("/bus/cam"))

        with patch.object(
            runtime.time, "monotonic", return_value=bridge._first_spin_at + CONSOLE_DETECT_TIMEOUT + 0.1
        ):
            bridge._apply_lazy()
        self.assertEqual(created, [1])
        self.assertTrue(bridge.has_ros_subscription("/bus/cam"))
        self.assertFalse(bridge._demand.console_live)


class DemandTrackerTests(unittest.TestCase):
    def test_stale_snapshot_does_not_overwrite_a_newer_count(self):
        demand = DemandTracker()
        demand.apply_count("/cam", 1, 5, 0.0)
        demand.apply_snapshot({"/cam": 0}, 4, 0.0)
        self.assertEqual(demand.subscribers("/cam"), 1)
        self.assertTrue(demand.console_live)

    def test_snapshot_drops_topics_that_disappeared(self):
        demand = DemandTracker()
        demand.apply_snapshot({"/a": 1, "/b": 2}, 1, 0.0)
        demand.apply_snapshot({"/a": 1}, 2, 0.0)
        self.assertEqual(demand.subscribers("/a"), 1)
        self.assertEqual(demand.subscribers("/b"), 0)

    def test_new_broker_snapshot_replaces_counts_before_silence_timeout(self):
        demand = DemandTracker()
        demand.apply_snapshot({"/old": 1}, 90, 0.0, "A", ["/old/"])
        demand.apply_snapshot({}, 1, 1.0, "B", ["/cam/", "/imu"])
        demand.apply_count("/old", 3, 91, 1.1, "A")
        demand.apply_snapshot({"/old": 2}, 92, 1.2, "A", [])
        self.assertEqual(demand.subscribers("/old"), 0)
        self.assertEqual(demand.subscribers("/old/image"), 0)
        self.assertEqual(demand.subscribers("/cam/image"), 1)
        self.assertEqual(demand.subscribers("/imu"), 1)
        self.assertEqual(demand.subscribers("/imu2"), 0)

    def test_silence_falls_back_and_accepts_a_smaller_revision(self):
        demand = DemandTracker()
        demand.apply_count("/a", 1, 10, 0.0)
        demand.tick(CONSOLE_LOSS_TIMEOUT - 0.01)
        self.assertTrue(demand.console_live)
        demand.tick(CONSOLE_LOSS_TIMEOUT)
        self.assertFalse(demand.console_live)
        self.assertEqual(demand.subscribers("/a"), 0)
        demand.apply_snapshot({"/b": 2}, 1, CONSOLE_LOSS_TIMEOUT + 0.01)
        self.assertTrue(demand.console_live)
        self.assertEqual(demand.subscribers("/b"), 2)

    def test_zero_holds_then_drops_and_a_return_cancels(self):
        self.assertEqual(
            hold_lazy_subscription(False, True, None, 10.0, LAZY_UNSUBSCRIBE_DELAY),
            (True, 10.0),
        )
        self.assertEqual(
            hold_lazy_subscription(
                False, True, 10.0, 10.0 + LAZY_UNSUBSCRIBE_DELAY - 0.01, LAZY_UNSUBSCRIBE_DELAY
            ),
            (True, 10.0),
        )
        self.assertEqual(
            hold_lazy_subscription(
                False, True, 10.0, 10.0 + LAZY_UNSUBSCRIBE_DELAY, LAZY_UNSUBSCRIBE_DELAY
            ),
            (False, None),
        )
        self.assertEqual(
            hold_lazy_subscription(True, True, 10.0, 11.0, LAZY_UNSUBSCRIBE_DELAY),
            (True, None),
        )

    def test_apply_lazy_holds_a_zero_count(self):
        bridge = runtime.Ros2Bridge()
        bridge._ros_node = Mock()
        self.addCleanup(bridge.close)
        sub = object()
        bridge._lazy_routes["/bus/cam"] = {"sub": sub, "create": Mock(), "zero_since": None}
        bridge._demand.console_live = True
        bridge._demand.counts["/bus/cam"] = 0
        bridge._first_spin_at = 0.0
        with patch.object(runtime.time, "monotonic", return_value=1000.0):
            bridge._apply_lazy()
        self.assertIs(bridge._lazy_routes["/bus/cam"]["sub"], sub)
        bridge._ros_node.destroy_subscription.assert_not_called()
        with patch.object(runtime.time, "monotonic", return_value=1000.0 + LAZY_UNSUBSCRIBE_DELAY):
            bridge._apply_lazy()
        self.assertIsNone(bridge._lazy_routes["/bus/cam"]["sub"])
        bridge._ros_node.destroy_subscription.assert_called_once_with(sub)


class ClientPoolTests(unittest.TestCase):
    def test_calls_run_in_parallel_up_to_pool_size(self):
        pool = ClientPool.create(object, 3)
        self.assertEqual(len(pool), 3)
        inside = []
        peak = [0]
        guard = threading.Lock()
        barrier = threading.Barrier(3)

        def call():
            with pool.acquire(2.0) as client:
                with guard:
                    inside.append(client)
                    peak[0] = max(peak[0], len(inside))
                barrier.wait(timeout=2.0)  # only passes if all 3 hold a client at once
                with guard:
                    inside.remove(client)

        threads = [threading.Thread(target=call) for _ in range(3)]
        for t in threads:
            t.start()
        for t in threads:
            t.join(3.0)
        self.assertEqual(peak[0], 3)

    def test_waiting_for_a_free_client_times_out_and_recovers(self):
        pool = ClientPool.create(object, 1)
        with pool.acquire(0.1):
            started = time.monotonic()
            with self.assertRaises(TimeoutError):
                with pool.acquire(0.05):
                    pass
            self.assertLess(time.monotonic() - started, 0.5)
        with pool.acquire(0.1):  # returned after the first block
            pass

    def test_client_returned_when_call_raises(self):
        pool = ClientPool.create(object, 1)
        with self.assertRaises(RuntimeError):
            with pool.acquire(0.1):
                raise RuntimeError("bus call failed")
        with pool.acquire(0.1):
            pass


if __name__ == "__main__":
    unittest.main()
