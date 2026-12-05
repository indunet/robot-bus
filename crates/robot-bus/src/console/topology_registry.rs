//! Best-effort endpoint registry for console topology (control plane only).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long an endpoint may sit without refresh before expiry.
pub const ENDPOINT_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointKind {
    Publisher,
    Subscriber,
    ServiceClient,
    ServiceServer,
    ActionClient,
    ActionServer,
}

impl EndpointKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Publisher => "publisher",
            Self::Subscriber => "subscriber",
            Self::ServiceClient => "service_client",
            Self::ServiceServer => "service_server",
            Self::ActionClient => "action_client",
            Self::ActionServer => "action_server",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "publisher" | "pub" => Some(Self::Publisher),
            "subscriber" | "sub" => Some(Self::Subscriber),
            "service_client" | "svc_client" => Some(Self::ServiceClient),
            "service_server" | "svc_server" => Some(Self::ServiceServer),
            "action_client" | "act_client" => Some(Self::ActionClient),
            "action_server" | "act_server" => Some(Self::ActionServer),
            _ => None,
        }
    }

    /// Intermediate hub in the snapshot: `topic` / `service` / `action`.
    pub fn hub_kind(self) -> &'static str {
        match self {
            Self::Publisher | Self::Subscriber => "topic",
            Self::ServiceClient | Self::ServiceServer => "service",
            Self::ActionClient | Self::ActionServer => "action",
        }
    }

    /// True when the process node is the snapshot-edge source (emits toward the hub).
    pub fn process_is_source(self) -> bool {
        matches!(
            self,
            Self::Publisher | Self::ServiceClient | Self::ActionClient
        )
    }

    pub fn is_pubsub(self) -> bool {
        matches!(self, Self::Publisher | Self::Subscriber)
    }
}

#[derive(Debug, Clone)]
pub struct EndpointRecord {
    pub endpoint_id: String,
    pub node_name: String,
    pub kind: EndpointKind,
    pub topic: String,
    pub last_seen: Instant,
    pub last_seen_unix_ms: u64,
}

#[derive(Debug, Clone)]
pub struct TopologyGraphNode {
    pub id: String,
    pub kind: &'static str,
    pub label: String,
    pub type_name: Option<String>,
    pub msg_per_sec: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct TopologyGraphEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    pub kind: &'static str,
    pub topic: String,
}

#[derive(Debug, Clone)]
pub struct TopologyGraph {
    pub nodes: Vec<TopologyGraphNode>,
    pub edges: Vec<TopologyGraphEdge>,
}

/// Build the console topology graph from live endpoints plus optional rates.
///
/// `topic_ops` / `service_ops` / `action_ops` are ops-per-second keyed by name
/// (topic `msg_per_sec`, service `calls_per_sec`, action `runs_per_sec`).
pub fn build_topology_graph(
    endpoints: &[EndpointRecord],
    type_map: &HashMap<String, String>,
    topic_ops: &HashMap<String, f64>,
    service_ops: &HashMap<String, f64>,
    action_ops: &HashMap<String, f64>,
) -> TopologyGraph {
    let mut process_names: HashSet<String> = HashSet::new();
    let mut topic_names: HashSet<String> = HashSet::new();
    let mut service_names: HashSet<String> = HashSet::new();
    let mut action_names: HashSet<String> = HashSet::new();
    let mut edges = Vec::with_capacity(endpoints.len());

    for ep in endpoints {
        process_names.insert(ep.node_name.clone());
        match ep.kind.hub_kind() {
            "service" => {
                service_names.insert(ep.topic.clone());
            }
            "action" => {
                action_names.insert(ep.topic.clone());
            }
            _ => {
                topic_names.insert(ep.topic.clone());
            }
        }
        let process_id = format!("node:{}", ep.node_name);
        let hub_id = format!("{}:{}", ep.kind.hub_kind(), ep.topic);
        let (source, target) = if ep.kind.process_is_source() {
            (process_id, hub_id)
        } else {
            (hub_id, process_id)
        };
        edges.push(TopologyGraphEdge {
            id: ep.endpoint_id.clone(),
            source,
            target,
            kind: ep.kind.as_str(),
            topic: ep.topic.clone(),
        });
    }

    for name in topic_ops.keys().chain(type_map.keys()) {
        topic_names.insert(name.clone());
    }
    for name in service_ops.keys() {
        service_names.insert(name.clone());
    }
    for name in action_ops.keys() {
        action_names.insert(name.clone());
    }

    let mut nodes = Vec::new();
    let mut process_sorted: Vec<_> = process_names.into_iter().collect();
    process_sorted.sort();
    for name in process_sorted {
        nodes.push(TopologyGraphNode {
            id: format!("node:{name}"),
            kind: "process",
            label: name,
            type_name: None,
            msg_per_sec: None,
        });
    }

    let mut topic_sorted: Vec<_> = topic_names.into_iter().collect();
    topic_sorted.sort();
    for name in topic_sorted {
        nodes.push(TopologyGraphNode {
            id: format!("topic:{name}"),
            kind: "topic",
            label: name.clone(),
            type_name: type_map.get(&name).cloned(),
            msg_per_sec: topic_ops.get(&name).copied(),
        });
    }

    let mut service_sorted: Vec<_> = service_names.into_iter().collect();
    service_sorted.sort();
    for name in service_sorted {
        nodes.push(TopologyGraphNode {
            id: format!("service:{name}"),
            kind: "service",
            label: name.clone(),
            type_name: None,
            msg_per_sec: service_ops.get(&name).copied(),
        });
    }

    let mut action_sorted: Vec<_> = action_names.into_iter().collect();
    action_sorted.sort();
    for name in action_sorted {
        nodes.push(TopologyGraphNode {
            id: format!("action:{name}"),
            kind: "action",
            label: name.clone(),
            type_name: None,
            msg_per_sec: action_ops.get(&name).copied(),
        });
    }

    TopologyGraph { nodes, edges }
}

