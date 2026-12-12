//! Request dispatch, reply delivery, and pending / corr-id bookkeeping.

use crate::broker::rpc_link::RpcBackend;
use crate::zmq::Socket;
use anyhow::{Context, Result};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use super::super::broker::{
    ERR_CALL_TIMEOUT, ERR_NO_WORKER, ERR_WORKER_DIED, InFlightEntry, InFlightTable, WorkerRegistry,
    build_client_reply, build_error_body,
};
use super::protocol::CMD_FED_CALL;
use super::remote::{
    CorrEntry, PeerLink, PendingRequest, ReplyTarget, find_join_link, is_fed_identity,
    make_corr_id, parse_link_broker_id,
};

fn clone_reply_target(t: &ReplyTarget) -> ReplyTarget {
    match t {
        ReplyTarget::Frontend { has_req_delim } => ReplyTarget::Frontend {
            has_req_delim: *has_req_delim,
        },
        ReplyTarget::Peer { peer_idx } => ReplyTarget::Peer {
            peer_idx: *peer_idx,
        },
    }
}

fn send_error_to_target(
    frontend: &Socket,
    backend: &RpcBackend,
    peers: &[PeerLink],
    target: &ReplyTarget,
    original_client_id: &[u8],
    svc: &[u8],
    req_id: &[u8],
    err: &[u8],
) -> Result<()> {
    match target {
        ReplyTarget::Frontend { has_req_delim } => {
            let reply = build_client_reply(original_client_id, svc, req_id, err, *has_req_delim);
            frontend
                .send_multipart(reply, 0)
                .context("frontend send error")?;
        }
        ReplyTarget::Peer { peer_idx } => {
            peers[*peer_idx].send_reply(backend, original_client_id, svc, req_id, err);
        }
    }
    Ok(())
}

/// Hand a request to the chosen worker: a local / peer-DEALER worker through the backend
/// ROUTER, or a service behind our own joining link through that link's DEALER.
fn forward_to_worker(
    backend: &RpcBackend,
    peers: &[PeerLink],
    worker_id: &[u8],
    client_id: &[u8],
    svc: &[u8],
    req_id: &[u8],
    body: &[u8],
) -> Result<()> {
    if let Some(peer_id) = parse_link_broker_id(worker_id) {
        // If the link vanished meanwhile, the correlation entry expires with RPC_TIMEOUT.
        if let Some(idx) = find_join_link(peers, &peer_id) {
            peers[idx].send(backend, &[CMD_FED_CALL, client_id, svc, req_id, body]);
        }
        return Ok(());
    }
    backend
        .send_to(worker_id, &[client_id, svc, req_id, body], 0)
        .context("backend send forward")
}

