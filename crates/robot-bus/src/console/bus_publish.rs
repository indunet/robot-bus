//! Build protobuf snapshots from [`ConsoleState`] for `/robot_bus/*` topics.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use prost::Message;

use crate::console_topics;
use crate::message_bus::Publisher;
use crate::robot_bus_interfaces::msg::v1::{
    ActionStats, ActionStatsList, BrokerStatus, ConsoleEvent, ServiceStats, ServiceStatsList,
    TopicDemandSnapshot, TopicStats, TopicStatsList, TopicSubscriberCount, TopologyEdge,
    TopologyNode, TopologySnapshot,
};

use super::state::{
    ConsoleState, EventPoll, EventWait, LogEntryDto, TopicRate, broker_error_total, quantize_hz,
};
use super::topology_registry::{self, TopologyGraph};

pub fn encode_status(state: &ConsoleState) -> Vec<u8> {
    let rates = state.rates();
    let svc = state.service_rates();
    let act = state.action_rates();
    BrokerStatus {
        status: "ONLINE".into(),
        version: state.version.to_string(),
        uptime: state.uptime_secs(),
        pid: state.pid,
        grpc_addr: state.endpoints.ws.clone(),
        web_addr: state.endpoints.web.clone(),
        msg_bus_x_sub: state.endpoints.msg_xsub.clone(),
        msg_bus_x_pub: state.endpoints.msg_xpub.clone(),
        svc_fe: state.endpoints.svc_fe.clone(),
        svc_be: state.endpoints.svc_be.clone(),
        act_fe: state.endpoints.act_fe.clone(),
        act_be: state.endpoints.act_be.clone(),
        msg_per_sec: quantize_hz(rates.msg_per_sec),
        bytes_per_sec: rates.bytes_per_sec.round() as u64,
        svc_calls_per_sec: quantize_hz(svc.calls_per_sec),
        act_runs_per_sec: quantize_hz(act.runs_per_sec),
        total_messages: rates.total_msgs,
        total_errors: broker_error_total(&svc, &act),
    }
    .encode_to_vec()
}

pub fn encode_topics(state: &ConsoleState) -> Vec<u8> {
    TopicStatsList {
        topics: merged_topics(state)
            .into_iter()
            .map(TopicStats::from)
            .collect(),
    }
    .encode_to_vec()
}

/// Slim 1 Hz view for lazy bridges: topic name, subscriber count, and the
/// demand revision. Skips rates, types, and the rest of [`TopicStats`].
fn encode_topic_demand_snapshot(state: &ConsoleState) -> Vec<u8> {
    let (revision, topics) = state.topology.subscriber_demand_snapshot();
    TopicDemandSnapshot {
        revision,
        topics: topics
            .into_iter()
            .map(|(topic, subscribers)| TopicSubscriberCount { topic, subscribers })
            .collect(),
    }
    .encode_to_vec()
}

pub fn encode_services(state: &ConsoleState) -> Vec<u8> {
    let rates = state.service_rates();
    ServiceStatsList {
        services: rates
            .services
            .into_iter()
            .map(|s| ServiceStats {
                name: s.name,
                calls: s.calls,
                calls_per_sec: quantize_hz(s.calls_per_sec),
                errors: s.errors,
                timeouts: s.timeouts,
                avg_latency_ms: s.avg_latency_ms,
                last_call_at: s.last_seen_unix_ms,
                workers: s.workers,
            })
            .collect(),
    }
    .encode_to_vec()
}

pub fn encode_actions(state: &ConsoleState) -> Vec<u8> {
    let rates = state.action_rates();
    ActionStatsList {
        actions: rates
            .actions
            .into_iter()
            .map(|a| ActionStats {
                name: a.name,
                runs: a.runs,
                runs_per_sec: quantize_hz(a.runs_per_sec),
                active: a.active,
                errors: a.errors,
                avg_duration_ms: a.avg_duration_ms,
                last_run_at: a.last_seen_unix_ms,
            })
            .collect(),
    }
    .encode_to_vec()
}

pub fn encode_topology(state: &ConsoleState) -> Vec<u8> {
    build_topology_proto(state).encode_to_vec()
}

pub fn encode_event(entry: &LogEntryDto) -> Vec<u8> {
    ConsoleEvent {
        id: entry.id.clone(),
        ts: entry.ts,
        level: entry.level.clone(),
        source: entry.source.clone(),
        message: entry.message.clone(),
    }
    .encode_to_vec()
}

