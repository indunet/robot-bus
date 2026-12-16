//! Topic → protobuf type-name registry (control plane only).
//!
//! The first name is kept while a publisher that claimed it is still connected.
//! A later different name is recorded as a conflict. It replaces the kept name
//! once those publishers are gone and the original claim is older than
//! [`TYPE_CLAIM_GRACE_MS`]. [`crate::broker::graph::topic_lifecycle`] drops topics that have
//! no endpoints and no traffic.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Startup window during which a second type cannot replace the first.
///
/// Two nodes that come up together both register before topology does. The
/// first name stays for this long so that race does not flip the type.
pub const TYPE_CLAIM_GRACE_MS: u64 = 10_000;

/// Publisher first seen within this long of a conflicting registration.
///
/// Treated as part of the new claim, not as a defender of the kept type.
/// Covers `create_publisher` posting topology and type registration together.
pub const OWNER_FRESH_MS: u64 = 3_000;

/// What [`TopicTypeRegistry::register`] did with this name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegisterOutcome {
    /// First registration of this topic.
    Created,
    /// This name is already the kept type, or this conflict was already recorded.
    Unchanged,
    /// A new conflicting name was recorded. The kept type still has a publisher.
    Conflict { kept: String },
    /// The kept type had no defending publisher, so this name replaced it.
    Replaced { previous: String },
}

#[derive(Debug, Clone)]
pub struct TopicTypeMeta {
    pub topic: String,
    pub kept_since_unix_ms: u64,
    pub pending: Option<String>,
}

#[derive(Debug)]
struct Entry {
    type_name: String,
    conflicts: BTreeSet<String>,
    pending: Option<String>,
    kept_since_unix_ms: u64,
    /// Publisher endpoint id → first time it was seen, unix ms.
    seen_pubs: BTreeMap<String, u64>,
    /// Publishers that still defend `type_name`.
    owners: BTreeSet<String>,
}

impl Entry {
    fn created(type_name: &str, now_ms: u64, live: &HashSet<String>) -> Self {
        let mut entry = Self {
            type_name: type_name.to_string(),
            conflicts: BTreeSet::new(),
            pending: None,
            kept_since_unix_ms: now_ms,
            seen_pubs: BTreeMap::new(),
            owners: BTreeSet::new(),
        };
        entry.adopt_live(now_ms, live);
        entry
    }

    fn adopt_live(&mut self, now_ms: u64, live: &HashSet<String>) {
        for id in live {
            self.seen_pubs.entry(id.clone()).or_insert(now_ms);
            self.owners.insert(id.clone());
        }
    }

    fn install(&mut self, type_name: &str, now_ms: u64, live: &HashSet<String>) {
        self.type_name = type_name.to_string();
        self.conflicts.clear();
        self.pending = None;
        self.kept_since_unix_ms = now_ms;
        self.owners.clear();
        self.adopt_live(now_ms, live);
    }

    fn prune_absent(&mut self, live: &HashSet<String>) {
        self.seen_pubs.retain(|id, _| live.contains(id));
        self.owners.retain(|id| live.contains(id));
    }

    /// Drop publishers that showed up with the new claim.
    ///
    /// A long-lived publisher keeps the current type. If every remaining
    /// publisher is recent and the claim itself is past the startup grace,
    /// nobody is left defending the old type.
    fn release_fresh_owners(&mut self, now_ms: u64) {
        let fresh_after = now_ms.saturating_sub(OWNER_FRESH_MS);
        let has_older = self.owners.iter().any(|id| {
            self.seen_pubs
                .get(id)
                .is_some_and(|seen| *seen < fresh_after)
        });
        if has_older {
            self.owners.retain(|id| {
                self.seen_pubs
                    .get(id)
                    .is_some_and(|seen| *seen < fresh_after)
            });
            return;
        }
        let claim_is_old = now_ms.saturating_sub(self.kept_since_unix_ms) >= TYPE_CLAIM_GRACE_MS;
        if claim_is_old {
            self.owners.retain(|id| {
                self.seen_pubs
                    .get(id)
                    .is_some_and(|seen| *seen < fresh_after)
            });
        }
    }
}

