//! Shared predicate and demand bookkeeping for opt-in ROS2→bus topic lazy subscribe.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Whether a ROS 2 subscription should exist for a bridged topic.
///
/// * Eager routes (`lazy == false`) are always on.
/// * Lazy routes wait until the broker demand plane is known: a live plane honors
///   `subscribers > 0`; silence degrades to eager so traffic still flows.
/// * `console_live == None` means we have not seen a demand snapshot yet —
///   keep the ROS subscription off so the graph does not flash at startup.
pub fn should_enable_ros_subscription(
    lazy: bool,
    console_live: Option<bool>,
    subscribers: u32,
) -> bool {
    if !lazy {
        return true;
    }
    match console_live {
        Some(false) => true,
        Some(true) => subscribers > 0,
        None => false,
    }
}

/// How long a lazy bridge waits for a demand signal before treating the plane
/// as absent (longer than the 1 Hz snapshot so a live plane is not mistaken
/// for silence during startup).
pub use crate::constants::{CONSOLE_DETECT_TIMEOUT, CONSOLE_LOSS_TIMEOUT, LAZY_UNSUBSCRIBE_DELAY};

/// What to do with one lazy route's ROS subscription after a demand tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LazyHold {
    /// The subscription should not exist.
    Off,
    /// The subscription should exist. `zero_since` is a pending teardown.
    On { zero_since: Option<Instant> },
}

/// Keep a ROS subscription up for [`LAZY_UNSUBSCRIBE_DELAY`] after demand hits zero.
///
/// Turning on is immediate. A count that returns above zero before the delay
/// elapses cancels the teardown.
pub(crate) fn hold_lazy_subscription(
    want: bool,
    has_sub: bool,
    zero_since: Option<Instant>,
    now: Instant,
    delay: Duration,
) -> LazyHold {
    if want || !has_sub {
        return if want {
            LazyHold::On { zero_since: None }
        } else {
            LazyHold::Off
        };
    }
    let since = zero_since.unwrap_or(now);
    if since_at(now, since) >= delay {
        LazyHold::Off
    } else {
        LazyHold::On {
            zero_since: Some(since),
        }
    }
}

/// Subscriber counts learned from `/robot_bus/topic_demand` and the 1 Hz snapshot.
///
/// A message older than [`Self::applied_revision`] does not change counts, but
/// every decoded message refreshes [`Self::last_demand_at`] so a reordered
/// snapshot still counts as "the console is alive".
#[derive(Debug, Default)]
pub(crate) struct DemandTracker {
    counts: HashMap<String, u32>,
    filters: HashSet<String>,
    instance: String,
    previous_instance: String,
    applied_revision: u64,
    console_live: Option<bool>,
    last_demand_at: Option<Instant>,
    started_at: Option<Instant>,
}

impl DemandTracker {
    pub(crate) fn console_live(&self) -> Option<bool> {
        self.console_live
    }

    pub(crate) fn subscribers(&self, topic: &str) -> u32 {
        self.counts.get(topic).copied().unwrap_or_else(|| {
            u32::from(
                self.filters.contains(topic)
                    || topic
                        .match_indices('/')
                        .any(|(i, _)| self.filters.contains(&topic[..=i])),
            )
        })
    }

    /// Remember the first spin. Later calls leave the original instant in place.
    pub(crate) fn note_started(&mut self, now: Instant) {
        if self.started_at.is_none() {
            self.started_at = Some(now);
        }
    }

    pub(crate) fn apply_count(
        &mut self,
        topic: String,
        subscribers: u32,
        revision: u64,
        now: Instant,
        instance: String,
    ) {
        if !self.instance.is_empty() && self.instance != instance {
            return; // Only a full snapshot can switch brokers.
        }
        self.instance = instance;
        self.mark_live(now);
        if revision < self.applied_revision {
            return;
        }
        self.applied_revision = revision;
        if subscribers == 0 {
            self.counts.remove(&topic);
        } else {
            self.counts.insert(topic, subscribers);
        }
    }

