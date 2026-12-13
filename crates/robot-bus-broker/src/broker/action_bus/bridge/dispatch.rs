//! Goal dispatch, cancel, reply delivery, and pending-queue retry.

use super::{ActionMetrics, State};
use crate::broker::rpc_link;
use crate::zmq::{self, Socket};
use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::broker::{
    GoalEntry, GoalReply, GoalTable, build_client_reply, build_error_body, build_worker_cancel,
    build_worker_goal,
};
use super::protocol::{
    ERR_CANCELLED, ERR_GOAL_TIMEOUT, ERR_NO_GOAL, ERR_NO_WORKER, ERR_WORKER_DIED, KIND_CANCEL,
    KIND_GOAL, KIND_RESULT, MAX_PENDING,
};
use super::remote::{PeerLink, PendingGoal};

impl State {
    pub(super) fn dispatch_goal(
        &mut self,
        frontend: &Socket,
        backend: &Socket,
        frames: [&[u8]; 4],
        hop_path: &str,
        reply: GoalReply,
        metrics: Option<&Arc<ActionMetrics>>,
    ) -> Result<()> {
        let [client_id, action, goal_id, body] = frames;
        let Ok(name) = std::str::from_utf8(action) else {
            return Ok(());
        };
        // A duplicate goal_id would steal the earlier goal's replies.
        if !self.goals.can_accept(goal_id) || self.pending.iter().any(|p| p.goal_id == goal_id) {
            if let Some(m) = metrics {
                m.record_error(name, Some(goal_id));
            }
            return send_error_result(
                frontend,
                backend,
                &self.peers,
                &reply,
                client_id,
                action,
                goal_id,
                ERR_NO_GOAL,
            );
        }
        if self.try_dispatch_goal(
            backend, client_id, name, goal_id, body, hop_path, &reply, metrics,
        )? {
            return Ok(());
        }
        if self.pending.len() >= MAX_PENDING {
            if let Some(m) = metrics {
                m.record_error(name, None);
            }
            return send_error_result(
                frontend,
                backend,
                &self.peers,
                &reply,
                client_id,
                action,
                goal_id,
                ERR_NO_WORKER,
            );
        }
        self.pending.push_back(PendingGoal {
            client_identity: client_id.to_vec(),
            action: name.to_owned(),
            goal_id: goal_id.to_vec(),
            body: body.to_vec(),
            hop_path: hop_path.to_owned(),
            reply,
            queued_at: Instant::now(),
        });
        Ok(())
    }

    /// Both fresh and queued goals prefer a local worker, then a loop-free peer.
    fn try_dispatch_goal(
        &mut self,
        backend: &Socket,
        client_id: &[u8],
        name: &str,
        goal_id: &[u8],
        body: &[u8],
        hop_path: &str,
        reply: &GoalReply,
        metrics: Option<&Arc<ActionMetrics>>,
    ) -> Result<bool> {
        let action = name.as_bytes();
        let hops = if hop_path.is_empty() {
            &self.broker_id
        } else {
            hop_path
        };
        let (worker_id, via_peer) = if let Some(worker) = self.registry.select_worker(name) {
            (worker, None)
        } else if let Some(peer) = self.remote.select_peer(name, hops) {
            (Vec::new(), Some(peer))
        } else {
            return Ok(false);
        };
        self.goals.insert_full(
            goal_id.to_vec(),
            client_id.to_vec(),
            worker_id.clone(),
            action.to_vec(),
            reply.clone(),
            via_peer,
        );
        if let Some(m) = metrics {
            m.record_run_start(name, goal_id);
        }
        if let Some(idx) = via_peer {
            // The incoming path already includes this broker.
            self.peers[idx].send(
                backend,
                &[action, goal_id, KIND_GOAL, hops.as_bytes(), body],
            );
        } else {
            let fwd = build_worker_goal(&worker_id, client_id, action, goal_id, body);
            backend
                .send_multipart(fwd, 0)
                .context("backend send goal")?;
        }
        Ok(true)
    }

