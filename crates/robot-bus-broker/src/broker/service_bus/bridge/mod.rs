//! Service-bus federation: peer links with READY_FED advertisement and hop-path anti-loop.
//!
//! A configured peer gets a DEALER connected to the peer's service backend with identity
//! `fed/<broker_id>`. Local (and transitively reachable) services are advertised with
//! `READY_FED`; the peer registers them as federated workers and calls them as before.
//!
//! This link is bidirectional. To join a running peer, we announce
//! ourselves with `JOIN`, the peer answers `JOIN_ACK` and advertises its services over the
//! link (`READY_FED` through its backend ROUTER). We register them under the identity
//! `fedlink/<peer>` and call them with `FED_CALL`; replies come back as `FED_REPLY`.
//! Client wire format is unchanged. A broker that never configured any peer runs the same
//! loop, so a joining broker is served the moment it connects.

mod advertise;
mod dispatch;
mod protocol;
mod remote;

use crate::broker::rpc_link;
use crate::zmq::{self, Context as ZmqContext, Socket};
use anyhow::{Context, Result};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

use self::advertise::sync_all_advertisements;
use self::dispatch::{deliver_reply, expire_calls, forget_link_refs, reclaim_worker_inflight};
use self::protocol::{
    CMD_DISCONNECT, CMD_FED_CALL, CMD_FED_REPLY, CMD_HEARTBEAT, CMD_JOIN, CMD_JOIN_ACK, CMD_READY,
    CMD_READY_FED, DEFER, POLL_CAP_MS,
};
pub(super) use self::remote::is_fed_identity;
use self::remote::{
    CorrEntry, LinkKind, PeerLink, PendingRequest, ReplyTarget, connect_peer, find_in_link,
    find_join_link, parse_corr_id, parse_fed_broker_id,
};
use super::broker::{
    ERR_NO_WORKER, InFlightTable, WorkerRegistry, build_error_body, extend_hops, hop_contains,
};
use super::{ServiceBusConfig, ServiceMetrics};
use crate::broker::graph::{WorkerGauge, WorkerKind};

struct State {
    broker_id: String,
    epoch: String,
    instance: Option<Uuid>,
    registry: WorkerRegistry,
    pending: VecDeque<PendingRequest>,
    corr: HashMap<Vec<u8>, CorrEntry>,
    in_flight: InFlightTable,
    /// Configured links (`Out`) followed by links that joined us (`In`). Requests refer to a
    /// link by index, so slots never move; a dead `In` link is forgotten by
    /// [`forget_link_refs`] and its slot is reused by the next joiner.
    peers: Vec<PeerLink>,
    max_pending: usize,
    timeout: Duration,
    /// How long a forwarded request may wait for its reply; zero means no limit.
    call_timeout: Duration,
    workers: Arc<WorkerGauge>,
}

