//! In-flight goal table and hop-path helpers.

use std::collections::HashMap;
use std::time::Instant;

use super::wire::MAX_GOALS;

/// A goal waiting for an available worker.
pub(super) struct PendingGoal {
    pub(super) client_identity: Vec<u8>,
    pub(super) action: Vec<u8>,
    pub(super) goal_id: Vec<u8>,
    pub(super) body: Vec<u8>,
    pub(super) queued_at: Instant,
}

/// Tracks an in-flight goal so that CANCEL and worker-death can be routed.
pub(crate) struct GoalEntry {
    pub(crate) client_identity: Vec<u8>,
    pub(crate) worker_identity: Vec<u8>,
    pub(crate) action: Vec<u8>,
    pub(crate) goal_id: Vec<u8>,
    /// Where FEEDBACK/RESULT should be delivered (federation).
    pub(crate) reply: GoalReply,
    /// If the goal was forwarded to a remote peer, its PeerLink index.
    pub(crate) via_peer: Option<usize>,
    /// When the goal was handed to a worker or peer.
    pub(crate) started: Instant,
}

/// Where goal replies are delivered.
#[derive(Clone, Debug)]
pub(crate) enum GoalReply {
    /// Local frontend client.
    Frontend,
    /// Federated peer identity on our backend ROUTER (inbound goal from that peer).
    FedBackend { identity: Vec<u8> },
    /// Goal that arrived on our own joining link (`peer_idx`); replies go back over its DEALER.
    FedDealer { peer_idx: usize },
}

/// goal_id -> GoalEntry. Drives CANCEL routing and worker-death recovery.
pub struct GoalTable {
    goals: HashMap<Vec<u8>, GoalEntry>,
}

impl GoalTable {
    pub fn new() -> Self {
        Self {
            goals: HashMap::new(),
        }
    }

    pub fn contains(&self, goal_id: &[u8]) -> bool {
        self.goals.contains_key(goal_id)
    }

    pub fn len(&self) -> usize {
        self.goals.len()
    }

    /// Whether a new goal `goal_id` can be tracked: not already in flight and below `MAX_GOALS`.
    pub(crate) fn can_accept(&self, goal_id: &[u8]) -> bool {
        !self.goals.contains_key(goal_id) && self.goals.len() < MAX_GOALS
    }

    #[allow(dead_code)]
    pub fn insert(
        &mut self,
        goal_id: Vec<u8>,
        client_identity: Vec<u8>,
        worker_identity: Vec<u8>,
        action: Vec<u8>,
    ) {
        let _ = self.insert_full(
            goal_id,
            client_identity,
            worker_identity,
            action,
            GoalReply::Frontend,
            None,
        );
    }

    /// Insert a new goal. Returns `false` if `goal_id` already exists or the table is full.
    pub(crate) fn try_insert_full(
        &mut self,
        goal_id: Vec<u8>,
        client_identity: Vec<u8>,
        worker_identity: Vec<u8>,
        action: Vec<u8>,
        reply: GoalReply,
        via_peer: Option<usize>,
        max_goals: usize,
    ) -> bool {
        if self.goals.contains_key(&goal_id) || self.goals.len() >= max_goals {
            return false;
        }
        self.goals.insert(
            goal_id.clone(),
            GoalEntry {
                client_identity,
                worker_identity,
                action,
                goal_id,
                reply,
                via_peer,
                started: Instant::now(),
            },
        );
        true
    }

    pub(crate) fn insert_full(
        &mut self,
        goal_id: Vec<u8>,
        client_identity: Vec<u8>,
        worker_identity: Vec<u8>,
        action: Vec<u8>,
        reply: GoalReply,
        via_peer: Option<usize>,
    ) {
        let inserted = self.try_insert_full(
            goal_id,
            client_identity,
            worker_identity,
            action,
            reply,
            via_peer,
            MAX_GOALS,
        );
        debug_assert!(inserted, "insert_full requires can_accept");
    }

    pub fn remove(&mut self, goal_id: &[u8]) -> Option<GoalEntry> {
        self.goals.remove(goal_id)
    }

    pub fn get(&self, goal_id: &[u8]) -> Option<&GoalEntry> {
        self.goals.get(goal_id)
    }

    /// Drop all goals owned by `worker_identity`, returning them so the broker
    /// can synthesize WORKER_DIED results back to each client.
    pub fn evict_worker(&mut self, worker_identity: &[u8]) -> Vec<GoalEntry> {
        self.drain_if(|e| e.worker_identity == worker_identity)
    }

    /// Drop all goals forwarded via `peer_idx`.
    pub(crate) fn evict_peer(&mut self, peer_idx: usize) -> Vec<GoalEntry> {
        self.drain_if(|e| e.via_peer == Some(peer_idx))
    }

    /// Drop goals that have run longer than `timeout`, returning them for reclaim.
    pub(crate) fn expire(&mut self, now: Instant, timeout: std::time::Duration) -> Vec<GoalEntry> {
        self.drain_if(|e| now.saturating_duration_since(e.started) > timeout)
    }

    /// Drop goals matching `pred`, returning them for reclaim.
    pub(crate) fn drain_if(&mut self, mut pred: impl FnMut(&GoalEntry) -> bool) -> Vec<GoalEntry> {
        let ids: Vec<Vec<u8>> = self
            .goals
            .iter()
            .filter(|(_, e)| pred(e))
            .map(|(k, _)| k.clone())
            .collect();
        let mut dropped = Vec::with_capacity(ids.len());
        for gid in ids {
            if let Some(e) = self.goals.remove(&gid) {
                dropped.push(e);
            }
        }
        dropped
    }
}

pub(crate) const HOP_SEP: char = ',';

pub(crate) fn hop_contains(hops: &str, broker_id: &str) -> bool {
    if broker_id.is_empty() {
        return false;
    }
    hops.split(HOP_SEP).any(|h| h == broker_id)
}

pub(crate) fn extend_hops(hops: &str, broker_id: &str) -> String {
    if hops.is_empty() {
        broker_id.to_string()
    } else {
        format!("{hops}{HOP_SEP}{broker_id}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn expire_drops_only_goals_older_than_the_timeout() {
        let mut table = GoalTable::new();
        for id in [b"old".as_slice(), b"new".as_slice()] {
            assert!(table.try_insert_full(
                id.to_vec(),
                b"c".to_vec(),
                b"w".to_vec(),
                b"act".to_vec(),
                GoalReply::Frontend,
                None,
                MAX_GOALS,
            ));
        }
        let now = Instant::now();
        table.goals.get_mut(b"old".as_slice()).unwrap().started = now - Duration::from_secs(10);

        let expired = table.expire(now, Duration::from_secs(5));
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].goal_id, b"old");
        assert!(table.contains(b"new"));
        assert!(!table.contains(b"old"));
    }
}
