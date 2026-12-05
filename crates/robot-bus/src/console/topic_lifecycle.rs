//! Topic retention and the lifecycle status shown by the console.
//!
//! A topic stays while a publisher or subscriber is connected. After both are
//! gone, and nothing has been published for [`TOPIC_STALE_AFTER`], it is
//! removed from [`MessageMetrics`] and [`TopicTypeRegistry`]. A conflicting
//! type recorded before that point replaces the kept type instead of being
//! deleted with it, once the publishers that defended the old type have left.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use super::state::ConsoleState;
use super::topic_registry::RegisterOutcome;
use super::topology_registry::EndpointKind;

/// How long a topic with no publisher and no subscriber may sit without traffic.
pub const TOPIC_STALE_AFTER: Duration = Duration::from_secs(30);
pub const TOPIC_STALE_AFTER_MS: u64 = TOPIC_STALE_AFTER.as_millis() as u64;

pub const TOPIC_ACTIVE: &str = "active";
pub const TOPIC_IDLE: &str = "idle";
pub const TOPIC_NO_PUBLISHER: &str = "no_publisher";
pub const TOPIC_ORPHAN: &str = "orphan";

/// `active` has a publisher and recent traffic. `idle` has a publisher but the
/// traffic has gone quiet. `no_publisher` still has subscribers. `orphan` has
/// neither, and is removed after [`TOPIC_STALE_AFTER`].
pub fn topic_status(publishers: u64, subscribers: u64, idle: bool) -> &'static str {
    if publishers == 0 && subscribers == 0 {
        TOPIC_ORPHAN
    } else if publishers == 0 {
        TOPIC_NO_PUBLISHER
    } else if idle {
        TOPIC_IDLE
    } else {
        TOPIC_ACTIVE
    }
}

/// Apply a type registration using the publishers currently in the topology.
pub fn claim_topic_type(state: &ConsoleState, topic: &str, type_name: &str) -> RegisterOutcome {
    let now = unix_ms();
    let live = publisher_ids(state, topic);
    let outcome = state
        .topic_types
        .register_claim(topic, type_name, now, &live);
    match &outcome {
        RegisterOutcome::Created => {
            state.events.emit(
                "INFO",
                "topic-registry",
                format!("registered {topic} -> {type_name}"),
            );
        }
        RegisterOutcome::Unchanged => {}
        RegisterOutcome::Conflict { kept } => {
            state.events.emit(
                "WARN",
                "topic-registry",
                format!("topic type conflict on {topic}: keeping {kept}, ignoring {type_name}"),
            );
        }
        RegisterOutcome::Replaced { previous } => {
            log::info!("topic {topic} type replaced: {previous} -> {type_name}");
            state.events.emit(
                "INFO",
                "topic-registry",
                format!("topic {topic} type replaced: {previous} -> {type_name}"),
            );
        }
    }
    outcome
}

pub fn note_publisher(state: &ConsoleState, topic: &str, endpoint_id: &str) {
    state
        .topic_types
        .note_publisher(topic, endpoint_id, unix_ms());
}

pub fn clear_publisher(state: &ConsoleState, topic: &str, endpoint_id: &str) {
    state.topic_types.clear_publisher(topic, endpoint_id);
    let now = unix_ms();
    let live = publisher_ids(state, topic);
    if let Some((previous, new)) = state.topic_types.promote_unowned(topic, now, &live) {
        log::info!("topic {topic} type replaced: {previous} -> {new}");
        state.events.emit(
            "INFO",
            "topic-registry",
            format!("topic {topic} type replaced: {previous} -> {new}"),
        );
    }
}

/// Drop abandoned topics and let a pending type take over once its predecessor
/// has no publisher left.
pub fn reap_stale_topics(state: &ConsoleState) {
    let now = unix_ms();
    let endpoints = state.topology.snapshot();
    let mut pubs: HashMap<String, HashSet<String>> = HashMap::new();
    let mut subs: HashMap<String, u64> = HashMap::new();
    for ep in endpoints {
        match ep.kind {
            EndpointKind::Publisher => {
                pubs.entry(ep.topic).or_default().insert(ep.endpoint_id);
            }
            EndpointKind::Subscriber => {
                *subs.entry(ep.topic).or_default() += 1;
            }
            _ => {}
        }
    }

    let last_seen = state.metrics.last_seen_by_topic();
    let metas = state.topic_types.lifecycle_snapshot();
    let mut dropped_types = Vec::new();
    let mut replaced = Vec::new();

    for meta in metas {
        let live = pubs.get(&meta.topic).cloned().unwrap_or_default();
        if let Some((previous, new)) = state.topic_types.promote_unowned(&meta.topic, now, &live) {
            replaced.push((meta.topic, previous, new));
            continue;
        }
        let n_pubs = live.len() as u64;
        let n_subs = subs.get(&meta.topic).copied().unwrap_or(0);
        if n_pubs == 0 && n_subs == 0 {
            let seen = last_seen.get(&meta.topic).copied().unwrap_or(0);
            let activity = seen.max(meta.kept_since_unix_ms);
            if now.saturating_sub(activity) >= TOPIC_STALE_AFTER_MS {
                dropped_types.push(meta.topic);
            }
        }
    }

    let mut dropped_metrics = Vec::new();
    for (name, seen) in &last_seen {
        if dropped_types.iter().any(|topic| topic == name) {
            continue;
        }
        if state.topic_types.contains(name) {
            continue;
        }
        let n_pubs = pubs.get(name).map(|ids| ids.len()).unwrap_or(0);
        let n_subs = subs.get(name).copied().unwrap_or(0);
        if n_pubs == 0
            && n_subs == 0
            && *seen > 0
            && now.saturating_sub(*seen) >= TOPIC_STALE_AFTER_MS
        {
            dropped_metrics.push(name.clone());
        }
    }

    for topic in &dropped_types {
        state.topic_types.forget(topic);
        state.metrics.forget(topic);
        log::info!("dropped stale topic {topic}");
        state.events.emit(
            "INFO",
            "topic-registry",
            format!("dropped stale topic {topic}"),
        );
    }
    for topic in &dropped_metrics {
        state.metrics.forget(topic);
        log::info!("dropped stale topic {topic}");
    }
    for (topic, previous, new) in replaced {
        log::info!("topic {topic} type replaced: {previous} -> {new}");
        state.events.emit(
            "INFO",
            "topic-registry",
            format!("topic {topic} type replaced: {previous} -> {new}"),
        );
    }
}