/// One topic row shared by `GET /api/v1/topics` and `/robot_bus/topics`.
pub(super) struct MergedTopic {
    pub name: String,
    pub type_name: Option<String>,
    pub msg_per_sec: f64,
    pub bytes_per_sec: u64,
    pub last_seen: u64,
    /// Broker-clock age of `last_seen`. 0 when the topic has never been seen.
    pub age_ms: u64,
    /// Broker-clock idle flag. Independent of the receiver's clock.
    pub idle: bool,
    /// `active` | `idle` | `no_publisher` | `orphan`.
    pub status: &'static str,
    pub total_msgs: u64,
    pub subscribers: u64,
    pub publishers: u64,
    pub conflict_types: Vec<String>,
}

/// Age of `last_seen` on the broker clock. Never-seen topics (`last_seen == 0`) stay at 0.
fn topic_age_ms(last_seen_unix_ms: u64, now_unix_ms: u64) -> u64 {
    if last_seen_unix_ms == 0 {
        0
    } else {
        now_unix_ms.saturating_sub(last_seen_unix_ms)
    }
}

/// Idle on the broker clock.
///
/// A topic that has never been seen is idle only when its rate is also quiet.
/// Below 0.05 Hz the cutoff is 8 s. Faster topics go idle after 2.5 periods,
/// clamped to 2.5–15 s.
fn topic_is_idle(last_seen_unix_ms: u64, msg_per_sec: f64, now_unix_ms: u64) -> bool {
    if last_seen_unix_ms == 0 {
        return msg_per_sec < 0.05;
    }
    let age = topic_age_ms(last_seen_unix_ms, now_unix_ms);
    if msg_per_sec < 0.05 {
        return age > 8_000;
    }
    let period_ms = 1000.0 / msg_per_sec;
    let idle_after = (2.5 * period_ms).clamp(2_500.0, 15_000.0);
    (age as f64) > idle_after
}

fn unix_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Union of rate, type-registry, and topology rows, sorted by topic name.
pub(super) fn merged_topics(state: &ConsoleState) -> Vec<MergedTopic> {
    super::topic_lifecycle::reap_stale_topics(state);
    let now_ms = unix_ms();
    let rates = state.rates();
    let type_map: HashMap<String, String> = state.topic_types.snapshot().into_iter().collect();
    let conflict_map = state.topic_types.conflict_snapshot();
    let counts = state.topology.counts_by_topic();

    let mut by_name: HashMap<String, TopicRate> = rates
        .topics
        .into_iter()
        .map(|t| (t.name.clone(), t))
        .collect();

    for topic in type_map.keys().chain(counts.keys()) {
        by_name.entry(topic.clone()).or_insert_with(|| TopicRate {
            name: topic.clone(),
            total_msgs: 0,
            total_bytes: 0,
            last_seen_unix_ms: 0,
            msg_per_sec: 0.0,
            bytes_per_sec: 0.0,
        });
    }

    let mut names: Vec<_> = by_name.keys().cloned().collect();
    names.sort();

    names
        .into_iter()
        .filter_map(|name| {
            let t = by_name.remove(&name)?;
            let (publishers, subscribers) = counts.get(&name).copied().unwrap_or((0, 0));
            Some(merged_row(
                t,
                type_map.get(&name).cloned(),
                publishers,
                subscribers,
                conflict_map.get(&name).cloned().unwrap_or_default(),
                now_ms,
            ))
        })
        .collect()
}

/// One topic, without building the full merged list.
///
/// A row exists when the name is in the rate view, the type registry, or the
/// live publisher/subscriber counts. `rates()` still clones the cached view;
/// this only skips assembling every other row.
pub(super) fn merged_topic(state: &ConsoleState, name: &str) -> Option<MergedTopic> {
    super::topic_lifecycle::reap_stale_topics(state);
    let now_ms = unix_ms();
    let rates = state.rates();
    let rate = rates
        .topics
        .binary_search_by(|t| t.name.as_str().cmp(name))
        .ok()
        .map(|index| rates.topics[index].clone());
    let type_name = state.topic_types.get(name);
    let (publishers, subscribers) = state.topology.counts_for_topic(name);
    if rate.is_none() && type_name.is_none() && publishers == 0 && subscribers == 0 {
        return None;
    }
    let rate = rate.unwrap_or_else(|| TopicRate {
        name: name.to_string(),
        total_msgs: 0,
        total_bytes: 0,
        last_seen_unix_ms: 0,
        msg_per_sec: 0.0,
        bytes_per_sec: 0.0,
    });
    Some(merged_row(
        rate,
        type_name,
        publishers,
        subscribers,
        state.topic_types.conflicts(name),
        now_ms,
    ))
}