/// Run the federated service broker until `shutdown` is set.
pub fn run_federated(
    context: &ZmqContext,
    frontend: Socket,
    backend: Socket,
    config: &ServiceBusConfig,
    shutdown: &AtomicBool,
    metrics: Option<&Arc<ServiceMetrics>>,
    workers: Arc<WorkerGauge>,
    instance: Option<Uuid>,
) -> Result<()> {
    let broker_id = if config.broker_id.is_empty() {
        Uuid::new_v4().to_string()
    } else {
        config.broker_id.clone()
    };

    let mut peers = Vec::with_capacity(config.peers.len());
    for peer in &config.peers {
        peers.push(connect_peer(
            context,
            &peer.backend,
            &broker_id,
            peer.broker_id.as_str(),
            config.snd_hwm,
            config.rcv_hwm,
        )?);
    }

    log::info!(
        "service_bus federation ready: broker_id={broker_id} peers={}",
        peers.len()
    );

    let mut st = State {
        broker_id,
        epoch: rpc_link::epoch(),
        instance,
        registry: WorkerRegistry::new(),
        pending: VecDeque::new(),
        corr: HashMap::new(),
        in_flight: InFlightTable::new(),
        peers,
        max_pending: config.max_pending,
        timeout: Duration::from_millis(config.heartbeat_timeout_ms),
        call_timeout: Duration::from_millis(config.call_timeout_ms),
        workers,
    };
    let pending_timeout = Duration::from_millis(config.pending_timeout_ms);
    let join_interval =
        rpc_link::JOIN_INTERVAL.min(Duration::from_millis(config.heartbeat_interval_ms));

    let mut next_sweep = Instant::now() + Duration::from_millis(config.heartbeat_interval_ms);

    loop {
        if shutdown.load(Ordering::Acquire) {
            break;
        }

        let now = Instant::now();
        rpc_link::send_joins(&mut st.peers, &st.epoch, now, join_interval);

        let sweep_in = next_sweep.saturating_duration_since(now);
        let timeout_ms = (sweep_in.as_millis() as i64).min(POLL_CAP_MS).max(0);

        let out_links: Vec<usize> = st
            .peers
            .iter()
            .enumerate()
            .filter(|(_, p)| p.dealer().is_some())
            .map(|(i, _)| i)
            .collect();
        let mut items = Vec::with_capacity(2 + out_links.len());
        items.push(frontend.as_poll_item(zmq::POLLIN));
        items.push(backend.as_poll_item(zmq::POLLIN));
        for &i in &out_links {
            if let Some(dealer) = st.peers[i].dealer() {
                items.push(dealer.as_poll_item(zmq::POLLIN));
            }
        }
        zmq::poll(&mut items, timeout_ms).context("poll")?;

        let frontend_ready = items[0].is_readable();
        let backend_ready = items[1].is_readable();
        let peer_ready: Vec<bool> = items[2..].iter().map(|it| it.is_readable()).collect();
        drop(items);

        if frontend_ready {
            st.handle_frontend(&frontend, &backend, metrics)?;
        }
        if backend_ready {
            st.handle_backend(&backend, &frontend, metrics)?;
        }
        for (slot, ready) in peer_ready.into_iter().enumerate() {
            if ready {
                st.handle_peer_dealer(out_links[slot], &frontend, &backend, metrics)?;
            }
        }

        if Instant::now() >= next_sweep {
            let now = Instant::now();
            st.sweep(&frontend, &backend, now, pending_timeout, metrics)?;
            next_sweep = now + Duration::from_millis(config.heartbeat_interval_ms);
        }
    }

    Ok(())
}

impl State {
    fn note_workers(&self, metrics: Option<&Arc<ServiceMetrics>>, name: &str) {
        let count = self.registry.worker_count(name) as u64;
        if let Some(m) = metrics {
            m.set_workers(name, count);
        }
        self.workers.set(WorkerKind::Service, name, count);
    }

    fn sync(&mut self, backend: &Socket) -> Result<()> {
        sync_all_advertisements(&mut self.peers, backend, &self.registry, &self.broker_id)
    }

    fn handle_frontend(
        &mut self,
        frontend: &Socket,
        backend: &Socket,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        let frames = match frontend.recv_multipart(zmq::DONTWAIT) {
            Ok(f) => f,
            Err(zmq::Error::EAGAIN) => return Ok(()),
            Err(e) => return Err(e).context("frontend recv_multipart"),
        };
        // Clients never send fewer than four frames; a 3-frame probe is not a request.
        if frames.len() == 3
            && crate::broker::federation::answer_probe(
                frontend,
                &frames,
                self.instance,
                super::ports::FRONTEND_CHANNEL,
            )
        {
            return Ok(());
        }
        if frames.len() < 4 {
            return Ok(());
        }
        let has_delim = frames.len() == 5 && frames[1].is_empty();
        let off = if has_delim { 2 } else { 1 };
        let client_id = &frames[0];
        let svc = &frames[off];
        let req_id = &frames[off + 1];
        let body = &frames[off + 2];
        if svc.is_empty() {
            return Ok(());
        }
        let svc_str = match std::str::from_utf8(svc) {
            Ok(s) => s,
            Err(_) => return Ok(()),
        };

        self.dispatch_request(
            frontend,
            backend,
            client_id,
            svc_str,
            req_id,
            body,
            "",
            ReplyTarget::Frontend {
                has_req_delim: has_delim,
            },
            metrics,
        )
    }

