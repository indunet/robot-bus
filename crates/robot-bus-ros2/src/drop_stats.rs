//! Per-route health counters (console snapshots / idle) and the derived bridge-wide drops.

use robot_bus::errors::BusError;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::constants::IDLE_GRACE;

/// Bridge-wide topic drops (convert / decode / publish), derived from [`RouteHealth`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DropStatsSnapshot {
    pub convert_fail: u64,
    pub decode_fail: u64,
    pub publish_fail: u64,
}

impl DropStatsSnapshot {
    /// Sum of the topic drop counters of several routes (the bridge-wide totals are
    /// derived from per-route health, there is no second set of counters to keep in sync).
    pub fn sum<'a>(routes: impl IntoIterator<Item = &'a RouteHealth>) -> Self {
        routes.into_iter().fold(Self::default(), |acc, r| Self {
            convert_fail: acc.convert_fail + r.convert_fail(),
            decode_fail: acc.decode_fail + r.decode_fail(),
            publish_fail: acc.publish_fail + r.publish_fail(),
        })
    }
}

/// Unix epoch milliseconds (best-effort; 0 if the clock is before the epoch).
/// Display only. Idle detection uses [`mono_ms`].
pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Milliseconds since a process-local [`Instant`]. Never goes backwards when the wall clock jumps.
pub fn mono_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let elapsed = EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64;
    elapsed.max(1)
}

/// `15s` or `500ms`, matching the idle warning text.
pub fn idle_duration_label(idle_after: Duration) -> String {
    let ms = idle_after.as_millis();
    if ms % 1000 == 0 {
        format!("{}s", ms / 1000)
    } else {
        format!("{ms}ms")
    }
}

const WARN_INTERVAL_MS: u64 = 1000;

/// Per-route counters captured in forward closures (no HashMap lookup).
#[derive(Debug, Default)]
pub struct RouteHealth {
    rx: AtomicU64,
    tx: AtomicU64,
    convert_fail: AtomicU64,
    decode_fail: AtomicU64,
    publish_fail: AtomicU64,
    /// Wall clock, for the console snapshot only.
    last_rx_ms: AtomicU64,
    /// Monotonic receive time. 0 means this enable episode has not received a sample.
    last_rx_mono_ms: AtomicU64,
    /// Monotonic time the route last became enabled. 0 means currently disabled.
    enabled_mono_ms: AtomicU64,
    /// Silence threshold and post-enable grace. 0 disables idle watch.
    idle_after_ms: AtomicU64,
    last_warn_ms: AtomicU64,
    idle_latched: AtomicBool,
    /// Transient-local: after the first sample, do not warn about a stall.
    pub(crate) latched: AtomicBool,
    /// Test clock. 0 uses [`mono_ms`].
    #[cfg(test)]
    now_ms_override: AtomicU64,
    rpc: Mutex<RpcStats>,
}

#[derive(Debug, Default, Clone)]
pub struct RpcStats {
    pub calls: u64,
    pub failures: u64,
    pub timeouts: u64,
    pub cancelled: u64,
    pub rejected: u64,
    pub last_error: String,
    pub last_status: String,
}

impl RouteHealth {
    pub fn new() -> Self {
        Self {
            idle_after_ms: AtomicU64::new(IDLE_GRACE.as_millis() as u64),
            ..Self::default()
        }
    }

    /// `None` turns idle watch off. A positive duration is both the post-enable grace and the stall threshold.
    pub fn set_idle_after(&self, after: Option<Duration>) {
        let ms = match after {
            None => 0,
            Some(after) => after.as_millis().max(1) as u64,
        };
        self.idle_after_ms.store(ms, Ordering::Relaxed);
    }

    pub fn idle_after(&self) -> Option<Duration> {
        let ms = self.idle_after_ms.load(Ordering::Relaxed);
        if ms == 0 {
            None
        } else {
            Some(Duration::from_millis(ms))
        }
    }

    /// Rising edge records the monotonic enable time and clears the idle latch.
    /// A falling edge forgets that time so the next enable starts a new grace.
    pub fn set_enabled(&self, enabled: bool) {
        if !enabled {
            self.enabled_mono_ms.store(0, Ordering::Relaxed);
            self.idle_latched.store(false, Ordering::Relaxed);
            return;
        }
        let now = self.mono_now();
        let _ = self
            .enabled_mono_ms
            .compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
    }

    pub fn record_rx(&self) {
        self.rx.fetch_add(1, Ordering::Relaxed);
        self.last_rx_ms.store(unix_ms(), Ordering::Relaxed);
        self.last_rx_mono_ms.store(self.mono_now(), Ordering::Relaxed);
        self.idle_latched.store(false, Ordering::Relaxed);
    }

    fn mono_now(&self) -> u64 {
        #[cfg(test)]
        {
            let over = self.now_ms_override.load(Ordering::Relaxed);
            if over != 0 {
                return over;
            }
        }
        mono_ms()
    }