    pub(crate) fn apply_snapshot(
        &mut self,
        counts: HashMap<String, u32>,
        revision: u64,
        now: Instant,
        instance: String,
        filters: Vec<String>,
    ) {
        if instance != self.instance {
            if instance.is_empty() || instance == self.previous_instance {
                return;
            }
            self.previous_instance = std::mem::replace(&mut self.instance, instance);
            self.applied_revision = 0;
        }
        self.mark_live(now);
        if revision < self.applied_revision {
            return;
        }
        self.applied_revision = revision;
        self.filters = filters.into_iter().collect();
        self.counts = counts.into_iter().filter(|(_, n)| *n > 0).collect();
    }

    /// Startup silence becomes "no console". Silence after a live console
    /// falls back to eager and clears the revision watermark, so a restarted
    /// broker (revision back at 0) is not ignored.
    pub(crate) fn tick(&mut self, now: Instant) {
        match self.console_live {
            None => {
                if self
                    .started_at
                    .is_some_and(|t| since_at(now, t) >= CONSOLE_DETECT_TIMEOUT)
                {
                    self.console_live = Some(false);
                }
            }
            Some(true) => {
                if self
                    .last_demand_at
                    .is_some_and(|t| since_at(now, t) >= CONSOLE_LOSS_TIMEOUT)
                {
                    self.console_live = Some(false);
                    self.applied_revision = 0;
                    self.counts.clear();
                    self.filters.clear();
                    self.instance.clear();
                    self.previous_instance.clear();
                }
            }
            Some(false) => {}
        }
    }

    fn mark_live(&mut self, now: Instant) {
        self.last_demand_at = Some(now);
        self.console_live = Some(true);
    }
}