    /// A request another broker sends us to serve (`[client_id][svc][req_id][body]`, where
    /// `client_id` is the correlation id carrying the hop path).
    fn serve_peer_request(
        &mut self,
        peer_idx: usize,
        frontend: &Socket,
        backend: &Socket,
        client_id: &[u8],
        svc: &[u8],
        req_id: &[u8],
        body: &[u8],
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        if svc.is_empty() {
            return Ok(());
        }
        let svc_str = match std::str::from_utf8(svc) {
            Ok(s) => s,
            Err(_) => return Ok(()),
        };

        let mut hops = if let Some((_, h)) = parse_corr_id(client_id) {
            h
        } else {
            String::new()
        };
        if let Some(pid) = self.peers[peer_idx].peer_broker_id.clone() {
            if !hop_contains(&hops, &pid) {
                hops = extend_hops(&hops, &pid);
            }
        }
        if hop_contains(&hops, &self.broker_id) {
            let err = build_error_body(ERR_NO_WORKER, svc);
            self.peers[peer_idx].send_reply(backend, client_id, svc, req_id, &err);
            return Ok(());
        }
        hops = extend_hops(&hops, &self.broker_id);

        self.dispatch_request(
            frontend,
            backend,
            client_id,
            svc_str,
            req_id,
            body,
            &hops,
            ReplyTarget::Peer { peer_idx },
            metrics,
        )
    }

    /// Frames from a configured peer's DEALER.
    fn handle_peer_dealer(
        &mut self,
        peer_idx: usize,
        frontend: &Socket,
        backend: &Socket,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        let Some(dealer) = self.peers[peer_idx].dealer() else {
            return Ok(());
        };
        let Some(frames) = rpc_link::recv(dealer)? else {
            return Ok(());
        };
        let now = Instant::now();
        let Some(first) = frames.first() else {
            return Ok(());
        };

        if first.as_slice() == CMD_JOIN_ACK {
            return self.handle_join_ack(peer_idx, &frames, now, frontend, backend, metrics);
        }
        // Everything below comes from the peer's side of a link we joined.
        if !self.peers[peer_idx].enabled() {
            return Ok(());
        }
        self.peers[peer_idx].last_seen = now;
        let Some(link_id) = self.peers[peer_idx].link_identity() else {
            return Ok(());
        };
        match first.as_slice() {
            f if f == CMD_READY_FED && frames.len() == 4 => {
                return self.register_link_service(&link_id, &frames[1..], now, backend, metrics);
            }
            f if f == CMD_DISCONNECT && frames.len() == 2 => {
                let svc = String::from_utf8_lossy(&frames[1]).into_owned();
                self.registry.remove_service_binding(&link_id, &svc);
                self.note_workers(metrics, &svc);
                if !self.registry.is_alive(&link_id) {
                    reclaim_worker_inflight(
                        frontend,
                        backend,
                        &self.peers,
                        &mut self.corr,
                        &mut self.in_flight,
                        &link_id,
                        metrics,
                    )?;
                }
                self.sync(backend)?;
                return Ok(());
            }
            f if f == CMD_HEARTBEAT => {
                self.registry.heartbeat(&link_id, now);
                return Ok(());
            }
            f if f == CMD_FED_REPLY && frames.len() == 5 => {
                return deliver_reply(
                    frontend,
                    backend,
                    &self.peers,
                    &link_id,
                    &mut self.corr,
                    &mut self.in_flight,
                    &frames[1],
                    &frames[2],
                    &frames[3],
                    &frames[4],
                    metrics,
                );
            }
            _ => {}
        }

        // Inbound request as worker: [client_id][svc][req_id][body]
        if frames.len() != 4 {
            return Ok(());
        }
        self.serve_peer_request(
            peer_idx, frontend, backend, &frames[0], &frames[1], &frames[2], &frames[3], metrics,
        )
    }