fn publisher_ids(state: &ConsoleState, topic: &str) -> HashSet<String> {
    state
        .topology
        .snapshot()
        .into_iter()
        .filter(|ep| ep.kind == EndpointKind::Publisher && ep.topic == topic)
        .map(|ep| ep.endpoint_id)
        .collect()
}

fn unix_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use super::{
        claim_topic_type, reap_stale_topics, topic_status, unix_ms, EndpointKind, RegisterOutcome,
        TOPIC_ACTIVE, TOPIC_IDLE, TOPIC_NO_PUBLISHER, TOPIC_ORPHAN, TOPIC_STALE_AFTER_MS,
    };
    use crate::broker::action_bus::ActionMetrics;
    use crate::broker::message_bus::MessageMetrics;
    use crate::broker::service_bus::ServiceMetrics;
    use crate::console::state::{BrokerEndpoints, ConsoleState};
    use crate::console::topic_registry::TYPE_CLAIM_GRACE_MS;
    use crate::discovery::DiscoverResponse;

    fn test_state() -> Arc<ConsoleState> {
        let discover: DiscoverResponse = serde_json::from_value(serde_json::json!({
            "brokerId": "test",
            "messageXsubPort": 1,
            "messageXpubPort": 2,
            "serviceFrontendPort": 3,
            "serviceBackendPort": 4,
            "actionFrontendPort": 5,
            "actionBackendPort": 6
        }))
        .expect("discover");
        ConsoleState::new(
            BrokerEndpoints {
                msg_xsub: "tcp://127.0.0.1:1".into(),
                msg_xpub: "tcp://127.0.0.1:2".into(),
                svc_fe: "tcp://127.0.0.1:3".into(),
                svc_be: "tcp://127.0.0.1:4".into(),
                act_fe: "tcp://127.0.0.1:5".into(),
                act_be: "tcp://127.0.0.1:6".into(),
                ws: "127.0.0.1:7".into(),
                web: "127.0.0.1:7".into(),
                discover,
            },
            MessageMetrics::new(),
            ServiceMetrics::new(),
            ActionMetrics::new(),
            #[cfg(feature = "demo-tank")]
            crate::tank::TankManager::new(crate::tank::TankEndpoints {
                message_xsub: "tcp://127.0.0.1:1".into(),
                message_xpub: "tcp://127.0.0.1:2".into(),
                service_frontend: "tcp://127.0.0.1:3".into(),
                service_backend: "tcp://127.0.0.1:4".into(),
                action_backend: "tcp://127.0.0.1:6".into(),
            }),
            false,
            true,
        )
    }

    #[test]
    fn status_follows_endpoints_then_traffic() {
        assert_eq!(topic_status(1, 1, false), TOPIC_ACTIVE);
        assert_eq!(topic_status(1, 0, true), TOPIC_IDLE);
        assert_eq!(topic_status(0, 2, true), TOPIC_NO_PUBLISHER);
        assert_eq!(topic_status(0, 0, false), TOPIC_ORPHAN);
    }

    #[test]
    fn reap_drops_quiet_topics_and_keeps_live_subscribers() {
        let state = test_state();
        let now = unix_ms();
        let stale = now.saturating_sub(TOPIC_STALE_AFTER_MS + 1);
        state.metrics.set_last_seen_for_test("/gone", stale);
        state.metrics.set_last_seen_for_test("/stay", stale);
        state
            .topology
            .register("sub-1", "listener", EndpointKind::Subscriber, "/stay");
        state
            .topic_types
            .register_claim("/typed", "pkg.A", stale, &HashSet::new());

        reap_stale_topics(&state);

        let left: Vec<_> = state.metrics.last_seen_by_topic().into_keys().collect();
        assert!(!left.iter().any(|name| name == "/gone"));
        assert!(left.iter().any(|name| name == "/stay"));
        assert!(state.topic_types.get("/typed").is_none());
    }

    #[test]
    fn claim_replaces_an_abandoned_type() {
        let state = test_state();
        let stale = unix_ms().saturating_sub(TYPE_CLAIM_GRACE_MS + 1);
        state
            .topic_types
            .register_claim("/imu", "pkg.A", stale, &HashSet::new());
        assert_eq!(
            claim_topic_type(&state, "/imu", "pkg.B"),
            RegisterOutcome::Replaced {
                previous: "pkg.A".into()
            }
        );
        assert_eq!(state.topic_types.get("/imu").as_deref(), Some("pkg.B"));
    }
}