/// Shared map of topic path → canonical protobuf type name (e.g. `sensor_msgs.msg.v1.Imu`).
#[derive(Debug, Default)]
pub struct TopicTypeRegistry {
    topics: Mutex<HashMap<String, Entry>>,
    // Remote hints follow active links, never acquire local ownership or grace periods.
    remote: Mutex<HashMap<String, BTreeSet<String>>>,
    local_changed: AtomicBool,
}

impl TopicTypeRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Keep the first type. A different name is a conflict and is recorded once.
    ///
    /// Does not look at live publishers. The broker control plane uses
    /// [`register_claim`](Self::register_claim), which can replace the kept type.
    pub fn register(&self, topic: &str, type_name: &str) -> RegisterOutcome {
        self.register_inner(topic, type_name, unix_ms(), None)
    }

    /// Register `type_name`, replacing the kept type when no publisher still defends it.
    pub fn register_claim(
        &self,
        topic: &str,
        type_name: &str,
        now_ms: u64,
        live_publisher_ids: &HashSet<String>,
    ) -> RegisterOutcome {
        self.register_inner(topic, type_name, now_ms, Some(live_publisher_ids))
    }

    fn register_inner(
        &self,
        topic: &str,
        type_name: &str,
        now_ms: u64,
        live_publisher_ids: Option<&HashSet<String>>,
    ) -> RegisterOutcome {
        let mut map = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(topic) {
            let live = live_publisher_ids.cloned().unwrap_or_default();
            map.insert(topic.to_string(), Entry::created(type_name, now_ms, &live));
            self.local_changed.store(true, Ordering::Release);
            return RegisterOutcome::Created;
        }
        let entry = map.get_mut(topic).expect("just checked");
        if let Some(live) = live_publisher_ids {
            entry.prune_absent(live);
        }
        if entry.type_name == type_name {
            if let Some(live) = live_publisher_ids {
                entry.pending = None;
                if !entry.conflicts.is_empty() {
                    entry.conflicts.clear();
                    self.local_changed.store(true, Ordering::Release);
                }
                entry.adopt_live(now_ms, live);
            }
            return RegisterOutcome::Unchanged;
        }
        if let Some(live) = live_publisher_ids {
            entry.release_fresh_owners(now_ms);
            let unowned = entry.owners.is_empty()
                && now_ms.saturating_sub(entry.kept_since_unix_ms) >= TYPE_CLAIM_GRACE_MS;
            if unowned {
                let previous = entry.type_name.clone();
                entry.install(type_name, now_ms, live);
                self.local_changed.store(true, Ordering::Release);
                return RegisterOutcome::Replaced { previous };
            }
        }
        let kept = entry.type_name.clone();
        entry.pending = Some(type_name.to_string());
        if entry.conflicts.insert(type_name.to_string()) {
            self.local_changed.store(true, Ordering::Release);
            log::warn!("topic type conflict: {topic} keeping {kept} ignoring {type_name}");
            RegisterOutcome::Conflict { kept }
        } else {
            RegisterOutcome::Unchanged
        }
    }

    /// Remember a publisher. One that arrives after a conflicting claim, and
    /// after the startup grace, does not defend the kept type.
    pub fn note_publisher(&self, topic: &str, endpoint_id: &str, now_ms: u64) {
        let mut map = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(topic) else {
            return;
        };
        entry
            .seen_pubs
            .entry(endpoint_id.to_string())
            .or_insert(now_ms);
        let within_grace = now_ms < entry.kept_since_unix_ms.saturating_add(TYPE_CLAIM_GRACE_MS);
        if entry.pending.is_none() || within_grace {
            entry.owners.insert(endpoint_id.to_string());
        }
    }

    pub fn clear_publisher(&self, topic: &str, endpoint_id: &str) {
        let mut map = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(topic) {
            entry.seen_pubs.remove(endpoint_id);
            entry.owners.remove(endpoint_id);
        }
    }

    /// If the kept type has no defending publisher left, install `pending`.
    pub fn promote_unowned(
        &self,
        topic: &str,
        now_ms: u64,
        live_publisher_ids: &HashSet<String>,
    ) -> Option<(String, String)> {
        let mut map = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get_mut(topic)?;
        entry.prune_absent(live_publisher_ids);
        let pending = entry.pending.clone()?;
        if !entry.owners.is_empty() {
            return None;
        }
        if now_ms.saturating_sub(entry.kept_since_unix_ms) < TYPE_CLAIM_GRACE_MS {
            return None;
        }
        let previous = entry.type_name.clone();
        entry.install(&pending, now_ms, live_publisher_ids);
        self.local_changed.store(true, Ordering::Release);
        Some((previous, pending))
    }

    pub fn forget(&self, topic: &str) -> bool {
        let removed = self
            .topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(topic)
            .is_some();
        if removed {
            self.local_changed.store(true, Ordering::Release);
        }
        removed
    }

    pub(crate) fn local_changed(&self) -> bool {
        self.local_changed.load(Ordering::Acquire)
    }

    /// Only the forwarder consumes this flag. Never re-export imported names as local.
    pub(crate) fn local_types(&self) -> Vec<(String, String)> {
        let map = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        self.local_changed.store(false, Ordering::Release);
        map.iter()
            .flat_map(|(topic, entry)| {
                std::iter::once(&entry.type_name)
                    .chain(&entry.conflicts)
                    .map(move |name| (topic.clone(), name.clone()))
            })
            .collect()
    }

    pub(crate) fn replace_remote(&self, types: HashMap<String, BTreeSet<String>>) {
        *self.remote.lock().unwrap_or_else(|e| e.into_inner()) = types;
    }

    pub fn contains(&self, topic: &str) -> bool {
        self.topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(topic)
            || self
                .remote
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(topic)
    }

    /// Local registrations win. For remote-only conflicts keep the order deterministic.
    fn resolve(
        local: Option<&Entry>,
        remote: Option<&BTreeSet<String>>,
    ) -> (Option<String>, Vec<String>) {
        let mut names = remote.cloned().unwrap_or_default();
        let primary = if let Some(entry) = local {
            names.extend(entry.conflicts.iter().cloned());
            names.remove(&entry.type_name);
            Some(entry.type_name.clone())
        } else {
            names.pop_first()
        };
        (primary, names.into_iter().collect())
    }

    pub(crate) fn resolved(&self, topic: &str) -> (Option<String>, Vec<String>) {
        let local = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        let remote = self.remote.lock().unwrap_or_else(|e| e.into_inner());
        Self::resolve(local.get(topic), remote.get(topic))
    }

    pub fn get(&self, topic: &str) -> Option<String> {
        self.resolved(topic).0
    }

    pub fn conflicts(&self, topic: &str) -> Vec<String> {
        self.resolved(topic).1
    }

    pub(crate) fn resolved_snapshot(
        &self,
    ) -> (HashMap<String, String>, HashMap<String, Vec<String>>) {
        let local = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        let remote = self.remote.lock().unwrap_or_else(|e| e.into_inner());
        let mut types = HashMap::new();
        let mut conflicts = HashMap::new();
        for topic in local
            .keys()
            .chain(remote.keys().filter(|t| !local.contains_key(*t)))
        {
            let (name, others) = Self::resolve(local.get(topic), remote.get(topic));
            if let Some(name) = name {
                types.insert(topic.clone(), name);
            }
            if !others.is_empty() {
                conflicts.insert(topic.clone(), others);
            }
        }
        (types, conflicts)
    }

    /// Kept names, sorted by topic.
    pub fn snapshot(&self) -> Vec<(String, String)> {
        let mut out: Vec<_> = self.resolved_snapshot().0.into_iter().collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn conflict_snapshot(&self) -> HashMap<String, Vec<String>> {
        self.resolved_snapshot().1
    }

    pub fn lifecycle_snapshot(&self) -> Vec<TopicTypeMeta> {
        let map = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<_> = map
            .iter()
            .map(|(topic, entry)| TopicTypeMeta {
                topic: topic.clone(),
                kept_since_unix_ms: entry.kept_since_unix_ms,
                pending: entry.pending.clone(),
            })
            .collect();
        out.sort_by(|a, b| a.topic.cmp(&b.topic));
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
    fn remote_names_are_never_republished_as_local_claims() {
        let registry = TopicTypeRegistry::new();
        registry.replace_remote(HashMap::from([(
            "/a".into(),
            BTreeSet::from(["pkg.C".into(), "pkg.A".into()]),
        )]));
        assert_eq!(registry.get("/a").as_deref(), Some("pkg.A"));
        assert_eq!(registry.conflicts("/a"), ["pkg.C"]);
        assert!(registry.local_types().is_empty());
        registry.register("/a", "pkg.C");
        assert!(registry.local_changed());
        assert_eq!(registry.get("/a").as_deref(), Some("pkg.C"));
        assert_eq!(registry.conflicts("/a"), ["pkg.A"]);
        assert_eq!(registry.local_types(), [("/a".into(), "pkg.C".into())]);
        assert!(!registry.local_changed());
        registry.forget("/a");
        assert!(registry.local_changed());
        assert!(registry.local_types().is_empty());
        assert_eq!(registry.get("/a").as_deref(), Some("pkg.A"));
        registry.replace_remote(HashMap::new());
        assert!(!registry.contains("/a"));
    }

    #[test]
    fn register_keeps_the_first_type_and_dedups_conflicts() {
        let r = TopicTypeRegistry::new();
        assert_eq!(r.register("/a", "pkg.A"), RegisterOutcome::Created);
        assert_eq!(r.get("/a").as_deref(), Some("pkg.A"));
        assert_eq!(r.register("/a", "pkg.A"), RegisterOutcome::Unchanged);
        assert_eq!(
            r.register("/a", "pkg.B"),
            RegisterOutcome::Conflict {
                kept: "pkg.A".into()
            }
        );
        assert_eq!(r.get("/a").as_deref(), Some("pkg.A"));
        assert_eq!(r.register("/a", "pkg.B"), RegisterOutcome::Unchanged);
        assert_eq!(r.conflicts("/a"), vec!["pkg.B".to_string()]);
    }

    #[test]
    fn claim_replaces_when_no_publisher_defends_the_old_type() {
        let r = TopicTypeRegistry::new();
        let none = HashSet::new();
        assert_eq!(
            r.register_claim("/a", "pkg.A", 1_000, &none),
            RegisterOutcome::Created
        );
        assert_eq!(
            r.register_claim("/a", "pkg.B", 1_000 + TYPE_CLAIM_GRACE_MS, &none),
            RegisterOutcome::Replaced {
                previous: "pkg.A".into()
            }
        );
        assert_eq!(r.get("/a").as_deref(), Some("pkg.B"));
        assert!(r.conflicts("/a").is_empty());
    }

    #[test]
    fn claim_keeps_the_type_while_its_publisher_is_connected() {
        let r = TopicTypeRegistry::new();
        let mut live = HashSet::new();
        live.insert("pub-old".into());
        r.register_claim("/a", "pkg.A", 1_000, &live);
        r.note_publisher("/a", "pub-new", 50_000);
        live.insert("pub-new".into());
        assert_eq!(
            r.register_claim("/a", "pkg.B", 50_100, &live),
            RegisterOutcome::Conflict {
                kept: "pkg.A".into()
            }
        );
        assert_eq!(r.get("/a").as_deref(), Some("pkg.A"));

        r.clear_publisher("/a", "pub-old");
        live.remove("pub-old");
        assert_eq!(
            r.promote_unowned("/a", 50_200, &live),
            Some(("pkg.A".into(), "pkg.B".into()))
        );
        assert_eq!(r.get("/a").as_deref(), Some("pkg.B"));
        assert!(r.conflicts("/a").is_empty());
    }

    #[test]
    fn startup_race_does_not_let_the_second_type_win() {
        let r = TopicTypeRegistry::new();
        let none = HashSet::new();
        r.register_claim("/a", "pkg.A", 1_000, &none);
        assert_eq!(
            r.register_claim("/a", "pkg.B", 1_100, &none),
            RegisterOutcome::Conflict {
                kept: "pkg.A".into()
            }
        );
        r.note_publisher("/a", "pub-a", 1_200);
        let live = HashSet::from(["pub-a".to_string()]);
        assert_eq!(r.promote_unowned("/a", 30_000, &live), None);
        assert_eq!(r.get("/a").as_deref(), Some("pkg.A"));
    }
}