    /// `JOIN_ACK id epoch [DEFER]` from the broker we joined.
    fn handle_join_ack(
        &mut self,
        peer_idx: usize,
        frames: &[Vec<u8>],
        now: Instant,
        frontend: &Socket,
        backend: &Socket,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        if frames.len() < 3 {
            return Ok(());
        }
        let peer_id = String::from_utf8_lossy(&frames[1]).into_owned();
        if peer_id.is_empty() || crate::broker::validate_broker_id(&peer_id).is_err() {
            return Ok(());
        }
        let Some(epoch) = rpc_link::join_epoch(&frames[2]) else {
            return Ok(());
        };
        let epoch = epoch.to_owned();
        let defer = frames.get(3).is_some_and(|f| f == DEFER);

        let link = &mut self.peers[peer_idx];
        if link.peer_broker_id.is_none() {
            link.peer_broker_id = Some(peer_id.clone());
        }
        let was_alive = link.alive;
        let was_passive = link.passive;
        let restarted = link.epoch.as_deref().is_some_and(|old| old != epoch);
        link.alive = true;
        link.last_seen = now;
        link.epoch = Some(epoch);
        link.passive = defer;
        if !was_alive {
            log::info!("service federation: joined broker {peer_id}");
        }
        if defer && !was_passive {
            log::info!(
                "service federation: broker {peer_id} also configured this broker; its link \
                 carries the traffic, keeping this connection idle"
            );
        }

        if restarted || (defer && !was_passive) {
            // The peer forgot everything we told it / its services are no longer ours.
            link.advertised.clear();
            self.drop_link_routes(peer_idx, frontend, backend, metrics)?;
        }
        if restarted || (!defer && (was_passive || !was_alive)) {
            self.sync(backend)?;
        }
        Ok(())
    }

    /// Forget all services learned over a lost or restarted link.
    fn drop_link_routes(
        &mut self,
        peer_idx: usize,
        frontend: &Socket,
        backend: &Socket,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        forget_link_refs(&mut self.pending, &mut self.corr, peer_idx);
        let link_id = match &self.peers[peer_idx].kind {
            LinkKind::In(identity) => identity.clone(),
            LinkKind::Out(_) => {
                let Some(id) = self.peers[peer_idx].link_identity() else {
                    return Ok(());
                };
                id
            }
        };
        if self.registry.is_alive(&link_id) {
            let services = self.registry.services_of(&link_id);
            self.registry.remove(&link_id);
            for service in services {
                self.note_workers(metrics, &service);
            }
            reclaim_worker_inflight(
                frontend,
                backend,
                &self.peers,
                &mut self.corr,
                &mut self.in_flight,
                &link_id,
                metrics,
            )?;
        }
        Ok(())
    }

    /// Register (or refresh) a service the joined broker advertised to us.
    fn register_link_service(
        &mut self,
        link_id: &[u8],
        fields: &[Vec<u8>],
        now: Instant,
        backend: &Socket,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        let Some(via) =
            remote::parse_link_broker_id(link_id).or_else(|| parse_fed_broker_id(link_id))
        else {
            return Ok(());
        };
        let svc = String::from_utf8_lossy(&fields[0]).into_owned();
        let origin = String::from_utf8_lossy(&fields[1]).into_owned();
        let hop = String::from_utf8_lossy(&fields[2]).into_owned();
        if hop_contains(&hop, &self.broker_id) {
            return Ok(());
        }
        let same = self.registry.federated_meta(link_id, &svc)
            == Some((via.clone(), origin.clone(), hop.clone()));
        if same {
            self.registry.heartbeat(link_id, now);
        } else {
            self.registry
                .register_federated(link_id.to_vec(), svc.clone(), now, via, origin, hop);
            self.note_workers(metrics, &svc);
            self.sync(backend)?;
        }
        Ok(())
    }

