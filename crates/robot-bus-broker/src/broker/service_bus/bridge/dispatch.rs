//! Request dispatch, reply delivery, and pending / corr-id bookkeeping.

use super::{ServiceMetrics, State};
use crate::broker::rpc_link;
use crate::zmq::Socket;
use anyhow::{Context, Result};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::broker::{
    ERR_CALL_TIMEOUT, ERR_NO_WORKER, ERR_WORKER_DIED, InFlightEntry, InFlightTable,
    build_client_reply, build_error_body,
};
use super::protocol::CMD_FED_CALL;
use super::remote::{
    CorrEntry, PeerLink, PendingRequest, ReplyTarget, find_join_link, is_fed_identity,
    make_corr_id, parse_link_broker_id,
};

fn send_error_to_target(
    frontend: &Socket,
    backend: &Socket,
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
    backend: &Socket,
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
    let fields = [client_id, svc, req_id, body];
    if is_fed_identity(worker_id) {
        return rpc_link::send_to_peer(backend, worker_id, &fields, 0);
    }
    backend
        .send_multipart(std::iter::once(worker_id).chain(fields), 0)
        .context("backend send forward")
}

impl State {
    pub(super) fn dispatch_request(
        &mut self,
        frontend: &Socket,
        backend: &Socket,
        client_id: &[u8],
        service: &str,
        req_id: &[u8],
        body: &[u8],
        hop_path: &str,
        target: ReplyTarget,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        if self.try_dispatch_request(
            backend, client_id, service, req_id, body, hop_path, target, metrics,
        )? {
            return Ok(());
        }
        if self.pending.len() >= self.max_pending {
            if let Some(m) = metrics {
                m.record_error(service);
            }
            let svc = service.as_bytes();
            return send_error_to_target(
                frontend,
                backend,
                &self.peers,
                &target,
                client_id,
                svc,
                req_id,
                &build_error_body(ERR_NO_WORKER, svc),
            );
        }
        self.pending.push_back(PendingRequest {
            client_identity: client_id.to_vec(),
            service: service.to_owned(),
            request_id: req_id.to_vec(),
            body: body.to_vec(),
            target,
            hop_path: hop_path.to_owned(),
            queued_at: Instant::now(),
        });
        Ok(())
    }

    /// Track a request only after selection, whether it arrived now or was queued.
    fn try_dispatch_request(
        &mut self,
        backend: &Socket,
        client_id: &[u8],
        service: &str,
        req_id: &[u8],
        body: &[u8],
        hop_path: &str,
        target: ReplyTarget,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<bool> {
        let hops = if hop_path.is_empty() {
            &self.broker_id
        } else {
            hop_path
        };
        let Some(worker_id) = self.registry.select_worker_avoiding_hops(service, hops) else {
            return Ok(false);
        };
        let svc = service.as_bytes();
        let corr_id;
        let forward_client_id = match target {
            ReplyTarget::Frontend { has_req_delim } if !is_fed_identity(&worker_id) => {
                self.in_flight.insert(InFlightEntry {
                    client_identity: client_id.to_vec(),
                    worker_identity: worker_id.clone(),
                    service: svc.to_vec(),
                    request_id: req_id.to_vec(),
                    has_req_delim,
                    started: Instant::now(),
                });
                client_id
            }
            _ => {
                corr_id = make_corr_id(hops);
                self.corr.insert(
                    corr_id.clone(),
                    CorrEntry {
                        target,
                        original_client_id: client_id.to_vec(),
                        service: svc.to_vec(),
                        request_id: req_id.to_vec(),
                        worker_identity: worker_id.clone(),
                        queued_at: Instant::now(),
                    },
                );
                corr_id.as_slice()
            }
        };
        if let Some(m) = metrics {
            m.record_call_start(service, client_id, req_id);
        }
        forward_to_worker(
            backend,
            &self.peers,
            &worker_id,
            forward_client_id,
            svc,
            req_id,
            body,
        )?;
        Ok(true)
    }

    pub(super) fn retry_pending(
        &mut self,
        frontend: &Socket,
        backend: &Socket,
        now: Instant,
        pending_timeout: Duration,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        // Visit each queued request once, preserving its original deadline.
        for _ in 0..self.pending.len() {
            let req = self
                .pending
                .pop_front()
                .expect("queue length at start of pass");
            if self.try_dispatch_request(
                backend,
                &req.client_identity,
                &req.service,
                &req.request_id,
                &req.body,
                &req.hop_path,
                req.target,
                metrics,
            )? {
                continue;
            }
            if now.duration_since(req.queued_at) > pending_timeout {
                if let Some(m) = metrics {
                    m.record_error(&req.service);
                    m.record_pending_timeout(&req.service);
                }
                let svc = req.service.as_bytes();
                send_error_to_target(
                    frontend,
                    backend,
                    &self.peers,
                    &req.target,
                    &req.client_identity,
                    svc,
                    &req.request_id,
                    &build_error_body(ERR_NO_WORKER, svc),
                )?;
            } else {
                self.pending.push_back(req);
            }
        }
        Ok(())
    }
}

pub(super) fn deliver_reply(
    frontend: &Socket,
    backend: &Socket,
    peers: &[PeerLink],
    worker_id: &[u8],
    corr: &mut HashMap<Vec<u8>, CorrEntry>,
    in_flight: &mut InFlightTable,
    client_id: &[u8],
    svc: &[u8],
    req_id: &[u8],
    body: &[u8],
    metrics: Option<&Arc<ServiceMetrics>>,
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

/// Answer `RPC_TIMEOUT` for forwarded requests that got no reply within `call_timeout`.
///
/// Covers local requests (`in_flight`) and federated ones (`corr`). A reply that arrives later is dropped
/// because the entry is gone. A zero `call_timeout` disables the limit.
pub(super) fn expire_calls(
    frontend: &Socket,
    backend: &Socket,
    peers: &[PeerLink],
    corr: &mut HashMap<Vec<u8>, CorrEntry>,
    in_flight: &mut InFlightTable,
    now: Instant,
    call_timeout: Duration,
    metrics: Option<&Arc<ServiceMetrics>>,
) -> Result<()> {
    if call_timeout.is_zero() {
        return Ok(());
    }
    for e in in_flight.expire(now, call_timeout) {
        record_call_timeout(metrics, &e.service);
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

fn record_call_timeout(metrics: Option<&Arc<ServiceMetrics>>, service: &[u8]) {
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
    pending.retain(|p| !matches!(p.target, ReplyTarget::Peer { peer_idx } if peer_idx == idx));
    corr.retain(|_, e| !matches!(e.target, ReplyTarget::Peer { peer_idx } if peer_idx == idx));
}

/// Reclaim corr + local in-flight entries for a dead worker identity.
pub(super) fn reclaim_worker_inflight(
    frontend: &Socket,
    backend: &Socket,
    peers: &[PeerLink],
    corr: &mut HashMap<Vec<u8>, CorrEntry>,
    in_flight: &mut InFlightTable,
    worker_identity: &[u8],
    metrics: Option<&Arc<ServiceMetrics>>,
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