    pub(super) fn retry_pending(
        &mut self,
        frontend: &Socket,
        backend: &Socket,
        now: Instant,
        pending_timeout: Duration,
        metrics: Option<&Arc<ActionMetrics>>,
    ) -> Result<()> {
        // Visit each queued goal once, preserving its original deadline.
        for _ in 0..self.pending.len() {
            let req = self
                .pending
                .pop_front()
                .expect("queue length at start of pass");
            if self.goals.can_accept(&req.goal_id)
                && self.try_dispatch_goal(
                    backend,
                    &req.client_identity,
                    &req.action,
                    &req.goal_id,
                    &req.body,
                    &req.hop_path,
                    &req.reply,
                    metrics,
                )?
            {
                continue;
            }
            if now.duration_since(req.queued_at) > pending_timeout {
                if let Some(m) = metrics {
                    m.record_error(&req.action, None);
                }
                send_error_result(
                    frontend,
                    backend,
                    &self.peers,
                    &req.reply,
                    &req.client_identity,
                    req.action.as_bytes(),
                    &req.goal_id,
                    ERR_NO_WORKER,
                )?;
            } else {
                self.pending.push_back(req);
            }
        }
        Ok(())
    }
}

pub(super) fn handle_cancel(
    frontend: &Socket,
    backend: &Socket,
    peers: &mut [PeerLink],
    goals: &GoalTable,
    pending: &mut VecDeque<PendingGoal>,
    client_id: &[u8],
    action: &[u8],
    goal_id: &[u8],
    body: &[u8],
    reply: GoalReply,
    metrics: Option<&Arc<ActionMetrics>>,
) -> Result<()> {
    // Goal ids are chosen by clients, so only the client that sent the goal may cancel it.
    if let Some(pos) = pending
        .iter()
        .position(|p| p.goal_id == goal_id && p.client_identity == client_id)
    {
        let req = pending.remove(pos).expect("position just found");
        if let Some(m) = metrics {
            m.record_error(&req.action, Some(&req.goal_id));
            m.record_cancelled(&req.action);
        }
        send_error_result(
            frontend,
            backend,
            peers,
            &req.reply,
            &req.client_identity,
            req.action.as_bytes(),
            &req.goal_id,
            ERR_CANCELLED,
        )?;
        return Ok(());
    }
    if let Some(entry) = goals
        .get(goal_id)
        .filter(|e| e.client_identity == client_id)
    {
        if let Some(peer_idx) = entry.via_peer {
            let hop = ""; // cancel follows established goal; hop not needed for routing
            peers[peer_idx].send(
                backend,
                &[action, goal_id, KIND_CANCEL, hop.as_bytes(), body],
            );
        } else if !entry.worker_identity.is_empty() {
            let fwd = build_worker_cancel(&entry.worker_identity, client_id, action, goal_id, body);
            backend
                .send_multipart(fwd, 0)
                .context("backend send cancel")?;
        }
    } else {
        if let Some(m) = metrics {
            if let Ok(name) = std::str::from_utf8(action) {
                m.record_error(name, None);
            }
        }
        send_error_result(
            frontend,
            backend,
            peers,
            &reply,
            client_id,
            action,
            goal_id,
            ERR_NO_GOAL,
        )?;
    }
    Ok(())
}

pub(super) fn deliver_goal_reply(
    frontend: &Socket,
    backend: &Socket,
    peers: &[PeerLink],
    goals: &mut GoalTable,
    goal_id: &[u8],
    action: &[u8],
    kind: &[u8],
    body: &[u8],
    metrics: Option<&Arc<ActionMetrics>>,
) -> Result<()> {
    let Some(entry) = goals.get(goal_id) else {
        return Ok(());
    };
    match &entry.reply {
        GoalReply::Frontend => {
            let reply = build_client_reply(&entry.client_identity, action, goal_id, kind, body);
            frontend
                .send_multipart(reply, 0)
                .context("frontend send feedback/result")?;
        }
        GoalReply::FedBackend { identity } => {
            // Reply toward the peer that sent us the goal (via backend ROUTER).
            let _ = rpc_link::send_to_peer(
                backend,
                identity,
                &[
                    action, goal_id, kind, b"", // hop unused on return
                    body,
                ],
                zmq::DONTWAIT,
            );
        }
        GoalReply::FedDealer { peer_idx } => {
            peers[*peer_idx].send(backend, &[action, goal_id, kind, b"", body]);
        }
    }

    if kind == KIND_RESULT {
        goals.remove(goal_id);
        if let (Some(m), Ok(name)) = (metrics, std::str::from_utf8(action)) {
            m.record_run_ok(name, goal_id);
        }
    }
    Ok(())
}