    fn handle_backend(
        &mut self,
        backend: &Socket,
        frontend: &Socket,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        let frames = match backend.recv_multipart(zmq::DONTWAIT) {
            Ok(f) => f,
            Err(zmq::Error::EAGAIN) => return Ok(()),
            Err(e) => return Err(e).context("backend recv_multipart"),
        };
        if crate::broker::federation::answer_probe(
            backend,
            &frames,
            self.instance,
            super::ports::BACKEND_CHANNEL,
        ) {
            return Ok(());
        }
        let worker_id = frames.first().map(|v| v.as_slice()).unwrap_or(&[]);
        let now = Instant::now();

        if frames.len() == 3 && frames[1] == CMD_JOIN {
            return self.handle_join(frontend, backend, worker_id, &frames[2], now, metrics);
        }
        // Ordinary workers never need a peer lookup. A federation identity
        // is only allowed to register routes or send calls after JOIN.
        let joined = if is_fed_identity(worker_id) {
            let Some(idx) =
                find_in_link(&self.peers, worker_id).filter(|&i| self.peers[i].enabled())
            else {
                return Ok(());
            };
            Some(idx)
        } else {
            None
        };
        match frames.len() {
            3 => {
                let cmd = &frames[1];
                let svc = &frames[2];
                if joined.is_none()
                    && (cmd == CMD_READY
                        || (cmd == CMD_HEARTBEAT && !self.registry.is_alive(worker_id)))
                {
                    let svc_str = String::from_utf8_lossy(svc).into_owned();
                    self.registry
                        .register(worker_id.to_vec(), svc_str.clone(), now);
                    self.note_workers(metrics, &svc_str);
                    self.sync(backend)?;
                } else if cmd == CMD_HEARTBEAT {
                    self.registry.heartbeat(worker_id, now);
                } else if cmd == CMD_DISCONNECT {
                    let svc_str = String::from_utf8_lossy(svc).into_owned();
                    if joined.is_some() {
                        self.registry.remove_service_binding(worker_id, &svc_str);
                        self.note_workers(metrics, &svc_str);
                        // Only reclaim when the identity is fully gone.
                        if !self.registry.is_alive(worker_id) {
                            reclaim_worker_inflight(
                                frontend,
                                backend,
                                &self.peers,
                                &mut self.corr,
                                &mut self.in_flight,
                                worker_id,
                                metrics,
                            )?;
                        }
                    } else {
                        let svcs = self.registry.services_of(worker_id);
                        self.registry.remove(worker_id);
                        reclaim_worker_inflight(
                            frontend,
                            backend,
                            &self.peers,
                            &mut self.corr,
                            &mut self.in_flight,
                            worker_id,
                            metrics,
                        )?;
                        for s in svcs {
                            self.note_workers(metrics, &s);
                        }
                    }
                    self.sync(backend)?;
                }
                Ok(())
            }
            5 if joined.is_some() && frames[1] == CMD_READY_FED => {
                self.register_link_service(worker_id, &frames[2..], now, backend, metrics)
            }
            6 if frames[1] == CMD_FED_CALL => {
                let Some(peer_idx) = joined else {
                    return Ok(());
                };
                self.peers[peer_idx].last_seen = now;
                self.serve_peer_request(
                    peer_idx, frontend, backend, &frames[2], &frames[3], &frames[4], &frames[5],
                    metrics,
                )
            }
            5 => {
                let client_id = &frames[1];
                let svc = &frames[2];
                let req_id = &frames[3];
                let body = &frames[4];
                deliver_reply(
                    frontend,
                    backend,
                    &self.peers,
                    worker_id,
                    &mut self.corr,
                    &mut self.in_flight,
                    client_id,
                    svc,
                    req_id,
                    body,
                    metrics,
                )
            }
            _ => Ok(()),
        }
    }

    fn add_in_link(
        &mut self,
        identity: &[u8],
        peer_id: String,
        epoch: Option<String>,
        now: Instant,
    ) -> usize {
        let link = PeerLink {
            kind: LinkKind::In(identity.to_vec()),
            peer_broker_id: Some(peer_id),
            advertised: HashMap::new(),
            passive: false,
            alive: true,
            last_seen: now,
            epoch,
            next_join: now,
        };
        // A joiner that left has no request pointing at its slot any more (see the sweep).
        let dead = self
            .peers
            .iter()
            .position(|p| matches!(p.kind, LinkKind::In(_)) && !p.alive);
        match dead {
            Some(idx) => {
                self.peers[idx] = link;
                idx
            }
            None => {
                self.peers.push(link);
                self.peers.len() - 1
            }
        }
    }