pub(super) fn dispatch_request(
    frontend: &Socket,
    backend: &RpcBackend,
    peers: &[PeerLink],
    registry: &mut WorkerRegistry,
    pending: &mut VecDeque<PendingRequest>,
    corr: &mut HashMap<Vec<u8>, CorrEntry>,
    in_flight: &mut InFlightTable,
    broker_id: &str,
    client_id: &[u8],
    svc: &[u8],
    svc_str: &str,
    req_id: &[u8],
    body: &[u8],
    hop_path: &str,
    reply_target: ReplyTarget,
    peer_idx: Option<usize>,
    has_req_delim: bool,
    max_pending: usize,
    metrics: Option<&std::sync::Arc<crate::broker::service_bus::ServiceMetrics>>,
) -> Result<()> {
    let hops_for_select = if hop_path.is_empty() {
        broker_id.to_string()
    } else {
        hop_path.to_string()
    };

    if let Some(worker_id) = registry.select_worker_avoiding_hops(svc_str, &hops_for_select) {
        let need_corr =
            is_fed_identity(&worker_id) || matches!(reply_target, ReplyTarget::Peer { .. });
        let forward_client_id = if need_corr {
            let cid = make_corr_id(&hops_for_select);
            corr.insert(
                cid.clone(),
                CorrEntry {
                    target: clone_reply_target(&reply_target),
                    original_client_id: client_id.to_vec(),
                    service: svc.to_vec(),
                    request_id: req_id.to_vec(),
                    worker_identity: worker_id.clone(),
                    queued_at: Instant::now(),
                },
            );
            cid
        } else {
            in_flight.insert(InFlightEntry {
                client_identity: client_id.to_vec(),
                worker_identity: worker_id.clone(),
                service: svc.to_vec(),
                request_id: req_id.to_vec(),
                has_req_delim,
                started: Instant::now(),
            });
            client_id.to_vec()
        };

        if let Some(m) = metrics {
            m.record_call_start(svc_str, client_id, req_id);
        }
        forward_to_worker(
            backend,
            peers,
            &worker_id,
            &forward_client_id,
            svc,
            req_id,
            body,
        )?;
    } else if pending.len() < max_pending {
        pending.push_back(PendingRequest {
            client_identity: client_id.to_vec(),
            service: svc.to_vec(),
            request_id: req_id.to_vec(),
            body: body.to_vec(),
            has_req_delim,
            hop_path: hops_for_select,
            peer_idx,
            queued_at: Instant::now(),
        });
    } else {
        if let Some(m) = metrics {
            m.record_error(svc_str);
        }
        let err = build_error_body(ERR_NO_WORKER, svc);
        match peer_idx {
            Some(idx) => {
                peers[idx].send_reply(backend, client_id, svc, req_id, &err);
            }
            None => {
                let reply = build_client_reply(client_id, svc, req_id, &err, has_req_delim);
                frontend
                    .send_multipart(reply, 0)
                    .context("frontend send reject")?;
            }
        }
    }
    Ok(())
}

pub(super) fn deliver_reply(
    frontend: &Socket,
    backend: &RpcBackend,
    peers: &[PeerLink],
    worker_id: &[u8],
    corr: &mut HashMap<Vec<u8>, CorrEntry>,
    in_flight: &mut InFlightTable,
    client_id: &[u8],
    svc: &[u8],
    req_id: &[u8],
    body: &[u8],
    metrics: Option<&std::sync::Arc<crate::broker::service_bus::ServiceMetrics>>,
) -> Result<()> {
    if let Some(entry) = corr.remove(client_id) {
        match entry.target {
            ReplyTarget::Frontend { has_req_delim } => {
                if let Some(m) = metrics {
                    if let Ok(svc_str) = std::str::from_utf8(svc) {
                        m.record_call_ok(svc_str, &entry.original_client_id, req_id);
                    }
                }
                let reply =
                    build_client_reply(&entry.original_client_id, svc, req_id, body, has_req_delim);
                frontend
                    .send_multipart(reply, 0)
                    .context("frontend send reply")?;
            }
            ReplyTarget::Peer { peer_idx } => {
                peers[peer_idx].send_reply(backend, &entry.original_client_id, svc, req_id, body);
            }
        }
        return Ok(());
    }

    // Fence late replies after WORKER_DIED reclaim, and replies from a
    // worker that was not given this request (it could name any client).
    let Some(tracked) = in_flight.take_reply(worker_id, client_id, req_id) else {
        return Ok(());
    };
    if let Some(m) = metrics {
        if let Ok(svc_str) = std::str::from_utf8(svc) {
            m.record_call_ok(svc_str, client_id, req_id);
        }
    }
    let reply = build_client_reply(client_id, svc, req_id, body, tracked.has_req_delim);
    frontend
        .send_multipart(reply, 0)
        .context("frontend send reply")?;
    Ok(())
}