    #[cfg(test)]
    pub(crate) fn set_mono_for_test(&self, now_ms: u64) {
        self.now_ms_override.store(now_ms, Ordering::Relaxed);
    }

    pub fn record_tx(&self) {
        self.tx.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_convert_fail(&self) {
        self.convert_fail.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_decode_fail(&self) {
        self.decode_fail.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_publish_fail(&self) {
        self.publish_fail.fetch_add(1, Ordering::Relaxed);
    }

    /// First failure always logs; then at most once per second per route.
    pub fn should_log_warn(&self) -> bool {
        let now = unix_ms();
        let prev = self.last_warn_ms.load(Ordering::Relaxed);
        if prev != 0 && now.saturating_sub(prev) < WARN_INTERVAL_MS {
            return false;
        }
        self.last_warn_ms.store(now, Ordering::Relaxed);
        true
    }

    pub fn rx(&self) -> u64 {
        self.rx.load(Ordering::Relaxed)
    }

    pub fn tx(&self) -> u64 {
        self.tx.load(Ordering::Relaxed)
    }

    pub fn convert_fail(&self) -> u64 {
        self.convert_fail.load(Ordering::Relaxed)
    }

    pub fn decode_fail(&self) -> u64 {
        self.decode_fail.load(Ordering::Relaxed)
    }

    pub fn publish_fail(&self) -> u64 {
        self.publish_fail.load(Ordering::Relaxed)
    }

    pub fn last_rx_ms(&self) -> u64 {
        self.last_rx_ms.load(Ordering::Relaxed)
    }

    pub fn rpc_start(&self) {
        self.rpc.lock().unwrap_or_else(|e| e.into_inner()).calls += 1;
        self.record_rx();
    }

    pub fn rpc_finish(&self, error: Option<&BusError>) {
        self.rpc_finish_with(error, true);
    }

    /// Like [`Self::rpc_finish`]; `log = false` lets the caller log a richer message itself.
    pub fn rpc_finish_with(&self, error: Option<&BusError>, log: bool) {
        let mut stats = self.rpc.lock().unwrap_or_else(|e| e.into_inner());
        let status = match error {
            None => {
                self.record_tx();
                "succeeded"
            }
            Some(BusError::Cancelled { .. }) => {
                stats.cancelled += 1;
                "cancelled"
            }
            Some(err) => {
                stats.failures += 1;
                match err {
                    BusError::Timeout(_) => {
                        stats.timeouts += 1;
                        "timeout"
                    }
                    BusError::ActionRejected(_) => {
                        stats.rejected += 1;
                        "rejected"
                    }
                    BusError::ActionAborted(_) => "aborted",
                    _ => "failed",
                }
            }
        };
        stats.last_status = status.into();
        if let Some(error) = error {
            stats.last_error = error.to_string().chars().take(512).collect();
            if log && self.should_log_warn() {
                log::warn!("ROS bridge RPC {status}: {error}");
            }
        }
    }

    pub fn rpc_snapshot(&self) -> RpcStats {
        self.rpc.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Idle when the route is enabled, its own grace since enable has elapsed, and
    /// either nothing has arrived since that enable or the last sample is older than
    /// the route threshold. Wall-clock `last_rx_ms` is not consulted.
    pub fn is_idle(&self, enabled: bool) -> bool {
        if !enabled {
            return false;
        }
        let threshold = self.idle_after_ms.load(Ordering::Relaxed);
        if threshold == 0 {
            return false;
        }
        let enabled_at = self.enabled_mono_ms.load(Ordering::Relaxed);
        if enabled_at == 0 {
            return false;
        }
        let now = self.mono_now();
        if now.saturating_sub(enabled_at) < threshold {
            return false;
        }
        let last = self.last_rx_mono_ms.load(Ordering::Relaxed);
        last == 0
            || (!self.latched.load(Ordering::Relaxed) && now.saturating_sub(last) >= threshold)
    }

    /// One event per idle episode; receiving traffic rearms the warning.
    pub fn take_idle_event(&self, enabled: bool) -> bool {
        if !self.is_idle(enabled) {
            self.idle_latched.store(false, Ordering::Relaxed);
            return false;
        }
        !self.idle_latched.swap(true, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enable_at(h: &RouteHealth, enabled_at: u64, now: u64) {
        h.set_mono_for_test(enabled_at);
        h.set_enabled(false);
        h.set_enabled(true);
        h.set_mono_for_test(now);
    }

    #[test]
    fn fresh_enable_is_not_idle_even_with_a_stale_sample() {
        let h = RouteHealth::new();
        h.set_mono_for_test(50_000);
        h.last_rx_mono_ms.store(1, Ordering::Relaxed);
        h.last_rx_ms.store(1, Ordering::Relaxed);
        h.set_enabled(true);
        assert!(!h.is_idle(true));
        assert!(!h.take_idle_event(true));
        h.set_mono_for_test(50_000 + IDLE_GRACE.as_millis() as u64 - 1);
        assert!(!h.is_idle(true));
    }

    #[test]
    fn detects_stall_after_traffic_and_rearms_after_recovery() {
        let h = RouteHealth::new();
        let grace = IDLE_GRACE.as_millis() as u64;
        enable_at(&h, 10_000, 10_000);
        h.record_rx();
        assert!(!h.is_idle(true));
        h.set_mono_for_test(10_000 + grace);
        assert!(h.take_idle_event(true));
        assert!(!h.take_idle_event(true));
        h.record_rx();
        h.set_mono_for_test(10_000 + grace + grace);
        assert!(h.take_idle_event(true));
        assert!(!h.is_idle(false));
        h.latched.store(true, Ordering::Relaxed);
        assert!(!h.is_idle(true));
    }

    #[test]
    fn reenable_starts_a_new_grace_and_wall_clock_does_not_count() {
        let h = RouteHealth::new();
        let grace = IDLE_GRACE.as_millis() as u64;
        enable_at(&h, 1_000, 1_000);
        h.record_rx();
        h.set_enabled(false);
        h.last_rx_ms.store(1, Ordering::Relaxed);
        enable_at(&h, 80_000, 80_000);
        assert!(!h.is_idle(true));
        h.set_mono_for_test(80_000 + grace);
        assert!(h.is_idle(true));
        h.record_rx();
        h.last_rx_ms.store(1, Ordering::Relaxed);
        h.set_mono_for_test(80_000 + grace + 1);
        assert!(!h.is_idle(true));
    }

    #[test]
    fn custom_threshold_and_no_watch() {
        let h = RouteHealth::new();
        h.set_idle_after(Some(Duration::from_millis(5_000)));
        enable_at(&h, 100_000, 104_999);
        assert!(!h.is_idle(true));
        h.set_mono_for_test(105_000);
        assert!(h.is_idle(true));
        h.set_idle_after(None);
        assert!(!h.is_idle(true));
        assert_eq!(idle_duration_label(Duration::from_millis(15_000)), "15s");
        assert_eq!(idle_duration_label(Duration::from_millis(500)), "500ms");
    }

    #[test]
    fn never_received_after_grace_is_idle_until_latched_sample() {
        let h = RouteHealth::new();
        let grace = IDLE_GRACE.as_millis() as u64;
        enable_at(&h, 1_000, 1_000 + grace);
        assert!(h.is_idle(true));
        h.latched.store(true, Ordering::Relaxed);
        assert!(h.is_idle(true));
        h.record_rx();
        h.set_mono_for_test(1_000 + grace + grace);
        assert!(!h.is_idle(true));
    }

    #[test]
    fn rpc_counters_separate_terminal_outcomes() {
        let h = RouteHealth::new();
        h.rpc_start();
        h.rpc_finish(None);
        for error in [
            BusError::Timeout("late".into()),
            BusError::ActionRejected("rejected".into()),
            BusError::ActionAborted("aborted".into()),
            BusError::Cancelled {
                name: "cancelled".into(),
            },
        ] {
            h.rpc_start();
            h.rpc_finish(Some(&error));
        }
        let stats = h.rpc_snapshot();
        assert_eq!(
            (
                stats.calls,
                stats.failures,
                stats.timeouts,
                stats.rejected,
                stats.cancelled
            ),
            (5, 3, 1, 1, 1)
        );
        assert_eq!((h.rx(), h.tx()), (5, 1));
        assert_eq!(stats.last_status, "cancelled");
    }

    #[test]
    fn snapshot_sums_drops_across_routes() {
        let first = RouteHealth::new();
        let second = RouteHealth::new();
        assert_eq!(DropStatsSnapshot::sum([]), DropStatsSnapshot::default());
        assert_eq!(
            DropStatsSnapshot::sum([&first, &second]),
            DropStatsSnapshot::default()
        );
        first.record_convert_fail();
        first.record_publish_fail();
        second.record_decode_fail();
        second.record_publish_fail();
        assert_eq!(
            DropStatsSnapshot::sum([&first, &second]),
            DropStatsSnapshot {
                convert_fail: 1,
                decode_fail: 1,
                publish_fail: 2,
            }
        );
    }

    #[test]
    fn route_health_counts_and_idle() {
        let h = RouteHealth::new();
        let grace = IDLE_GRACE.as_millis() as u64;
        assert!(!h.take_idle_event(false));
        enable_at(&h, 2_000, 2_000 + grace);
        assert!(h.take_idle_event(true));
        assert!(!h.take_idle_event(true));
        h.record_rx();
        h.record_tx();
        assert!(!h.is_idle(true));
        assert!(!h.take_idle_event(true));
        assert_eq!(h.rx(), 1);
        assert_eq!(h.tx(), 1);
        assert!(h.last_rx_ms() > 0);
    }

    #[test]
    fn warn_rate_limit_first_then_silence() {
        let h = RouteHealth::new();
        assert!(h.should_log_warn());
        assert!(!h.should_log_warn());
        h.record_convert_fail();
        assert_eq!(h.convert_fail(), 1);
    }
}