    /// `JOIN epoch` from a broker that joins us.
    fn handle_join(
        &mut self,
        frontend: &Socket,
        backend: &Socket,
        identity: &[u8],
        epoch: &[u8],
        now: Instant,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        let Some(via) = parse_fed_broker_id(identity) else {
            return Ok(());
        };
        let Some(epoch) = rpc_link::join_epoch(epoch) else {
            return Ok(());
        };
        let epoch = epoch.to_owned();

        // Both brokers configured each other: the link belongs to the smaller id.
        if self.broker_id.as_str() < via.as_str() && find_join_link(&self.peers, &via).is_some() {
            let _ = rpc_link::send_to_peer(
                backend,
                identity,
                &[
                    CMD_JOIN_ACK,
                    self.broker_id.as_bytes(),
                    self.epoch.as_bytes(),
                    DEFER,
                ],
                zmq::DONTWAIT,
            );
            return Ok(());
        }

        let (idx, changed) = match find_in_link(&self.peers, identity) {
            Some(idx) => {
                let link = &mut self.peers[idx];
                let restarted = link.epoch.as_deref() != Some(epoch.as_str());
                let revived = !link.alive;
                link.alive = true;
                link.last_seen = now;
                link.epoch = Some(epoch);
                if restarted && !revived {
                    // A new process can reuse this identity before the old routes time out.
                    self.drop_link_routes(idx, frontend, backend, metrics)?;
                }
                (idx, restarted || revived)
            }
            None => {
                log::info!("service federation: broker {via} joined");
                (self.add_in_link(identity, via, Some(epoch), now), true)
            }
        };
        let _ = rpc_link::send_to_peer(
            backend,
            identity,
            &[
                CMD_JOIN_ACK,
                self.broker_id.as_bytes(),
                self.epoch.as_bytes(),
            ],
            zmq::DONTWAIT,
        );
        if changed {
            // It knows nothing of us (new, restarted or expired): advertise everything.
            self.peers[idx].advertised.clear();
            self.sync(backend)?;
        }
        Ok(())
    }

