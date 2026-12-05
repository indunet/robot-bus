"""Per-route health counters for the ROS↔bus topic wire (bridge totals are derived)."""

from __future__ import annotations

import logging
import threading
import time
from typing import Any, Callable, Optional

from .constants import IDLE_GRACE_S, SNAPSHOT_INTERVAL_S  # noqa: F401

LOG = logging.getLogger("robot_bus.ros2_bridge")

try:
    from google.protobuf.message import DecodeError as ProtobufDecodeError
except ImportError:  # pragma: no cover - protobuf always present in this package
    ProtobufDecodeError = ()  # type: ignore[misc, assignment]

WARN_INTERVAL_S = 1.0


def unix_ms() -> int:
    """Wall clock for snapshot display. Idle detection uses monotonic time."""
    return int(time.time() * 1000)


def mono_ms() -> int:
    return max(1, int(time.monotonic() * 1000))


def idle_duration_label(idle_after_ms: int) -> str:
    if idle_after_ms % 1000 == 0:
        return f"{idle_after_ms // 1000}s"
    return f"{idle_after_ms}ms"


def sum_drops(routes: Any) -> dict[str, int]:
    """Bridge-wide topic drops, summed from per-route health (single source of truth)."""
    total = {"convert_fail": 0, "decode_fail": 0, "publish_fail": 0}
    for health in routes:
        total["convert_fail"] += health.convert_fail
        total["decode_fail"] += health.decode_fail
        total["publish_fail"] += health.publish_fail
    return total


class RouteHealth:
    __slots__ = (
        "rx",
        "tx",
        "convert_fail",
        "decode_fail",
        "publish_fail",
        "last_rx_ms",
        "last_rx_mono_ms",
        "enabled_mono_ms",
        "idle_after_ms",
        "_now_override_ms",
        "last_warn_s",
        "idle_latched", "watch_stale", "calls", "failures", "timeouts",
        "cancelled", "rejected", "last_error", "last_status", "_lock",
    )

    def __init__(self) -> None:
        self.rx = 0
        self.tx = 0
        self.convert_fail = 0
        self.decode_fail = 0
        self.publish_fail = 0
        self.last_rx_ms = 0
        self.last_rx_mono_ms = 0
        self.enabled_mono_ms = 0
        self.idle_after_ms = int(IDLE_GRACE_S * 1000)
        self._now_override_ms = 0
        self.last_warn_s = 0.0
        self.idle_latched = False
        self.watch_stale = True
        self.calls = self.failures = self.timeouts = self.cancelled = self.rejected = 0
        self.last_error = self.last_status = ""
        self._lock = threading.Lock()

    def _mono_now(self) -> int:
        if self._now_override_ms:
            return self._now_override_ms
        return mono_ms()

    def set_idle_after_ms(self, idle_after_ms: Optional[int]) -> None:
        """``None`` turns idle watch off. A positive value is grace and stall threshold."""
        if idle_after_ms is None:
            self.idle_after_ms = 0
            return
        self.idle_after_ms = max(1, int(idle_after_ms))

    def set_enabled(self, enabled: bool) -> None:
        """Rising edge records the monotonic enable time. Falling edge starts the next grace over."""
        if not enabled:
            self.enabled_mono_ms = 0
            self.idle_latched = False
            return
        if self.enabled_mono_ms == 0:
            self.enabled_mono_ms = self._mono_now()

    def record_rx(self) -> None:
        self.rx += 1
        self.last_rx_ms = unix_ms()
        self.last_rx_mono_ms = self._mono_now()
        self.idle_latched = False

    def record_tx(self) -> None:
        self.tx += 1

    def record_convert_fail(self) -> None:
        self.convert_fail += 1

    def record_decode_fail(self) -> None:
        self.decode_fail += 1

    def record_publish_fail(self) -> None:
        self.publish_fail += 1

    def should_log_warn(self) -> bool:
        now = time.monotonic()
        if self.last_warn_s and (now - self.last_warn_s) < WARN_INTERVAL_S:
            return False
        self.last_warn_s = now
        return True

    def is_idle(self, enabled: bool) -> bool:
        if not enabled or self.idle_after_ms <= 0 or self.enabled_mono_ms == 0:
            return False
        now = self._mono_now()
        if now - self.enabled_mono_ms < self.idle_after_ms:
            return False
        last = self.last_rx_mono_ms
        return last == 0 or (self.watch_stale and now - last >= self.idle_after_ms)

    def take_idle_event(self, enabled: bool) -> bool:
        if not self.is_idle(enabled):
            self.idle_latched = False
            return False
        if self.idle_latched:
            return False
        self.idle_latched = True
        return True


    def rpc_start(self) -> None:
        with self._lock:
            self.calls += 1
            self.record_rx()

    def rpc_finish(self, status: str = "succeeded", message: str = "", log: bool = True) -> None:
        with self._lock:
            self.last_status = status
            if status == "succeeded":
                self.record_tx()
            elif status == "cancelled":
                self.cancelled += 1
            else:
                self.failures += 1
                self.timeouts += int(status == "timeout")
                self.rejected += int(status == "rejected")
            if message:
                self.last_error = message[:512]
        if log and message and self.should_log_warn():
            LOG.warning("ROS bridge RPC %s: %s", status, message)

    def rpc_snapshot(self) -> dict[str, Any]:
        with self._lock:
            return {name: getattr(self, name) for name in (
                "calls", "failures", "timeouts", "cancelled", "rejected", "last_error", "last_status"
            )}


def forward_ros_to_bus(
    topic: str,
    convert: Callable[[Any], bytes],
    publish: Callable[[bytes], Any],
    msg: Any,
    health: Optional[RouteHealth] = None,
) -> None:
    if health is not None:
        health.record_rx()
    try:
        payload = convert(msg)
    except Exception as err:  # noqa: BLE001
        if health is not None:
            health.record_convert_fail()
        if health is None or health.should_log_warn():
            LOG.warning("ros→bus %s convert: %s", topic, err)
        return
    try:
        publish(payload)
    except Exception as err:  # noqa: BLE001
        if health is not None:
            health.record_publish_fail()
        if health is None or health.should_log_warn():
            LOG.warning("ros→bus %s publish: %s", topic, err)
        return
    if health is not None:
        health.record_tx()


def forward_bus_to_ros(
    topic: str,
    convert: Callable[[bytes], Any],
    publish: Callable[[Any], Any],
    payload: bytes,
    health: Optional[RouteHealth] = None,
) -> None:
    if health is not None:
        health.record_rx()
    try:
        ros_msg = convert(payload)
    except Exception as err:  # noqa: BLE001
        if ProtobufDecodeError and isinstance(err, ProtobufDecodeError):
            if health is not None:
                health.record_decode_fail()
            if health is None or health.should_log_warn():
                LOG.warning("bus→ros %s decode: %s", topic, err)
        else:
            if health is not None:
                health.record_convert_fail()
            if health is None or health.should_log_warn():
                LOG.warning("bus→ros %s convert: %s", topic, err)
        return
    try:
        publish(ros_msg)
    except Exception as err:  # noqa: BLE001
        if health is not None:
            health.record_publish_fail()
        if health is None or health.should_log_warn():
            LOG.warning("bus→ros %s publish: %s", topic, err)
        return
    if health is not None:
        health.record_tx()