fn merged_row(
    t: TopicRate,
    type_name: Option<String>,
    publishers: u64,
    subscribers: u64,
    conflict_types: Vec<String>,
    now_ms: u64,
) -> MergedTopic {
    let rate = quantize_hz(t.msg_per_sec);
    let idle = topic_is_idle(t.last_seen_unix_ms, rate, now_ms);
    MergedTopic {
        name: t.name,
        type_name,
        msg_per_sec: rate,
        bytes_per_sec: t.bytes_per_sec.round() as u64,
        last_seen: t.last_seen_unix_ms,
        age_ms: topic_age_ms(t.last_seen_unix_ms, now_ms),
        idle,
        status: super::topic_lifecycle::topic_status(publishers, subscribers, idle),
        total_msgs: t.total_msgs,
        subscribers,
        publishers,
        conflict_types,
    }
}

impl From<MergedTopic> for TopicStats {
    fn from(t: MergedTopic) -> Self {
        Self {
            name: t.name,
            type_name: t.type_name,
            msg_per_sec: t.msg_per_sec,
            bytes_per_sec: t.bytes_per_sec,
            last_seen: t.last_seen,
            age_ms: t.age_ms,
            idle: t.idle,
            status: t.status.to_string(),
            total_msgs: t.total_msgs,
            subscribers: t.subscribers,
            publishers: t.publishers,
            conflict_types: t.conflict_types,
        }
    }
}

pub(super) fn topology_graph(state: &ConsoleState) -> TopologyGraph {
    let type_map: HashMap<String, String> = state.topic_types.snapshot().into_iter().collect();
    let rates = state.rates();
    let topic_ops: HashMap<String, f64> = rates
        .topics
        .iter()
        .map(|t| (t.name.clone(), quantize_hz(t.msg_per_sec)))
        .collect();
    let service_ops: HashMap<String, f64> = state
        .service_rates()
        .services
        .iter()
        .map(|s| (s.name.clone(), quantize_hz(s.calls_per_sec)))
        .collect();
    let action_ops: HashMap<String, f64> = state
        .action_rates()
        .actions
        .iter()
        .map(|a| (a.name.clone(), quantize_hz(a.runs_per_sec)))
        .collect();
    topology_registry::build_topology_graph(
        &state.topology.snapshot(),
        &type_map,
        &topic_ops,
        &service_ops,
        &action_ops,
    )
}

fn build_topology_proto(state: &ConsoleState) -> TopologySnapshot {
    let graph = topology_graph(state);
    TopologySnapshot {
        nodes: graph
            .nodes
            .into_iter()
            .map(|n| TopologyNode {
                id: n.id,
                kind: n.kind.into(),
                label: n.label,
                type_name: n.type_name,
                msg_per_sec: n.msg_per_sec,
            })
            .collect(),
        edges: graph
            .edges
            .into_iter()
            .map(|e| TopologyEdge {
                id: e.id,
                source: e.source,
                target: e.target,
                kind: e.kind.into(),
                topic: e.topic,
            })
            .collect(),
    }
}

enum PublishedEvent {
    Entry(LogEntryDto),
    Lagged(u64),
    Closed,
}

