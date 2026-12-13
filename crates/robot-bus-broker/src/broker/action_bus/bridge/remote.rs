//! Peer DEALER links and the RemoteActions routing table.

pub(super) use crate::broker::rpc_link::{
    LinkKind, PeerLink, connect_peer, find_in_link, find_join_link, parse_fed_broker_id,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::super::broker::{GoalReply, extend_hops};

#[derive(Clone, Debug)]
pub(super) struct RemoteRoute {
    pub(super) peer_idx: usize,
    pub(super) origin_broker_id: String,
    pub(super) hop_path: String,
    pub(super) last_heartbeat: Instant,
}

/// action_name -> remote routes.
pub(super) struct RemoteActions {
    pub(super) by_action: HashMap<String, Vec<RemoteRoute>>,
}

impl RemoteActions {
    pub(super) fn new() -> Self {
        Self {
            by_action: HashMap::new(),
        }
    }

    pub(super) fn upsert(
        &mut self,
        action: String,
        peer_idx: usize,
        origin: String,
        hop: String,
        now: Instant,
    ) {
        let list = self.by_action.entry(action).or_default();
        if let Some(r) = list.iter_mut().find(|r| r.peer_idx == peer_idx) {
            r.origin_broker_id = origin;
            r.hop_path = hop;
            r.last_heartbeat = now;
        } else {
            list.push(RemoteRoute {
                peer_idx,
                origin_broker_id: origin,
                hop_path: hop,
                last_heartbeat: now,
            });
        }
    }

    /// Refresh heartbeats for `peer_idx`/`action`. Returns `true` if a route
    /// already existed (and was refreshed); `false` if the peer has no route
    /// for this action yet (caller may bootstrap from a direct HEARTBEAT).
    pub(super) fn heartbeat_peer(&mut self, peer_idx: usize, action: &str, now: Instant) -> bool {
        if let Some(list) = self.by_action.get_mut(action) {
            let mut found = false;
            for r in list.iter_mut().filter(|r| r.peer_idx == peer_idx) {
                r.last_heartbeat = now;
                found = true;
            }
            return found;
        }
        false
    }

    pub(super) fn remove_action_peer(&mut self, peer_idx: usize, action: &str) {
        if let Some(list) = self.by_action.get_mut(action) {
            list.retain(|r| r.peer_idx != peer_idx);
            if list.is_empty() {
                self.by_action.remove(action);
            }
        }
    }

    /// Drop every route learned over `peer_idx`. Returns `true` if any existed.
    pub(super) fn remove_peer(&mut self, peer_idx: usize) -> bool {
        let mut any = false;
        self.by_action.retain(|_, list| {
            let before = list.len();
            list.retain(|r| r.peer_idx != peer_idx);
            any |= list.len() != before;
            !list.is_empty()
        });
        any
    }

    /// `true` if `peer_idx` already has exactly this route for `action`.
    pub(super) fn has_route(&self, action: &str, peer_idx: usize, origin: &str, hop: &str) -> bool {
        self.by_action.get(action).is_some_and(|l| {
            l.iter().any(|r| {
                r.peer_idx == peer_idx && r.origin_broker_id == origin && r.hop_path == hop
            })
        })
    }

    pub(super) fn sweep_dead(&mut self, now: Instant, timeout: Duration) -> Vec<usize> {
        let mut touched_peers = Vec::new();
        let actions: Vec<String> = self.by_action.keys().cloned().collect();
        for act in actions {
            if let Some(list) = self.by_action.get_mut(&act) {
                let before = list.len();
                list.retain(|r| {
                    let alive = now.duration_since(r.last_heartbeat) <= timeout;
                    if !alive {
                        touched_peers.push(r.peer_idx);
                    }
                    alive
                });
                if list.is_empty() {
                    self.by_action.remove(&act);
                } else if list.len() != before {
                    // peer routes changed
                }
            }
        }
        touched_peers.sort_unstable();
        touched_peers.dedup();
        touched_peers
    }

    /// Offerings for re-advertisement: (action, origin, hop, via_peer_idx).
    pub(super) fn advertise_snapshot(&self, self_id: &str) -> Vec<(String, String, String, usize)> {
        let mut out = Vec::new();
        for (act, list) in &self.by_action {
            for r in list {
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
    pub(super) action: Vec<u8>,
    pub(super) goal_id: Vec<u8>,
    pub(super) body: Vec<u8>,
    pub(super) hop_path: String,
    pub(super) reply: GoalReply,
    pub(super) queued_at: Instant,
}

pub(in crate::broker::action_bus) fn is_fed_identity(identity: &[u8]) -> bool {
    parse_fed_broker_id(identity).is_some()
}