pub(super) fn send_error_result(
    frontend: &Socket,
    backend: &Socket,
    peers: &[PeerLink],
    reply: &GoalReply,
    client_id: &[u8],
    action: &[u8],
    goal_id: &[u8],
    err_prefix: &[u8],
) -> Result<()> {
    let err = build_error_body(err_prefix, action);
    match reply {
        GoalReply::Frontend => {
            let msg = build_client_reply(client_id, action, goal_id, KIND_RESULT, &err);
            frontend
                .send_multipart(msg, 0)
                .context("frontend send error result")?;
        }
        GoalReply::FedBackend { identity } => {
            let _ = rpc_link::send_to_peer(
                backend,
                identity,
                &[action, goal_id, KIND_RESULT, b"", err.as_slice()],
                zmq::DONTWAIT,
            );
        }
        GoalReply::FedDealer { peer_idx } => {
            peers[*peer_idx].send(
                backend,
                &[action, goal_id, KIND_RESULT, b"", err.as_slice()],
            );
        }
    }
    Ok(())
}

/// Fail goals that ran longer than `goal_timeout`: answer `RPC_TIMEOUT`
/// and ask whoever runs the goal to cancel it. A late reply is dropped because the goal is
/// gone from the table. A zero `goal_timeout` disables the limit.
pub(super) fn expire_goals(
    frontend: &Socket,
    backend: &Socket,
    peers: &[PeerLink],
    goals: &mut GoalTable,
    now: Instant,
    goal_timeout: Duration,
    metrics: Option<&Arc<ActionMetrics>>,
) -> Result<()> {
    if goal_timeout.is_zero() {
        return Ok(());
    }
    for e in goals.expire(now, goal_timeout) {
        if let Some(m) = metrics {
            m.record_error(&String::from_utf8_lossy(&e.action), Some(&e.goal_id));
        }
        if let Some(peer_idx) = e.via_peer {
            peers[peer_idx].send(backend, &[&e.action, &e.goal_id, KIND_CANCEL, b"", b""]);
        } else if !e.worker_identity.is_empty() {
            let cancel = build_worker_cancel(
                &e.worker_identity,
                &e.client_identity,
                &e.action,
                &e.goal_id,
                b"",
            );
            let _ = backend.send_multipart(cancel, zmq::DONTWAIT);
        }
        send_error_result(
            frontend,
            backend,
            peers,
            &e.reply,
            &e.client_identity,
            &e.action,
            &e.goal_id,
            ERR_GOAL_TIMEOUT,
        )?;
    }
    Ok(())
}

pub(super) fn send_died_results(
    frontend: &Socket,
    backend: &Socket,
    peers: &[PeerLink],
    dropped: Vec<GoalEntry>,
    metrics: Option<&Arc<ActionMetrics>>,
) -> Result<()> {
    for e in dropped {
        if let Some(m) = metrics {
            let name = String::from_utf8_lossy(&e.action);
            m.record_error(&name, Some(&e.goal_id));
        }
        let err = build_error_body(ERR_WORKER_DIED, &e.action);
        match &e.reply {
            GoalReply::Frontend => {
                let reply = build_client_reply(
                    &e.client_identity,
                    &e.action,
                    &e.goal_id,
                    KIND_RESULT,
                    &err,
                );
                frontend
                    .send_multipart(reply, 0)
                    .context("frontend send worker-died")?;
            }
            GoalReply::FedBackend { identity } => {
                let _ = rpc_link::send_to_peer(
                    backend,
                    identity,
                    &[
                        e.action.as_slice(),
                        e.goal_id.as_slice(),
                        KIND_RESULT,
                        b"",
                        err.as_slice(),
                    ],
                    zmq::DONTWAIT,
                );
            }
            GoalReply::FedDealer { peer_idx } => {
                peers[*peer_idx].send(
                    backend,
                    &[
                        e.action.as_slice(),
                        e.goal_id.as_slice(),
                        KIND_RESULT,
                        b"",
                        err.as_slice(),
                    ],
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super::broker::{extend_hops, hop_contains};

    #[test]
    fn hop_helpers() {
        assert!(hop_contains("a,b", "b"));
        assert_eq!(extend_hops("a", "b"), "a,b");
    }
}