/// Background publisher: 1 Hz snapshots + live event fan-out on the message bus.
pub struct StatusPublisherHandle {
    stop: Arc<std::sync::atomic::AtomicBool>,
    wait: Arc<EventWait>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl StatusPublisherHandle {
    pub fn start(state: Arc<ConsoleState>, message_xsub: String) -> anyhow::Result<Self> {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let wait = state.events.waiter();
        let wait_thread = Arc::clone(&wait);
        let handle = std::thread::Builder::new()
            .name("rbus-console-pub".into())
            .spawn(move || {
                let publisher = match Publisher::new(Some(&message_xsub)) {
                    Ok(p) => p,
                    Err(err) => {
                        log::error!("console status publisher connect failed: {err}");
                        return;
                    }
                };
                if let Err(err) = publisher.set_send_timeout_ms(50) {
                    log::warn!("console status publisher sndtimeo: {err}");
                }
                let mut events_rx = state.events.subscribe();
                let mut lagged_total = 0u64;
                for entry in state.events.recent() {
                    if stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    let _ = publisher.publish(console_topics::EVENTS, &encode_event(&entry));
                }
                while !stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = publisher.publish(console_topics::STATUS, &encode_status(&state));
                    if stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let _ = publisher.publish(console_topics::TOPICS, &encode_topics(&state));
                    if stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let _ = publisher.publish(
                        console_topics::TOPIC_DEMAND_SNAPSHOT,
                        &encode_topic_demand_snapshot(&state),
                    );
                    if stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let _ = publisher.publish(console_topics::SERVICES, &encode_services(&state));
                    if stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let _ = publisher.publish(console_topics::ACTIONS, &encode_actions(&state));
                    if stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let _ = publisher.publish(console_topics::TOPOLOGY, &encode_topology(&state));

                    let deadline = Instant::now() + Duration::from_secs(1);
                    while Instant::now() < deadline
                        && !stop_flag.load(std::sync::atomic::Ordering::Relaxed)
                    {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        match wait_thread.poll(remaining, || match events_rx.try_recv() {
                            Ok(entry) => EventPoll::Ready(PublishedEvent::Entry(entry)),
                            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                                EventPoll::Pending
                            }
                            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(n)) => {
                                EventPoll::Ready(PublishedEvent::Lagged(n))
                            }
                            Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                                EventPoll::Ready(PublishedEvent::Closed)
                            }
                        }) {
                            EventPoll::Ready(PublishedEvent::Entry(entry)) => {
                                let _ = publisher
                                    .publish(console_topics::EVENTS, &encode_event(&entry));
                            }
                            EventPoll::Ready(PublishedEvent::Lagged(skipped)) => {
                                lagged_total = lagged_total.saturating_add(skipped);
                                log::warn!(
                                    "console event publish lagged, skipped {skipped} (total {lagged_total})"
                                );
                            }
                            EventPoll::Ready(PublishedEvent::Closed) => return,
                            EventPoll::Pending => {}
                        }
                    }
                }
            })?;
        Ok(Self {
            stop,
            wait,
            handle: Some(handle),
        })
    }

    pub fn request_stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.wait.notify();
    }

    pub fn stop(mut self) {
        self.request_stop();
        if let Some(handle) = self.handle.take() {
            join_with_timeout(handle, std::time::Duration::from_secs(2));
        }
    }
}

impl Drop for StatusPublisherHandle {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.wait.notify();
        if let Some(handle) = self.handle.take() {
            join_with_timeout(handle, std::time::Duration::from_secs(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::topic_is_idle;

    #[test]
    fn never_seen_is_idle_only_when_the_rate_is_quiet() {
        assert!(topic_is_idle(0, 0.0, 1_000));
        assert!(topic_is_idle(0, 0.049, 1_000));
        assert!(!topic_is_idle(0, 0.05, 1_000));
        assert!(!topic_is_idle(0, 10.0, 1_000));
    }

    #[test]
    fn quiet_topic_idles_after_eight_seconds() {
        let seen = 1_000_u64;
        assert!(!topic_is_idle(seen, 0.0, seen + 8_000));
        assert!(topic_is_idle(seen, 0.0, seen + 8_001));
        assert!(!topic_is_idle(seen, 0.04, seen + 8_000));
        assert!(topic_is_idle(seen, 0.04, seen + 8_001));
    }

    #[test]
    fn active_topic_idles_after_clamped_periods() {
        let seen = 10_000_u64;
        // 10 Hz → period 100 ms → 2.5 periods clamps up to 2.5 s.
        assert!(!topic_is_idle(seen, 10.0, seen + 2_500));
        assert!(topic_is_idle(seen, 10.0, seen + 2_501));
        // 0.2 Hz → period 5 s → 2.5 periods = 12.5 s, inside the clamp.
        assert!(!topic_is_idle(seen, 0.2, seen + 12_500));
        assert!(topic_is_idle(seen, 0.2, seen + 12_501));
        // 0.1 Hz → period 10 s → 2.5 periods clamps down to 15 s.
        assert!(!topic_is_idle(seen, 0.1, seen + 15_000));
        assert!(topic_is_idle(seen, 0.1, seen + 15_001));
    }

    #[test]
    fn future_last_seen_is_not_idle() {
        assert_eq!(super::topic_age_ms(5_000, 1_000), 0);
        assert!(!topic_is_idle(5_000, 0.0, 1_000));
    }
}

fn join_with_timeout(handle: std::thread::JoinHandle<()>, limit: std::time::Duration) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = handle.join();
        let _ = tx.send(());
    });
    match rx.recv_timeout(limit) {
        Ok(()) => {}
        Err(_) => log::warn!("console background thread did not exit within {limit:?}"),
    }
}