#[derive(Debug, Default)]
struct TopologyInner {
    endpoints: HashMap<String, EndpointRecord>,
    /// Subscriber topics removed by [`TopologyRegistry::sweep_expired`].
    pending_demand: HashSet<String>,
    /// `(topic, endpoint_id)` for publishers removed by the sweep.
    pending_publishers: Vec<(String, String)>,
    /// Bumped when the set of live subscribers changes. Heartbeats and publisher
    /// updates leave it alone, so a demand message and a snapshot can be ordered.
    demand_revision: u64,
}

impl TopologyInner {
    fn bump_demand(&mut self) {
        self.demand_revision = self.demand_revision.saturating_add(1);
    }
}

/// True when this register changes who is subscribed, not just `last_seen`.
fn subscriber_set_changed(prev: Option<&EndpointRecord>, kind: EndpointKind, topic: &str) -> bool {
    match prev {
        None => kind == EndpointKind::Subscriber,
        Some(old) => {
            let was = old.kind == EndpointKind::Subscriber;
            let now = kind == EndpointKind::Subscriber;
            was != now || (now && old.topic != topic)
        }
    }
}

/// Shared map of live endpoints registered by clients.
#[derive(Debug, Default)]
pub struct TopologyRegistry {
    inner: Mutex<TopologyInner>,
}