pub(super) fn retry_pending(
    frontend: &Socket,
    backend: &RpcBackend,
    peers: &[PeerLink],
    pending: &mut VecDeque<PendingRequest>,
    registry: &mut WorkerRegistry,
    corr: &mut HashMap<Vec<u8>, CorrEntry>,
    in_flight: &mut InFlightTable,
    broker_id: &str,
    now: Instant,
    pending_timeout: Duration,
    max_pending: usize,
    metrics: Option<&std::sync::Arc<crate::broker::service_bus::ServiceMetrics>>,
) -> Result<()> {
    let _ = max_pending;
    let mut still = VecDeque::new();
    while let Some(req) = pending.pop_front() {
        let svc_str = match std::str::from_utf8(&req.service) {
            Ok(s) => s.to_string(),
            Err(_) => continue,
        };
        let hops = if req.hop_path.is_empty() {
            broker_id.to_string()
        } else {
            req.hop_path.clone()
        };
        if let Some(worker_id) = registry.select_worker_avoiding_hops(&svc_str, &hops) {
            let reply_target = if let Some(idx) = req.peer_idx {
                ReplyTarget::Peer { peer_idx: idx }
            } else {
                ReplyTarget::Frontend {
                    has_req_delim: req.has_req_delim,
                }
            };
            let need_corr =
                is_fed_identity(&worker_id) || matches!(reply_target, ReplyTarget::Peer { .. });
            let forward_client_id = if need_corr {
                let cid = make_corr_id(&hops);
                corr.insert(
                    cid.clone(),
                    CorrEntry {
                        target: reply_target,
                        original_client_id: req.client_identity.clone(),
                        service: req.service.clone(),
                        request_id: req.request_id.clone(),
                        worker_identity: worker_id.clone(),
                        queued_at: Instant::now(),
                    },
                );
                cid
            } else {
                in_flight.insert(InFlightEntry {
                    client_identity: req.client_identity.clone(),
                    worker_identity: worker_id.clone(),
                    service: req.service.clone(),
                    request_id: req.request_id.clone(),
                    has_req_delim: req.has_req_delim,
                    started: Instant::now(),
                });
                req.client_identity.clone()
            };
            if let Some(m) = metrics {
                m.record_call_start(&svc_str, &req.client_identity, &req.request_id);
            }
            forward_to_worker(
                backend,
                peers,
                &worker_id,
                &forward_client_id,
                &req.service,
                &req.request_id,
                &req.body,
            )?;
        } else if now.duration_since(req.queued_at) > pending_timeout {
            if let Some(m) = metrics {
                m.record_error(&svc_str);
                m.record_pending_timeout(&svc_str);
            }
            let err = build_error_body(ERR_NO_WORKER, &req.service);
            if let Some(idx) = req.peer_idx {
                peers[idx].send_reply(
                    backend,
                    &req.client_identity,
                    &req.service,
                    &req.request_id,
                    &err,
                );
            } else {
                let reply = build_client_reply(
                    &req.client_identity,
                    &req.service,
                    &req.request_id,
                    &err,
                    req.has_req_delim,
                );
                frontend
                    .send_multipart(reply, 0)
                    .context("frontend send pending reject")?;
            }
        } else {
            still.push_back(req);
        }
    }
    *pending = still;
    Ok(())
}

