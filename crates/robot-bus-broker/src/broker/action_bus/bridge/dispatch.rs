//! Goal dispatch, cancel, reply delivery, and pending-queue retry.

use crate::zmq::{self, Socket};
use anyhow::{Context, Result};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use super::super::broker::{
    GoalEntry, GoalReply, GoalTable, WorkerRegistry, build_client_reply, build_error_body,
    build_worker_cancel, build_worker_goal, extend_hops, hop_contains,
};
use super::protocol::{
    ERR_CANCELLED, ERR_GOAL_TIMEOUT, ERR_NO_GOAL, ERR_NO_WORKER, ERR_WORKER_DIED, KIND_CANCEL,
    KIND_GOAL, KIND_RESULT, MAX_PENDING,
};
use super::remote::{PeerLink, PendingGoal, RemoteActions, RemoteRoute};

pub(super) fn select_remote<'a>(
    remote: &'a RemoteActions,
    remote_rr: &mut HashMap<String, usize>,
    action: &str,
    hop_path: &str,
) -> Option<&'a RemoteRoute> {
    let list = remote.by_action.get(action)?;
    let candidates: Vec<usize> = list
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            !hop_contains(hop_path, &r.origin_broker_id)
                && !r
                    .hop_path
                    .split(',')
                    .any(|h| !h.is_empty() && hop_contains(hop_path, h))
        })
        .map(|(i, _)| i)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let cursor = remote_rr.entry(action.to_string()).or_insert(0);
    let pick = candidates[*cursor % candidates.len()];
    *cursor = (*cursor + 1) % candidates.len();
    Some(&list[pick])
}

pub(super) fn dispatch_goal(
    frontend: &Socket,
    backend: &Socket,
    peers: &mut [PeerLink],
    registry: &mut WorkerRegistry,
    remote: &mut RemoteActions,
    goals: &mut GoalTable,
    pending: &mut VecDeque<PendingGoal>,
    remote_rr: &mut HashMap<String, usize>,
    broker_id: &str,
    client_id: &[u8],
    action: &[u8],
    goal_id: &[u8],
    body: &[u8],
    hop_path: &str,
    reply: GoalReply,
    metrics: Option<&std::sync::Arc<crate::broker::action_bus::ActionMetrics>>,
) -> Result<()> {
    let act_str = match std::str::from_utf8(action) {
        Ok(s) => s.to_string(),
        Err(_) => return Ok(()),
    };
    // A duplicate goal_id would steal the earlier goal's replies; reject it so the client unblocks.
    if !goals.can_accept(goal_id) || pending.iter().any(|p| p.goal_id == goal_id) {
        if let Some(m) = metrics {
            m.record_error(&act_str, Some(goal_id));
        }
        return send_error_result(
            frontend,
            backend,
            peers,
            &reply,
            client_id,
            action,
            goal_id,
            ERR_NO_GOAL,
        );
    }
    let hops_for_select = if hop_path.is_empty() {
        broker_id.to_string()
    } else {
        hop_path.to_string()
    };

    // Local first.
    if registry.worker_count(&act_str) > 0 {
        if let Some(worker_id) = registry.select_worker(&act_str) {
            goals.insert_full(
                goal_id.to_vec(),
                client_id.to_vec(),
                worker_id.clone(),
                action.to_vec(),
                clone_reply(&reply),
                None,
            );
            if let Some(m) = metrics {
                m.record_run_start(&act_str, goal_id);
            }
            let fwd = build_worker_goal(&worker_id, client_id, action, goal_id, body);
            backend
                .send_multipart(fwd, 0)
                .context("backend send goal")?;
            return Ok(());
        }
    }

    // Remote.
    if let Some(route) = select_remote(remote, remote_rr, &act_str, &hops_for_select) {
        let peer_idx = route.peer_idx;
        let out_hop = extend_hops(&hops_for_select, broker_id);
        goals.insert_full(
            goal_id.to_vec(),
            client_id.to_vec(),
            Vec::new(),
            action.to_vec(),
            clone_reply(&reply),
            Some(peer_idx),
        );
        if let Some(m) = metrics {
            m.record_run_start(&act_str, goal_id);
        }
        peers[peer_idx].send(
            backend,
            &[action, goal_id, KIND_GOAL, out_hop.as_bytes(), body],
        );
        return Ok(());
    }

    if pending.len() < MAX_PENDING {
        pending.push_back(PendingGoal {
            client_identity: client_id.to_vec(),
            action: action.to_vec(),
            goal_id: goal_id.to_vec(),
            body: body.to_vec(),
            hop_path: hops_for_select,
            reply: clone_reply(&reply),
            queued_at: Instant::now(),
        });
    } else {
        if let Some(m) = metrics {
            m.record_error(&act_str, None);
        }
        send_error_result(
            frontend,
            backend,
            peers,
            &reply,
            client_id,
            action,
            goal_id,
            ERR_NO_WORKER,
        )?;
    }
    Ok(())
}