impl TopologyRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TopologyInner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Upsert an endpoint and refresh `last_seen`.
    ///
    /// A new subscriber, a subscriber that moves to another topic, or a kind
    /// change into or out of `subscriber` bumps [`Self::subscriber_demand`]'s
    /// revision. Refreshing the same subscriber does not.
    pub fn register(&self, endpoint_id: &str, node_name: &str, kind: EndpointKind, topic: &str) {
        let now = Instant::now();
        let mut inner = self.lock();
        let changed = subscriber_set_changed(inner.endpoints.get(endpoint_id), kind, topic);
        inner.endpoints.insert(
            endpoint_id.to_string(),
            EndpointRecord {
                endpoint_id: endpoint_id.to_string(),
                node_name: node_name.to_string(),
                kind,
                topic: topic.to_string(),
                last_seen: now,
                last_seen_unix_ms: unix_ms(),
            },
        );
        if changed {
            inner.bump_demand();
        }
    }

    pub fn unregister(&self, endpoint_id: &str) -> Option<EndpointRecord> {
        let mut inner = self.lock();
        let removed = inner.endpoints.remove(endpoint_id)?;
        if removed.kind == EndpointKind::Subscriber {
            inner.bump_demand();
        }
        Some(removed)
    }

    /// Drop endpoints that have not refreshed within [`ENDPOINT_TTL`].
    ///
    /// Expired subscribers are queued for [`Self::take_pending_demand_topics`].
    /// Expired publishers are queued for [`Self::take_expired_publishers`].
    pub fn sweep_expired(&self) -> Vec<EndpointRecord> {
        let mut inner = self.lock();
        let mut removed = Vec::new();
        inner.endpoints.retain(|_, rec| {
            if rec.last_seen.elapsed() < ENDPOINT_TTL {
                true
            } else {
                removed.push(rec.clone());
                false
            }
        });
        for rec in &removed {
            match rec.kind {
                EndpointKind::Subscriber => {
                    inner.pending_demand.insert(rec.topic.clone());
                    inner.bump_demand();
                }
                EndpointKind::Publisher => {
                    inner
                        .pending_publishers
                        .push((rec.topic.clone(), rec.endpoint_id.clone()));
                }
                _ => {}
            }
        }
        removed
    }

    /// Subscriber topics whose count changed because an endpoint expired.
    pub fn take_pending_demand_topics(&self) -> Vec<String> {
        self.lock().pending_demand.drain().collect()
    }

    /// Drop a topic from the pending-demand set. Explicit register/unregister
    /// publishes that topic itself, so the sweep queue must not send it again.
    pub fn forget_pending_demand(&self, topic: &str) {
        self.lock().pending_demand.remove(topic);
    }

    /// Publishers removed by a sweep since the previous take.
    pub fn take_expired_publishers(&self) -> Vec<(String, String)> {
        let mut inner = self.lock();
        std::mem::take(&mut inner.pending_publishers)
    }

    /// Move `last_seen` backward so unit tests can expire an endpoint without waiting.
    #[cfg(test)]
    pub fn backdate(&self, endpoint_id: &str, age: Duration) {
        let mut inner = self.lock();
        if let Some(rec) = inner.endpoints.get_mut(endpoint_id) {
            if let Some(at) = Instant::now().checked_sub(age) {
                rec.last_seen = at;
            }
        }
    }

    /// Live endpoints after TTL sweep, sorted by topic then node.
    pub fn snapshot(&self) -> Vec<EndpointRecord> {
        self.sweep_expired();
        let inner = self.lock();
        let mut out: Vec<_> = inner.endpoints.values().cloned().collect();
        out.sort_by(|a, b| {
            a.topic
                .cmp(&b.topic)
                .then(a.node_name.cmp(&b.node_name))
                .then(a.endpoint_id.cmp(&b.endpoint_id))
        });
        out
    }

    /// Count live publishers and subscribers for a topic (after sweep).
    pub fn counts_for_topic(&self, topic: &str) -> (u64, u64) {
        self.sweep_expired();
        let inner = self.lock();
        let mut pubs = 0u64;
        let mut subs = 0u64;
        for rec in inner.endpoints.values() {
            if rec.topic != topic {
                continue;
            }
            match rec.kind {
                EndpointKind::Publisher => pubs += 1,
                EndpointKind::Subscriber => subs += 1,
                _ => {}
            }
        }
        (pubs, subs)
    }

    /// Live subscriber count for `topic` and the demand revision, after a TTL sweep.
    ///
    /// The pair is read under one lock, so it describes a single subscriber set.
    /// `revision` advances only when that set changes.
    pub fn subscriber_demand(&self, topic: &str) -> (u64, u32) {
        self.sweep_expired();
        let inner = self.lock();
        let subscribers = inner
            .endpoints
            .values()
            .filter(|rec| rec.topic == topic && rec.kind == EndpointKind::Subscriber)
            .count() as u32;
        (inner.demand_revision, subscribers)
    }

    /// Topics with at least one live subscriber, sorted by name, plus the demand revision.
    ///
    /// Topics with zero subscribers are omitted. An empty list is a valid snapshot:
    /// the revision still tells a bridge whether this view is newer than the last one.
    pub fn subscriber_demand_snapshot(&self) -> (u64, Vec<(String, u32)>) {
        self.sweep_expired();
        let inner = self.lock();
        let mut counts: HashMap<String, u32> = HashMap::new();
        for rec in inner.endpoints.values() {
            if rec.kind != EndpointKind::Subscriber {
                continue;
            }
            *counts.entry(rec.topic.clone()).or_default() += 1;
        }
        let mut topics: Vec<_> = counts.into_iter().collect();
        topics.sort_by(|a, b| a.0.cmp(&b.0));
        (inner.demand_revision, topics)
    }

    /// Publisher/subscriber counts keyed by topic (after sweep).
    ///
    /// Service / action endpoints are ignored so Topics table counts stay pub/sub.
    pub fn counts_by_topic(&self) -> HashMap<String, (u64, u64)> {
        self.sweep_expired();
        let inner = self.lock();
        let mut out: HashMap<String, (u64, u64)> = HashMap::new();
        for rec in inner.endpoints.values() {
            if !rec.kind.is_pubsub() {
                continue;
            }
            let entry = out.entry(rec.topic.clone()).or_insert((0, 0));
            match rec.kind {
                EndpointKind::Publisher => entry.0 += 1,
                EndpointKind::Subscriber => entry.1 += 1,
                _ => {}
            }
        }
        out
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_counts_and_unregister() {
        let r = TopologyRegistry::new();
        r.register("e1", "talker", EndpointKind::Publisher, "/imu");
        r.register("e2", "listener", EndpointKind::Subscriber, "/imu");
        assert_eq!(r.counts_for_topic("/imu"), (1, 1));
        assert!(r.unregister("e1").is_some());
        assert_eq!(r.counts_for_topic("/imu"), (0, 1));
    }

    #[test]
    fn parse_kind() {
        assert_eq!(
            EndpointKind::parse("publisher"),
            Some(EndpointKind::Publisher)
        );
        assert_eq!(EndpointKind::parse("SUB"), Some(EndpointKind::Subscriber));
        assert_eq!(
            EndpointKind::parse("service_server"),
            Some(EndpointKind::ServiceServer)
        );
        assert_eq!(
            EndpointKind::parse("SVC_CLIENT"),
            Some(EndpointKind::ServiceClient)
        );
        assert_eq!(
            EndpointKind::parse("action_server"),
            Some(EndpointKind::ActionServer)
        );
        assert_eq!(
            EndpointKind::parse("act_client"),
            Some(EndpointKind::ActionClient)
        );
        assert_eq!(EndpointKind::parse("nope"), None);
    }

    #[test]
    fn counts_by_topic_ignores_service_and_action() {
        let r = TopologyRegistry::new();
        r.register("e1", "talker", EndpointKind::Publisher, "/imu");
        r.register("e2", "worker", EndpointKind::ServiceServer, "/set_bool");
        r.register("e3", "caller", EndpointKind::ServiceClient, "/set_bool");
        r.register("e4", "worker", EndpointKind::ActionServer, "/fibonacci");
        let counts = r.counts_by_topic();
        assert_eq!(counts.get("/imu"), Some(&(1, 0)));
        assert!(!counts.contains_key("/set_bool"));
        assert!(!counts.contains_key("/fibonacci"));
        assert_eq!(r.counts_for_topic("/set_bool"), (0, 0));
    }

    #[test]
    fn graph_wires_service_client_to_server() {
        let r = TopologyRegistry::new();
        r.register("e1", "caller", EndpointKind::ServiceClient, "/set_bool");
        r.register("e2", "worker", EndpointKind::ServiceServer, "/set_bool");
        let mut svc_ops = HashMap::new();
        svc_ops.insert("/set_bool".into(), 3.0);
        let g = build_topology_graph(
            &r.snapshot(),
            &HashMap::new(),
            &HashMap::new(),
            &svc_ops,
            &HashMap::new(),
        );
        assert!(
            g.nodes
                .iter()
                .any(|n| n.id == "node:caller" && n.kind == "process")
        );
        assert!(g.nodes.iter().any(|n| n.id == "node:worker"));
        let hub = g
            .nodes
            .iter()
            .find(|n| n.kind == "service" && n.label == "/set_bool")
            .expect("service hub");
        assert_eq!(hub.msg_per_sec, Some(3.0));
        let kinds: Vec<_> = g.edges.iter().map(|e| e.kind).collect();
        assert!(kinds.contains(&"service_client"));
        assert!(kinds.contains(&"service_server"));
        let client = g.edges.iter().find(|e| e.kind == "service_client").unwrap();
        assert_eq!(client.source, "node:caller");
        assert_eq!(client.target, "service:/set_bool");
        let server = g.edges.iter().find(|e| e.kind == "service_server").unwrap();
        assert_eq!(server.source, "service:/set_bool");
        assert_eq!(server.target, "node:worker");
    }

    #[test]
    fn sweep_queues_expired_subscribers_and_publishers() {
        let r = TopologyRegistry::new();
        r.register("pub", "talker", EndpointKind::Publisher, "/imu");
        r.register("sub", "listener", EndpointKind::Subscriber, "/imu");
        r.register("sub-live", "listener", EndpointKind::Subscriber, "/cam");
        r.register("svc", "worker", EndpointKind::ServiceServer, "/set_bool");
        let age = ENDPOINT_TTL + Duration::from_secs(1);
        r.backdate("pub", age);
        r.backdate("sub", age);
        r.backdate("svc", age);

        let removed = r.sweep_expired();
        let mut ids: Vec<_> = removed.iter().map(|rec| rec.endpoint_id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["pub", "sub", "svc"]);

        let mut demand = r.take_pending_demand_topics();
        demand.sort();
        assert_eq!(demand, vec!["/imu".to_string()]);

        let mut publishers = r.take_expired_publishers();
        publishers.sort();
        assert_eq!(publishers, vec![("/imu".to_string(), "pub".to_string())]);

        assert_eq!(r.counts_for_topic("/imu"), (0, 0));
        assert_eq!(r.counts_for_topic("/cam"), (0, 1));
        assert!(r.take_pending_demand_topics().is_empty());
    }

    #[test]
    fn forget_pending_demand_drops_the_topic() {
        let r = TopologyRegistry::new();
        r.register("sub", "listener", EndpointKind::Subscriber, "/imu");
        r.backdate("sub", ENDPOINT_TTL + Duration::from_secs(1));
        r.sweep_expired();
        r.forget_pending_demand("/imu");
        assert!(r.take_pending_demand_topics().is_empty());
    }

    #[test]
    fn demand_revision_tracks_the_subscriber_set_only() {
        let r = TopologyRegistry::new();
        assert_eq!(r.subscriber_demand("/imu"), (0, 0));

        r.register("pub", "talker", EndpointKind::Publisher, "/imu");
        r.register("pub", "talker", EndpointKind::Publisher, "/imu");
        assert_eq!(r.subscriber_demand("/imu"), (0, 0));

        r.register("sub", "listener", EndpointKind::Subscriber, "/imu");
        assert_eq!(r.subscriber_demand("/imu"), (1, 1));
        r.register("sub", "listener-renamed", EndpointKind::Subscriber, "/imu");
        assert_eq!(r.subscriber_demand("/imu"), (1, 1));

        r.register("sub2", "listener", EndpointKind::Subscriber, "/imu");
        assert_eq!(r.subscriber_demand("/imu"), (2, 2));
        r.unregister("pub");
        assert_eq!(r.subscriber_demand("/imu"), (2, 2));

        r.register("sub", "listener", EndpointKind::Subscriber, "/cam");
        assert_eq!(r.subscriber_demand("/cam"), (3, 1));
        assert_eq!(r.subscriber_demand("/imu"), (3, 1));

        assert!(r.unregister("sub2").is_some());
        assert_eq!(r.subscriber_demand("/imu"), (4, 0));

        r.register("sub2", "listener", EndpointKind::Subscriber, "/imu");
        let (before, _) = r.subscriber_demand("/imu");
        r.backdate("sub2", ENDPOINT_TTL + Duration::from_secs(1));
        r.backdate("pub", ENDPOINT_TTL + Duration::from_secs(1));
        let (after, n) = r.subscriber_demand("/imu");
        assert_eq!(n, 0);
        assert_eq!(
            after,
            before + 1,
            "publisher expiry must not bump the revision"
        );
    }

    #[test]
    fn demand_snapshot_lists_only_live_subscribers() {
        let r = TopologyRegistry::new();
        r.register("pub", "talker", EndpointKind::Publisher, "/quiet");
        r.register("a1", "listener", EndpointKind::Subscriber, "/cam");
        r.register("a2", "listener", EndpointKind::Subscriber, "/cam");
        r.register("b", "listener", EndpointKind::Subscriber, "/imu");
        let (revision, topics) = r.subscriber_demand_snapshot();
        assert!(revision >= 1);
        assert_eq!(
            topics,
            vec![("/cam".to_string(), 2), ("/imu".to_string(), 1)]
        );

        r.unregister("a1");
        r.unregister("a2");
        r.unregister("b");
        let (revision, topics) = r.subscriber_demand_snapshot();
        assert!(revision >= 1);
        assert!(topics.is_empty());
    }
}