/// Answer `RPC_TIMEOUT` for forwarded requests that got no reply within `call_timeout`.
///
/// Covers local requests (`in_flight`) and federated ones (`corr`). The worker is
/// released so its load count does not leak; a reply that arrives later is dropped
/// because the entry is gone. A zero `call_timeout` disables the limit.
pub(super) fn expire_calls(
    frontend: &Socket,
    backend: &RpcBackend,
    peers: &[PeerLink],
    registry: &mut WorkerRegistry,
    corr: &mut HashMap<Vec<u8>, CorrEntry>,
    in_flight: &mut InFlightTable,
    now: Instant,
    call_timeout: Duration,
    metrics: Option<&std::sync::Arc<crate::broker::service_bus::ServiceMetrics>>,
) -> Result<()> {
    if call_timeout.is_zero() {
        return Ok(());
    }
    for e in in_flight.expire(now, call_timeout) {
        record_call_timeout(metrics, &e.service);
        registry.release_worker(&e.worker_identity);
        let err = build_error_body(ERR_CALL_TIMEOUT, &e.service);
        let reply = build_client_reply(
            &e.client_identity,
            &e.service,
            &e.request_id,
            &err,
            e.has_req_delim,
        );
        frontend
            .send_multipart(reply, 0)
            .context("frontend send call timeout")?;
    }

    let expired: Vec<Vec<u8>> = corr
        .iter()
        .filter(|(_, e)| now.saturating_duration_since(e.queued_at) > call_timeout)
        .map(|(k, _)| k.clone())
        .collect();
    for key in expired {
        if let Some(entry) = corr.remove(&key) {
            record_call_timeout(metrics, &entry.service);
            registry.release_worker(&entry.worker_identity);
            let err = build_error_body(ERR_CALL_TIMEOUT, &entry.service);
            send_error_to_target(
                frontend,
                backend,
                peers,
                &entry.target,
                &entry.original_client_id,
                &entry.service,
                &entry.request_id,
                &err,
            )?;
        }
    }
    Ok(())
}

fn record_call_timeout(
    metrics: Option<&std::sync::Arc<crate::broker::service_bus::ServiceMetrics>>,
    service: &[u8],
) {
    if let Some(m) = metrics {
        m.record_error(&String::from_utf8_lossy(service));
    }
}

/// Forget everything that still points at the peer link `idx` once it is gone.
///
/// Link slots are reused for later joiners, so no request may keep a stale index.
/// The peer is unreachable, so nobody is told.
pub(super) fn forget_link_refs(
    pending: &mut VecDeque<PendingRequest>,
    corr: &mut HashMap<Vec<u8>, CorrEntry>,
    idx: usize,
) {
    pending.retain(|p| p.peer_idx != Some(idx));
    corr.retain(|_, e| !matches!(e.target, ReplyTarget::Peer { peer_idx } if peer_idx == idx));
}

/// Reclaim corr + local in-flight entries for a dead worker identity.
pub(super) fn reclaim_worker_inflight(
    frontend: &Socket,
    backend: &RpcBackend,
    peers: &[PeerLink],
    corr: &mut HashMap<Vec<u8>, CorrEntry>,
    in_flight: &mut InFlightTable,
    worker_identity: &[u8],
    metrics: Option<&std::sync::Arc<crate::broker::service_bus::ServiceMetrics>>,
) -> Result<()> {
    for e in in_flight.evict_worker(worker_identity) {
        if let Some(m) = metrics {
            let name = String::from_utf8_lossy(&e.service);
            m.record_error(&name);
            m.record_worker_died(&name);
        }
        let err = build_error_body(ERR_WORKER_DIED, &e.service);
        let reply = build_client_reply(
            &e.client_identity,
            &e.service,
            &e.request_id,
            &err,
            e.has_req_delim,
        );
        frontend
            .send_multipart(reply, 0)
            .context("frontend send worker-died reply")?;
    }

    let keys: Vec<Vec<u8>> = corr
        .iter()
        .filter(|(_, e)| e.worker_identity == worker_identity)
        .map(|(k, _)| k.clone())
        .collect();
    for key in keys {
        if let Some(entry) = corr.remove(&key) {
            if let Some(m) = metrics {
                let name = String::from_utf8_lossy(&entry.service);
                m.record_error(&name);
                m.record_worker_died(&name);
            }
            let err = build_error_body(ERR_WORKER_DIED, &entry.service);
            send_error_to_target(
                frontend,
                backend,
                peers,
                &entry.target,
                &entry.original_client_id,
                &entry.service,
                &entry.request_id,
                &err,
            )?;
        }
    }
    Ok(())
}