pub(super) fn clone_reply(r: &GoalReply) -> GoalReply {
    match r {
        GoalReply::Frontend => GoalReply::Frontend,
        GoalReply::FedBackend { identity } => GoalReply::FedBackend {
            identity: identity.clone(),
        },
        GoalReply::FedDealer { peer_idx } => GoalReply::FedDealer {
            peer_idx: *peer_idx,
        },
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
    metrics: Option<&std::sync::Arc<crate::broker::action_bus::ActionMetrics>>,
) -> Result<()> {
    // Goal ids are chosen by clients, so only the client that sent the goal may cancel it.
    if let Some(pos) = pending
        .iter()
        .position(|p| p.goal_id == goal_id && p.client_identity == client_id)
    {
        let req = pending.remove(pos).expect("position just found");
        if let Some(m) = metrics {
            if let Ok(name) = std::str::from_utf8(&req.action) {
                m.record_error(name, Some(&req.goal_id));
                m.record_cancelled(name);
            }
        }
        send_error_result(
            frontend,
            backend,
            peers,
            &req.reply,
            &req.client_identity,
            &req.action,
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
    registry: &mut WorkerRegistry,
    goals: &mut GoalTable,
    goal_id: &[u8],
    action: &[u8],
    kind: &[u8],
    body: &[u8],
    metrics: Option<&std::sync::Arc<crate::broker::action_bus::ActionMetrics>>,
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
            let _ = backend.send_multipart(
                [
                    identity.as_slice(),
                    action,
                    goal_id,
                    kind,
                    b"", // hop unused on return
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
        if let Some(entry) = goals.remove(goal_id) {
            if !entry.worker_identity.is_empty() {
                registry.release_worker(&entry.worker_identity);
            }
            if let Some(m) = metrics {
                if let Ok(name) = std::str::from_utf8(action) {
                    m.record_run_ok(name, goal_id);
                }
            }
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
            let _ = backend.send_multipart(
                [
                    identity.as_slice(),
                    action,
                    goal_id,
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
                &[action, goal_id, KIND_RESULT, b"", err.as_slice()],
            );
        }
    }
    Ok(())
}

/// Fail goals that ran longer than `goal_timeout`: answer `RPC_TIMEOUT`, release the worker
/// and ask whoever runs the goal to cancel it. A late reply is dropped because the goal is
/// gone from the table. A zero `goal_timeout` disables the limit.
pub(super) fn expire_goals(
    frontend: &Socket,
    backend: &Socket,
    peers: &[PeerLink],
    registry: &mut WorkerRegistry,
    goals: &mut GoalTable,
    now: Instant,
    goal_timeout: Duration,
    metrics: Option<&std::sync::Arc<crate::broker::action_bus::ActionMetrics>>,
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
            registry.release_worker(&e.worker_identity);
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
    metrics: Option<&std::sync::Arc<crate::broker::action_bus::ActionMetrics>>,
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
                let _ = backend.send_multipart(
                    [
                        identity.as_slice(),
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

pub(super) fn retry_pending(
    frontend: &Socket,
    backend: &Socket,
    peers: &mut [PeerLink],
    pending: &mut VecDeque<PendingGoal>,
    registry: &mut WorkerRegistry,
    remote: &mut RemoteActions,
    goals: &mut GoalTable,
    remote_rr: &mut HashMap<String, usize>,
    broker_id: &str,
    now: Instant,
    pending_timeout: Duration,
    metrics: Option<&std::sync::Arc<crate::broker::action_bus::ActionMetrics>>,
) -> Result<()> {
    let mut still = VecDeque::new();
    while let Some(req) = pending.pop_front() {
        let act_str = match std::str::from_utf8(&req.action) {
            Ok(s) => s.to_string(),
            Err(_) => continue,
        };
        let mut dispatched = false;
        // The table can fill up while this goal waits; it then stays queued until timeout.
        let admissible = goals.can_accept(&req.goal_id);
        if admissible && registry.worker_count(&act_str) > 0 {
            if let Some(worker_id) = registry.select_worker(&act_str) {
                goals.insert_full(
                    req.goal_id.clone(),
                    req.client_identity.clone(),
                    worker_id.clone(),
                    req.action.clone(),
                    clone_reply(&req.reply),
                    None,
                );
                if let Some(m) = metrics {
                    m.record_run_start(&act_str, &req.goal_id);
                }
                let fwd = build_worker_goal(
                    &worker_id,
                    &req.client_identity,
                    &req.action,
                    &req.goal_id,
                    &req.body,
                );
                backend
                    .send_multipart(fwd, 0)
                    .context("backend send pending goal")?;
                dispatched = true;
            }
        }
        if admissible && !dispatched {
            if let Some(route) = select_remote(remote, remote_rr, &act_str, &req.hop_path) {
                let peer_idx = route.peer_idx;
                let out_hop = extend_hops(&req.hop_path, broker_id);
                goals.insert_full(
                    req.goal_id.clone(),
                    req.client_identity.clone(),
                    Vec::new(),
                    req.action.clone(),
                    clone_reply(&req.reply),
                    Some(peer_idx),
                );
                if let Some(m) = metrics {
                    m.record_run_start(&act_str, &req.goal_id);
                }
                peers[peer_idx].send(
                    backend,
                    &[
                        req.action.as_slice(),
                        req.goal_id.as_slice(),
                        KIND_GOAL,
                        out_hop.as_bytes(),
                        req.body.as_slice(),
                    ],
                );
                dispatched = true;
            }
        }
        if !dispatched {
            if now.duration_since(req.queued_at) > pending_timeout {
                if let Some(m) = metrics {
                    m.record_error(&act_str, None);
                }
                send_error_result(
                    frontend,
                    backend,
                    peers,
                    &req.reply,
                    &req.client_identity,
                    &req.action,
                    &req.goal_id,
                    ERR_NO_WORKER,
                )?;
            } else {
                still.push_back(req);
            }
        }
    }
    *pending = still;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::Instant;

    #[test]
    fn remote_actions_upsert_and_select() {
        let mut r = RemoteActions::new();
        let now = Instant::now();
        r.upsert("act.x".into(), 0, "a".into(), "a".into(), now);
        r.upsert("act.x".into(), 1, "c".into(), "b,c".into(), now);
        let mut rr = HashMap::new();
        let sel = select_remote(&r, &mut rr, "act.x", "a").unwrap();
        assert_eq!(sel.peer_idx, 1);
        assert!(select_remote(&r, &mut rr, "act.x", "a,c").is_none());
    }

    #[test]
    fn hop_helpers() {
        assert!(hop_contains("a,b", "b"));
        assert_eq!(extend_hops("a", "b"), "a,b");
    }
}
