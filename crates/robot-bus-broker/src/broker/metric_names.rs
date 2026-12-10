//! Bounded per-name counter maps shared by the service and action metrics.

use std::collections::HashMap;
use std::sync::Arc;

/// Distinct names kept per bus. Clients can call any name, so the map must not grow freely.
pub(crate) const MAX_TRACKED_NAMES: usize = 1024;

/// Counters for `name`, inserting them if needed.
///
/// At capacity, the least recently seen name for which `idle_since` returns `Some` is
/// forgotten to make room. If every name is busy, the caller gets counters that are
/// not tracked.
pub(crate) fn counters_for<C: Default>(
    map: &mut HashMap<String, Arc<C>>,
    name: &str,
    idle_since: impl Fn(&C) -> Option<u64>,
) -> Arc<C> {
    if let Some(existing) = map.get(name) {
        return Arc::clone(existing);
    }
    if map.len() >= MAX_TRACKED_NAMES {
        let oldest_idle = map
            .iter()
            .filter_map(|(n, c)| idle_since(c).map(|seen| (seen, n)))
            .min()
            .map(|(_, n)| n.clone());
        match oldest_idle {
            Some(evict) => {
                map.remove(&evict);
            }
            None => return Arc::new(C::default()),
        }
    }
    let counters = Arc::new(C::default());
    map.insert(name.to_string(), Arc::clone(&counters));
    counters
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Default)]
    struct Counters {
        busy: AtomicU64,
        seen: AtomicU64,
    }

    fn idle(c: &Counters) -> Option<u64> {
        (c.busy.load(Ordering::Relaxed) == 0).then(|| c.seen.load(Ordering::Relaxed))
    }

    #[test]
    fn arbitrary_names_stay_bounded_and_busy_names_survive() {
        let mut map = HashMap::new();
        counters_for(&mut map, "registered", idle)
            .busy
            .store(1, Ordering::Relaxed);
        for i in 0..MAX_TRACKED_NAMES * 2 {
            counters_for(&mut map, &format!("random-{i}"), idle)
                .seen
                .store(i as u64 + 1, Ordering::Relaxed);
        }
        assert_eq!(map.len(), MAX_TRACKED_NAMES);
        assert!(map.contains_key("registered"));
        assert!(map.contains_key(&format!("random-{}", MAX_TRACKED_NAMES * 2 - 1)));
    }

    #[test]
    fn full_map_of_busy_names_returns_untracked_counters() {
        let mut map = HashMap::new();
        for i in 0..MAX_TRACKED_NAMES {
            counters_for(&mut map, &format!("busy-{i}"), idle)
                .busy
                .store(1, Ordering::Relaxed);
        }
        counters_for(&mut map, "extra", idle);
        assert_eq!(map.len(), MAX_TRACKED_NAMES);
        assert!(!map.contains_key("extra"));
    }
}
