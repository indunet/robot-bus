//! Lightweight per-topic counters for the message bus proxy.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Counters for a single topic.
#[derive(Debug, Default)]
pub struct TopicCounters {
    pub total_msgs: AtomicU64,
    pub total_bytes: AtomicU64,
    /// Unix epoch milliseconds of last forwarded message.
    pub last_seen_unix_ms: AtomicU64,
    last_source: String,
}

/// Snapshot of one topic (owned values for JSON / rate math).
#[derive(Clone, Debug)]
pub struct TopicSnapshot {
    pub name: String,
    pub total_msgs: u64,
    pub total_bytes: u64,
    pub last_seen_unix_ms: u64,
}

/// Aggregate snapshot of the message bus.
#[derive(Clone, Debug, Default)]
pub struct MessageMetricsSnapshot {
    pub total_msgs: u64,
    pub total_bytes: u64,
    pub topics: Vec<TopicSnapshot>,
}

/// Snapshot of a direct topic federation link. Incoming links do not initiate probes.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PeerSnapshot {
    pub broker_id: String,
    pub direction: &'static str,
    pub status: &'static str,
    pub transport: Option<String>,
    pub rtt_ms: Option<f64>,
}

/// Shared message-bus metrics updated on the proxy hot path.
#[derive(Debug, Default)]
pub struct MessageMetrics {
    total_msgs: AtomicU64,
    total_bytes: AtomicU64,
    topics: Mutex<HashMap<String, TopicCounters>>,
    pub(super) peers: Mutex<Vec<PeerSnapshot>>,
}

impl MessageMetrics {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Record one captured pub/sub message (`[topic][payload…]`).
    pub fn record(&self, topic: &str, frame_bytes: u64) {
        self.record_from(topic, frame_bytes, "");
    }

    pub(super) fn record_from(&self, topic: &str, frame_bytes: u64, origin: &str) {
        if crate::runtime::retained_topic::is_internal_topic(topic) {
            return;
        }
        self.total_msgs.fetch_add(1, Ordering::Relaxed);
        self.total_bytes.fetch_add(frame_bytes, Ordering::Relaxed);

        let mut map = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        // Only copy the origin when the publishing broker changes.
        let counters = match map.get_mut(topic) {
            Some(counters) => counters,
            None => map.entry(topic.to_owned()).or_default(),
        };
        if counters.last_source != origin {
            origin.clone_into(&mut counters.last_source);
        }
        counters.total_msgs.fetch_add(1, Ordering::Relaxed);
        counters
            .total_bytes
            .fetch_add(frame_bytes, Ordering::Relaxed);
        // Update every message so sub-1 Hz last-seen stays honest.
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        counters.last_seen_unix_ms.store(now_ms, Ordering::Relaxed);
    }

    #[cfg(feature = "console-api")]
    pub(crate) fn last_source(&self, topic: &str, local: &str) -> Option<String> {
        let topics = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        let source = &topics.get(topic)?.last_source;
        Some(if source.is_empty() {
            local.to_owned()
        } else {
            source.clone()
        })
    }

    #[cfg(feature = "console-api")]
    pub(crate) fn peers(&self) -> Vec<PeerSnapshot> {
        self.peers.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Drop one topic's counters. Bus-wide totals are left unchanged.
    pub fn forget(&self, topic: &str) -> bool {
        self.topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(topic)
            .is_some()
    }

    /// `topic → last_seen` unix milliseconds for every topic still tracked.
    pub fn last_seen_by_topic(&self) -> HashMap<String, u64> {
        let map = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .map(|(name, counters)| {
                (
                    name.clone(),
                    counters.last_seen_unix_ms.load(Ordering::Relaxed),
                )
            })
            .collect()
    }

    /// Insert or overwrite `last_seen` without bumping message totals.
    #[cfg(test)]
    pub(crate) fn set_last_seen_for_test(&self, topic: &str, last_seen_unix_ms: u64) {
        let mut map = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        let counters = map.entry(topic.to_string()).or_default();
        counters
            .last_seen_unix_ms
            .store(last_seen_unix_ms, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> MessageMetricsSnapshot {
        let map = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        let mut topics: Vec<TopicSnapshot> = map
            .iter()
            .map(|(name, c)| TopicSnapshot {
                name: name.clone(),
                total_msgs: c.total_msgs.load(Ordering::Relaxed),
                total_bytes: c.total_bytes.load(Ordering::Relaxed),
                last_seen_unix_ms: c.last_seen_unix_ms.load(Ordering::Relaxed),
            })
            .collect();
        topics.sort_by(|a, b| a.name.cmp(&b.name));
        MessageMetricsSnapshot {
            total_msgs: self.total_msgs.load(Ordering::Relaxed),
            total_bytes: self.total_bytes.load(Ordering::Relaxed),
            topics,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_and_snapshot() {
        let m = MessageMetrics::new();
        m.record("/a", 10);
        m.record("/a", 5);
        m.record("/b", 3);
        let s = m.snapshot();
        assert_eq!(s.total_msgs, 3);
        assert_eq!(s.total_bytes, 18);
        assert_eq!(s.topics.len(), 2);
        let a = s.topics.iter().find(|t| t.name == "/a").unwrap();
        assert_eq!(a.total_msgs, 2);
        assert_eq!(a.total_bytes, 15);
    }

    #[test]
    fn forget_removes_the_topic_and_keeps_bus_totals() {
        let m = MessageMetrics::new();
        m.record("/a", 10);
        m.record("/b", 4);
        assert!(m.forget("/a"));
        assert!(!m.forget("/a"));
        let s = m.snapshot();
        assert_eq!(s.total_msgs, 2);
        assert_eq!(s.total_bytes, 14);
        assert_eq!(s.topics.len(), 1);
        assert_eq!(s.topics[0].name, "/b");
    }
}