fn since_at(now: Instant, then: Instant) -> Duration {
    now.checked_duration_since(then).unwrap_or(Duration::ZERO)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use super::{
        CONSOLE_DETECT_TIMEOUT, CONSOLE_LOSS_TIMEOUT, DemandTracker, LAZY_UNSUBSCRIBE_DELAY,
        LazyHold, hold_lazy_subscription, should_enable_ros_subscription,
    };

    #[test]
    fn eager_always_on() {
        assert!(should_enable_ros_subscription(false, None, 0));
        assert!(should_enable_ros_subscription(false, Some(true), 0));
        assert!(should_enable_ros_subscription(false, Some(false), 0));
    }

    #[test]
    fn lazy_honors_subscriber_count_when_console_live() {
        assert!(!should_enable_ros_subscription(true, Some(true), 0));
        assert!(should_enable_ros_subscription(true, Some(true), 1));
        assert!(should_enable_ros_subscription(true, Some(true), 2));
    }

    #[test]
    fn lazy_without_console_falls_back_eager() {
        assert!(should_enable_ros_subscription(true, Some(false), 0));
    }

    #[test]
    fn lazy_stays_off_until_console_known() {
        assert!(!should_enable_ros_subscription(true, None, 0));
        assert!(!should_enable_ros_subscription(true, None, 5));
    }

    #[test]
    fn stale_snapshot_does_not_overwrite_a_newer_count() {
        let t0 = Instant::now();
        let mut demand = DemandTracker::default();
        demand.apply_count("/cam".into(), 1, 5, t0, String::new());
        demand.apply_snapshot(
            HashMap::from([("/cam".into(), 0)]),
            4,
            t0,
            String::new(),
            vec![],
        );
        assert_eq!(demand.subscribers("/cam"), 1);
        assert_eq!(demand.console_live(), Some(true));
    }

    #[test]
    fn snapshot_replaces_the_table_and_drops_missing_topics() {
        let t0 = Instant::now();
        let mut demand = DemandTracker::default();
        demand.apply_snapshot(
            HashMap::from([("/a".into(), 1), ("/b".into(), 2)]),
            1,
            t0,
            String::new(),
            vec![],
        );
        demand.apply_count("/a".into(), 3, 2, t0, String::new());
        demand.apply_snapshot(
            HashMap::from([("/a".into(), 1)]),
            2,
            t0,
            String::new(),
            vec![],
        );
        assert_eq!(demand.subscribers("/a"), 1);
        assert_eq!(demand.subscribers("/b"), 0);
    }

    #[test]
    fn equal_revision_snapshot_replaces_a_partial_count() {
        let t0 = Instant::now();
        let mut demand = DemandTracker::default();
        demand.apply_count("/a".into(), 1, 3, t0, String::new());
        demand.apply_snapshot(
            HashMap::from([("/b".into(), 4)]),
            3,
            t0,
            String::new(),
            vec![],
        );
        assert_eq!(demand.subscribers("/a"), 0);
        assert_eq!(demand.subscribers("/b"), 4);
    }

    #[test]
    fn silence_after_a_live_console_falls_back_and_accepts_a_smaller_revision() {
        let t0 = Instant::now();
        let mut demand = DemandTracker::default();
        demand.apply_count("/a".into(), 1, 10, t0, String::new());
        demand.tick(t0 + CONSOLE_LOSS_TIMEOUT - Duration::from_millis(1));
        assert_eq!(demand.console_live(), Some(true));
        assert_eq!(demand.subscribers("/a"), 1);

        demand.tick(t0 + CONSOLE_LOSS_TIMEOUT);
        assert_eq!(demand.console_live(), Some(false));
        assert_eq!(demand.subscribers("/a"), 0);

        let later = t0 + CONSOLE_LOSS_TIMEOUT + Duration::from_millis(1);
        demand.apply_snapshot(
            HashMap::from([("/b".into(), 2)]),
            1,
            later,
            String::new(),
            vec![],
        );
        assert_eq!(demand.console_live(), Some(true));
        assert_eq!(demand.subscribers("/b"), 2);
        assert_eq!(demand.subscribers("/a"), 0);
    }

    #[test]
    fn a_stale_message_still_refreshes_liveness() {
        let t0 = Instant::now();
        let mut demand = DemandTracker::default();
        demand.apply_count("/a".into(), 1, 5, t0, String::new());
        let almost = t0 + CONSOLE_LOSS_TIMEOUT - Duration::from_millis(10);
        demand.apply_count("/a".into(), 0, 1, almost, String::new());
        assert_eq!(demand.subscribers("/a"), 1);
        demand.tick(t0 + CONSOLE_LOSS_TIMEOUT);
        assert_eq!(demand.console_live(), Some(true));
    }

    #[test]
    fn startup_silence_becomes_no_console_without_clearing_into_unknown() {
        let t0 = Instant::now();
        let mut demand = DemandTracker::default();
        demand.note_started(t0);
        demand.tick(t0 + CONSOLE_DETECT_TIMEOUT - Duration::from_millis(1));
        assert_eq!(demand.console_live(), None);
        demand.tick(t0 + CONSOLE_DETECT_TIMEOUT);
        assert_eq!(demand.console_live(), Some(false));
        demand.tick(t0 + CONSOLE_LOSS_TIMEOUT + CONSOLE_DETECT_TIMEOUT);
        assert_eq!(demand.console_live(), Some(false));
    }

    #[test]
    fn zero_demand_holds_the_subscription_then_drops_it() {
        let now = Instant::now();
        let held = hold_lazy_subscription(false, true, None, now, LAZY_UNSUBSCRIBE_DELAY);
        let LazyHold::On {
            zero_since: Some(since),
        } = held
        else {
            panic!("expected a hold, got {held:?}");
        };
        assert_eq!(since, now);

        let still = hold_lazy_subscription(
            false,
            true,
            Some(since),
            now + LAZY_UNSUBSCRIBE_DELAY - Duration::from_millis(1),
            LAZY_UNSUBSCRIBE_DELAY,
        );
        assert!(matches!(
            still,
            LazyHold::On {
                zero_since: Some(_)
            }
        ));

        let dropped = hold_lazy_subscription(
            false,
            true,
            Some(since),
            now + LAZY_UNSUBSCRIBE_DELAY,
            LAZY_UNSUBSCRIBE_DELAY,
        );
        assert_eq!(dropped, LazyHold::Off);
    }

    #[test]
    fn demand_returning_cancels_a_pending_teardown() {
        let now = Instant::now();
        let resumed = hold_lazy_subscription(
            true,
            true,
            Some(now),
            now + Duration::from_secs(1),
            LAZY_UNSUBSCRIBE_DELAY,
        );
        assert_eq!(resumed, LazyHold::On { zero_since: None });
        let idle = hold_lazy_subscription(false, false, Some(now), now, LAZY_UNSUBSCRIBE_DELAY);
        assert_eq!(idle, LazyHold::Off);
    }
}
