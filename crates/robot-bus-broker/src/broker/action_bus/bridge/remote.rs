//! Peer DEALER links and the RemoteActions routing table.

pub(super) use crate::broker::rpc_link::{
    LinkKind, PeerLink, connect_peer, find_in_link, find_join_link, parse_fed_broker_id,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::super::broker::{GoalReply, extend_hops, hop_contains};

#[derive(Clone, Debug)]
struct RemoteRoute {
    peer_idx: usize,
    origin_broker_id: String,
    hop_path: String,
    last_heartbeat: Instant,
}

#[derive(Default)]
struct Routes {
    entries: Vec<RemoteRoute>,
    cursor: usize,
}

pub(super) struct RemoteActions {
    by_action: HashMap<String, Routes>,
}

impl RemoteActions {
    pub(super) fn new() -> Self {
        Self {
            by_action: HashMap::new(),
        }
    }

    pub(super) fn route_count(&self, action: &str) -> usize {
        self.by_action
            .get(action)
            .map_or(0, |routes| routes.entries.len())
    }

    pub(super) fn select_peer(&mut self, action: &str, hop_path: &str) -> Option<usize> {
        let routes = self.by_action.get_mut(action)?;
        let candidates: Vec<_> = routes
            .entries
            .iter()
            .filter(|r| {
                !hop_contains(hop_path, &r.origin_broker_id)
                    && !r
                        .hop_path
                        .split(',')
                        .any(|h| !h.is_empty() && hop_contains(hop_path, h))
            })
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let pick = routes.cursor % candidates.len();
        routes.cursor = (pick + 1) % candidates.len();
        Some(candidates[pick].peer_idx)
    }

    /// Refresh repeated advertisements without triggering another sync.
    pub(super) fn upsert(
        &mut self,
        action: &str,
        peer_idx: usize,
        origin: &str,
        hop: &str,
        now: Instant,
    ) -> bool {
        let routes = self.by_action.entry(action.to_owned()).or_default();
        if let Some(r) = routes.entries.iter_mut().find(|r| r.peer_idx == peer_idx) {
            r.last_heartbeat = now;
            if r.origin_broker_id == origin && r.hop_path == hop {
                return false;
            }
            r.origin_broker_id = origin.to_owned();
            r.hop_path = hop.to_owned();
        } else {
            routes.entries.push(RemoteRoute {
                peer_idx,
                origin_broker_id: origin.to_owned(),
                hop_path: hop.to_owned(),
                last_heartbeat: now,
            });
        }
        true
    }

    pub(super) fn heartbeat_peer(&mut self, peer_idx: usize, action: &str, now: Instant) {
        if let Some(route) = self
            .by_action
            .get_mut(action)
            .and_then(|routes| routes.entries.iter_mut().find(|r| r.peer_idx == peer_idx))
        {
            route.last_heartbeat = now;
        }
    }

    pub(super) fn remove_action_peer(&mut self, peer_idx: usize, action: &str) {
        if let Some(routes) = self.by_action.get_mut(action) {
            routes.entries.retain(|r| r.peer_idx != peer_idx);
            if routes.entries.is_empty() {
                self.by_action.remove(action);
            }
        }
    }

    /// Return the names whose worker counts changed. Removing an action also drops its cursor.
    fn retain(&mut self, mut keep: impl FnMut(&RemoteRoute) -> bool) -> Vec<String> {
        let mut changed = Vec::new();
        self.by_action.retain(|name, routes| {
            let before = routes.entries.len();
            routes.entries.retain(&mut keep);
            if before != routes.entries.len() {
                changed.push(name.clone());
            }
            !routes.entries.is_empty()
        });
        changed
    }

    pub(super) fn remove_peer(&mut self, peer_idx: usize) -> Vec<String> {
        self.retain(|r| r.peer_idx != peer_idx)
    }

    pub(super) fn sweep_dead(
        &mut self,
        now: Instant,
        timeout: Duration,
    ) -> (Vec<usize>, Vec<String>) {
        let mut peers = Vec::new();
        let changed = self.retain(|r| {
            let alive = now.duration_since(r.last_heartbeat) <= timeout;
            if !alive {
                peers.push(r.peer_idx);
            }
            alive
        });
        peers.sort_unstable();
        peers.dedup();
        (peers, changed)
    }

    /// Offerings for re-advertisement: (action, origin, hop, via_peer_idx).
    pub(super) fn advertise_snapshot(&self, self_id: &str) -> Vec<(String, String, String, usize)> {
        let mut out = Vec::new();
        for (act, list) in &self.by_action {
            for r in &list.entries {
                out.push((
                    act.clone(),
                    r.origin_broker_id.clone(),
                    extend_hops(&r.hop_path, self_id),
                    r.peer_idx,
                ));
            }
        }
        out
    }
}

pub(super) struct PendingGoal {
    pub(super) client_identity: Vec<u8>,
    pub(super) action: String,
    pub(super) goal_id: Vec<u8>,
    pub(super) body: Vec<u8>,
    pub(super) hop_path: String,
    pub(super) reply: GoalReply,
    pub(super) queued_at: Instant,
}

pub(in crate::broker::action_bus) fn is_fed_identity(identity: &[u8]) -> bool {
    parse_fed_broker_id(identity).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_actions_upsert_and_select() {
        let mut r = RemoteActions::new();
        let now = Instant::now();
        assert!(r.upsert("act.x", 0, "a", "a", now));
        assert!(!r.upsert("act.x", 0, "a", "a", now));
        r.upsert("act.x", 1, "c", "b,c", now);
        assert_eq!(r.select_peer("act.x", "a"), Some(1));
        assert_eq!(r.select_peer("act.x", "a,c"), None);
        assert_eq!(r.select_peer("act.x", "a,b"), None);
    }

    #[test]
    fn last_route_removal_resets_round_robin() {
        let mut r = RemoteActions::new();
        let now = Instant::now();
        for _ in 0..2 {
            for name in ["disconnect", "link", "timeout"] {
                r.upsert(name, 0, "a", "a", now);
                r.upsert(name, 1, "b", "b", now);
                assert_eq!(r.select_peer(name, "c"), Some(0));
                assert_eq!(r.select_peer(name, "c"), Some(1));
                assert_eq!(r.select_peer(name, "c"), Some(0));
                r.remove_action_peer(0, name);
                assert_eq!(r.route_count(name), 1);
                if name == "timeout" {
                    r.upsert(name, 2, "a", "a", now);
                }
            }
            r.remove_action_peer(1, "disconnect");
            r.remove_action_peer(1, "timeout");
            assert_eq!(r.remove_peer(1), ["link"]);
            let (peers, changed) =
                r.sweep_dead(now + Duration::from_secs(2), Duration::from_secs(1));
            assert_eq!(peers, [2]);
            assert_eq!(changed, ["timeout"]);
            assert!(r.by_action.is_empty());
        }
    }
}