    /// Periodic work: dead workers, link expiry, advertisement refresh, pending retry.
    fn sweep(
        &mut self,
        frontend: &Socket,
        backend: &Socket,
        now: Instant,
        pending_timeout: Duration,
        metrics: Option<&Arc<ServiceMetrics>>,
    ) -> Result<()> {
        let dead = self.registry.sweep_dead(now, self.timeout);
        for (wid, svcs) in dead {
            reclaim_worker_inflight(
                frontend,
                backend,
                &self.peers,
                &mut self.corr,
                &mut self.in_flight,
                &wid,
                metrics,
            )?;
            for svc in svcs {
                self.note_workers(metrics, &svc);
            }
        }

        // Links whose peer went quiet.
        for idx in 0..self.peers.len() {
            let link = &mut self.peers[idx];
            if !link.alive || now.duration_since(link.last_seen) <= self.timeout {
                continue;
            }
            match link.kind {
                LinkKind::Out(_) => {
                    log::warn!(
                        "service federation: broker {} stopped answering",
                        link.peer_broker_id.as_deref().unwrap_or("?")
                    );
                    link.alive = false;
                    link.passive = false;
                    link.epoch = None;
                    link.advertised.clear();
                    self.drop_link_routes(idx, frontend, backend, metrics)?;
                }
                LinkKind::In(_) => {
                    log::warn!(
                        "service federation: broker {} left",
                        link.peer_broker_id.as_deref().unwrap_or("?")
                    );
                    link.alive = false;
                    link.advertised.clear();
                    self.drop_link_routes(idx, frontend, backend, metrics)?;
                }
            }
        }

        self.sync(backend)?;
        // A burst of route refreshes can fill the ROUTER send queue and drop a waiting call.
        self.retry_pending(frontend, backend, now, pending_timeout, metrics)?;
        rpc_link::refresh_routes(&self.peers, backend);
        expire_calls(
            frontend,
            backend,
            &self.peers,
            &mut self.corr,
            &mut self.in_flight,
            now,
            self.call_timeout,
            metrics,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State {
            broker_id: "a".into(),
            epoch: "e".into(),
            instance: None,
            registry: WorkerRegistry::new(),
            pending: VecDeque::new(),
            corr: HashMap::new(),
            in_flight: InFlightTable::new(),
            peers: Vec::new(),
            max_pending: 8,
            timeout: Duration::from_secs(1),
            call_timeout: Duration::ZERO,
            workers: WorkerGauge::detached(),
        }
    }

    fn corr_to(peer_idx: usize) -> CorrEntry {
        CorrEntry {
            target: ReplyTarget::Peer { peer_idx },
            original_client_id: b"c".to_vec(),
            service: b"svc".to_vec(),
            request_id: b"r".to_vec(),
            worker_identity: b"w".to_vec(),
            queued_at: Instant::now(),
        }
    }

    #[test]
    fn queued_and_immediate_calls_use_the_same_peer_and_reply_delimiter() {
        let mut st = state();
        let ctx = ZmqContext::new();
        let frontend = ctx.socket(zmq::SocketType::ROUTER).unwrap();
        let backend = ctx.socket(zmq::SocketType::ROUTER).unwrap();
        let peer = ctx.socket(zmq::SocketType::DEALER).unwrap();
        backend.bind("inproc://queued-calls").unwrap();
        peer.set_identity(b"fed/b").unwrap();
        peer.connect("inproc://queued-calls").unwrap();
        let send = |st: &mut State, id| {
            st.dispatch_request(
                &frontend,
                &backend,
                b"client",
                "echo",
                id,
                b"body",
                "",
                ReplyTarget::Frontend {
                    has_req_delim: true,
                },
                None,
            )
            .unwrap();
        };
        send(&mut st, b"queued");
        assert_eq!(st.pending.len(), 1);
        assert!(st.corr.is_empty());
        let now = Instant::now();
        st.add_in_link(b"fed/b", "b".into(), None, now);
        st.registry.register_federated(
            b"fed/b".to_vec(),
            "echo".into(),
            now,
            "b".into(),
            "b".into(),
            "b".into(),
        );
        st.sweep(&frontend, &backend, now, Duration::from_secs(1), None)
            .unwrap();
        send(&mut st, b"direct");
        assert!(st.pending.is_empty());
        assert_eq!(st.corr.len(), 2);
        for id in [b"queued", b"direct"] {
            let frames = rpc_link::recv(&peer).unwrap().unwrap();
            assert_eq!(&frames[1..], &[b"echo".as_slice(), id, b"body"]);
            let tracked = st.corr.remove(&frames[0]).unwrap();
            assert_eq!(tracked.original_client_id, b"client");
            assert!(matches!(
                tracked.target,
                ReplyTarget::Frontend {
                    has_req_delim: true
                }
            ));
        }
    }

    #[test]
    fn restarted_joiner_drops_old_services_before_new_heartbeats() {
        let mut st = state();
        let now = Instant::now();
        let context = ZmqContext::new();
        let frontend = context.socket(zmq::SocketType::ROUTER).unwrap();
        let backend = context.socket(zmq::SocketType::ROUTER).unwrap();
        let id = b"fed/one";
        st.add_in_link(id, "one".into(), Some("rbf1:old".into()), now);
        st.registry.register_federated(
            id.to_vec(),
            "old".into(),
            now,
            "one".into(),
            "one".into(),
            "one".into(),
        );
        st.note_workers(None, "old");
        st.handle_join(&frontend, &backend, id, b"rbf1:old", now, None)
            .unwrap();
        assert_eq!(st.workers.get(WorkerKind::Service, "old"), 1);
        st.handle_join(&frontend, &backend, id, b"rbf1:new", now, None)
            .unwrap();
        assert_eq!(st.workers.get(WorkerKind::Service, "old"), 0);
        assert!(!st.registry.is_alive(id));
    }

    #[test]
    fn dead_joiner_slot_is_reused_and_stale_requests_are_forgotten() {
        let now = Instant::now();
        let mut st = state();
        let first = st.add_in_link(b"fed/one", "one".into(), None, now);
        let second = st.add_in_link(b"fed/two", "two".into(), None, now);
        assert_eq!((first, second), (0, 1));

        st.corr.insert(b"to-one".to_vec(), corr_to(first));
        st.corr.insert(b"to-two".to_vec(), corr_to(second));
        st.peers[first].alive = false;
        forget_link_refs(&mut st.pending, &mut st.corr, first);
        assert!(!st.corr.contains_key(b"to-one".as_slice()));
        assert!(st.corr.contains_key(b"to-two".as_slice()));

        // A new joiner takes the dead slot instead of growing the list.
        let third = st.add_in_link(b"fed/three", "three".into(), None, now);
        assert_eq!(third, first);
        assert_eq!(st.peers.len(), 2);
        assert!(st.peers[third].is_in(b"fed/three"));
        assert!(st.peers[third].alive);
    }
}
