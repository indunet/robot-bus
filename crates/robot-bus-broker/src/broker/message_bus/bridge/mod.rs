//! Federated XSUB/XPUB forwarder: broker↔broker topic links.
//!
//! Local clients keep the 2-frame wire format `[topic][payload]`. Between brokers:
//!
//! - **Join links** ([`link`]): the joining broker connects one DEALER to the joined
//!   broker's federation ROUTER. Both sides exchange their subscription demand and send
//!   `DATA` frames only for topics the other side wants. Only the joining broker needs
//!   `--peer`; the joined broker learns about the link when it connects. TCP links add a
//!   second connection for topics with large payloads, so they do not delay small ones.
//!
//! `hop_path` is a comma-separated list of `broker_id`s (loop prevention). Reserved
//! `/robot_bus` console / status topics stay local: never sent to peers, never accepted
//! from peers, never part of the demand sent to peers.

mod dedup;
mod link;
mod types;

use crate::zmq::{self, Context as ZmqContext, Socket, SocketType};
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use self::dedup::{Dedup, epoch_tag, hop_id, parse_stamp};
use self::link::{
    BULK_BYTES, CMD_DATA, CMD_HELLO, CMD_LANE, CMD_RESYNC, CMD_SET, CMD_SUB, CMD_TYPES, CMD_UNSUB,
    CMD_WELCOME, DEFER, FULL_SYNC_INTERVAL, HELLO_INTERVAL, LINK_TIMEOUT, Link, Side,
};
use super::BusConfig;
use super::metrics::{MessageMetrics, PeerSnapshot};
use super::peer::MessagePeer;
use crate::broker::graph::{GraphState, TopicTypeRegistry};
use crate::broker::rpc_link::{self, join_epoch};
use crate::console_topics;

const HOP_SEP: char = ',';
const POLL_MS: i64 = 100;
/// Bulk messages handled before small topics are polled again.
const BULK_BATCH: usize = 16;

/// Where a message entered the forwarder.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// A local client (2-frame message on XSUB).
    Local,
    /// A join link (index into `Forwarder::links`).
    Link(usize),
}

struct Forwarder {
    id: String,
    epoch: String,
    /// `epoch` shortened for origin stamps (see [`dedup`]).
    epoch_tag: String,
    /// Counter for the stamps this broker puts on messages it originates.
    next_seq: u64,
    /// Drops the second copy of a message that arrived over two paths.
    dedup: Dedup,
    xsub: Socket,
    xpub: Socket,
    /// Federation ROUTER (joining brokers connect here). `None`: joins disabled.
    router: Option<Socket>,
    instance: Option<uuid::Uuid>,
    metrics: Option<Arc<MessageMetrics>>,
    /// Topic prefixes with a subscriber on our XPUB.
    client_demand: HashSet<String>,
    /// Topic prefixes currently subscribed on our XSUB (what local publishers see).
    upstream: super::TransportFilters,
    topic_types: Arc<TopicTypeRegistry>,
    types_dirty: bool,
    links: Vec<Link>,
    /// Topics that have carried a payload of [`BULK_BYTES`]. They stay on the bulk lane, so
    /// one topic does not alternate between connections and arrive out of order.
    bulk_topics: HashSet<String>,
    /// Peers we configured with a join link; used to decide link ownership.
    configured_join: HashSet<String>,
    demand_dirty: bool,
    peers_dirty: bool,
    snd_hwm: i32,
    rcv_hwm: i32,
}

pub(super) struct JoinRouter {
    pub graph: Option<Arc<GraphState>>,
    pub socket: Option<Socket>,
    pub instance: Option<uuid::Uuid>,
}

/// Run the federated forwarder until `shutdown` is set.
pub(super) fn run_federated(
    context: &ZmqContext,
    xsub: Socket,
    xpub: Socket,
    join: JoinRouter,
    config: &BusConfig,
    shutdown: &AtomicBool,
    metrics: Option<Arc<MessageMetrics>>,
) -> Result<()> {
    let id = if config.broker_id.is_empty() {
        uuid::Uuid::new_v4().to_string()
    } else {
        config.broker_id.clone()
    };

    xpub.set_xpub_verbose(true)
        .context("enable XPUB verbose subscriptions")?;

    let epoch = rpc_link::epoch();
    let mut fwd = Forwarder {
        id,
        epoch_tag: epoch_tag(epoch.split_once(':').map_or("", |(_, id)| id)),
        epoch,
        next_seq: 0,
        dedup: Dedup::default(),
        xsub,
        xpub,
        router: join.socket,
        instance: join.instance,
        metrics,
        client_demand: HashSet::new(),
        upstream: join
            .graph
            .as_ref()
            .map(|g| Arc::clone(&g.transport_filters))
            .unwrap_or_default(),
        topic_types: join
            .graph
            .map(|g| Arc::clone(&g.topic_types))
            .unwrap_or_default(),
        types_dirty: false,
        links: Vec::new(),
        bulk_topics: HashSet::new(),
        configured_join: HashSet::new(),
        demand_dirty: false,
        peers_dirty: !config.peers.is_empty(),
        snd_hwm: config.snd_hwm,
        rcv_hwm: config.rcv_hwm,
    };
    let now = Instant::now();
    for peer in &config.peers {
        fwd.add_peer(context, peer, now)?;
    }
    log::info!(
        "message_bus federation forwarder running: broker_id={} peers={} joinable={}",
        fwd.id,
        config.peers.len(),
        fwd.router.is_some()
    );
    fwd.run(shutdown)
}

impl Forwarder {
    fn add_peer(&mut self, context: &ZmqContext, peer: &MessagePeer, now: Instant) -> Result<()> {
        let fed = &peer.fed;
        let socket = self.connect_dealer(context, fed)?;
        if !peer.broker_id.is_empty() {
            self.configured_join.insert(peer.broker_id.clone());
        }
        let transport = fed.split_once("://").map(|(scheme, _)| scheme.to_owned());
        // Same-host transports have no bandwidth shortage to isolate small topics from.
        let bulk = (transport.as_deref() == Some("tcp"))
            .then(|| self.connect_dealer(context, fed))
            .transpose()?;
        let mut link = Link::new_out(socket, bulk, peer.broker_id.clone(), now);
        link.transport = transport;
        self.links.push(link);
        Ok(())
    }

    fn connect_dealer(&self, context: &ZmqContext, fed: &str) -> Result<Socket> {
        let socket = context
            .socket(SocketType::DEALER)
            .context("create federation DEALER")?;
        socket.set_linger(0).context("federation linger")?;
        crate::broker::federation::apply_hwm(&socket, self.snd_hwm, self.rcv_hwm)?;
        socket.set_immediate(true).context("federation immediate")?;
        socket
            .connect(fed)
            .with_context(|| format!("connect federation DEALER -> {fed}"))?;
        Ok(socket)
    }

    fn run(&mut self, shutdown: &AtomicBool) -> Result<()> {
        while !shutdown.load(Ordering::Acquire) {
            let out_links: Vec<usize> = self
                .links
                .iter()
                .enumerate()
                .filter(|(_, l)| matches!(l.side, Side::Out(_)))
                .map(|(i, _)| i)
                .collect();

            let mut items = Vec::with_capacity(3 + 2 * out_links.len());
            items.push(self.xsub.as_poll_item(zmq::POLLIN));
            items.push(self.xpub.as_poll_item(zmq::POLLIN));
            let router_slot = self.router.as_ref().map(|r| {
                items.push(r.as_poll_item(zmq::POLLIN));
                items.len() - 1
            });
            let out_base = items.len();
            for &i in &out_links {
                if let Side::Out(sock) = &self.links[i].side {
                    items.push(sock.as_poll_item(zmq::POLLIN));
                }
            }
            let bulk_base = items.len();
            let mut bulk_links = Vec::new();
            for &i in &out_links {
                if let Some(Side::Out(sock)) = &self.links[i].bulk {
                    items.push(sock.as_poll_item(zmq::POLLIN));
                    bulk_links.push(i);
                }
            }

            if zmq::poll(&mut items, POLL_MS).is_err() {
                break;
            }
            let xsub_ready = items[0].is_readable();
            let xpub_ready = items[1].is_readable();
            let router_ready = router_slot.is_some_and(|s| items[s].is_readable());
            let out_ready: Vec<bool> = (0..out_links.len())
                .map(|i| items[out_base + i].is_readable())
                .collect();
            let bulk_ready: Vec<bool> = (0..bulk_links.len())
                .map(|i| items[bulk_base + i].is_readable())
                .collect();
            drop(items);

            if xsub_ready {
                while let Ok(frames) = self.xsub.recv_multipart(zmq::DONTWAIT) {
                    self.on_xsub(&frames)?;
                }
            }
            if xpub_ready {
                while let Ok(frames) = self.xpub.recv_multipart(zmq::DONTWAIT) {
                    self.on_subscription(&frames)?;
                }
            }
            if router_ready {
                self.on_router()?;
            }
            for (slot, ready) in out_ready.into_iter().enumerate() {
                if ready {
                    self.on_dealer(out_links[slot])?;
                }
            }
            for (slot, ready) in bulk_ready.into_iter().enumerate() {
                if ready {
                    self.on_bulk_dealer(bulk_links[slot])?;
                }
            }

            self.tick(Instant::now())?;
        }
        Ok(())
    }

    // ── data path ────────────────────────────────────────────────────────

    fn on_xsub(&mut self, frames: &[Vec<u8>]) -> Result<()> {
        match frames.len() {
            2 => self.route(&frames[0], &frames[1], "", Source::Local),
            // Ignore unexpected shapes (e.g. malformed clients).
            _ => Ok(()),
        }
    }

    /// Deliver a message to local subscribers and forward it to every peer that wants it.
    fn route(&mut self, topic: &[u8], payload: &[u8], hops: &str, src: Source) -> Result<()> {
        let topic_str = std::str::from_utf8(topic).unwrap_or("");
        let federate = should_federate(topic_str);
        // A SUB or TYPES frame can precede DATA in the same poll batch.
        // Publish metadata before the first sample reaches echo or the next hop.
        self.sync_types();
        let origin = if src != Source::Local {
            if !federate || hop_contains(hops, &self.id) {
                return Ok(());
            }
            // The same message can arrive over two paths (brokers linked in a cycle).
            // Only the first copy is delivered and relayed; the broker on the other path
            // has already seen it, so every broker that wants it still gets one copy.
            let Some(stamp) = parse_stamp(hops) else {
                return Ok(());
            };
            if self.dedup.is_duplicate(&stamp, Instant::now()) {
                log::trace!(
                    "federation: dropped duplicate of {}#{} on {topic_str}",
                    stamp.origin,
                    stamp.seq
                );
                return Ok(());
            }
            stamp.origin
        } else {
            &self.id
        };
        self.xpub
            .send_multipart([topic, payload], 0)
            .context("deliver to local XPUB")?;
        if let Some(metrics) = &self.metrics {
            metrics.record_from(topic_str, (topic.len() + payload.len()) as u64, origin);
        }
        if !federate || self.links.is_empty() {
            return Ok(());
        }

        let out_hops = if src == Source::Local {
            self.originate()
        } else {
            format!("{hops}{HOP_SEP}{}", self.id)
        };
        let bulk = self.is_bulk(topic_str, payload.len());
        for (i, link) in self.links.iter().enumerate() {
            if src == Source::Link(i) || !link.active() || hop_contains(hops, &link.peer_id) {
                continue;
            }
            if link.wants(topic_str) {
                link.send_data(
                    self.router.as_ref(),
                    &[CMD_DATA, topic, out_hops.as_bytes(), payload],
                    bulk,
                );
            }
        }
        Ok(())
    }

    /// Whether `topic` belongs on the bulk lane, judging by this and earlier payloads.
    fn is_bulk(&mut self, topic: &str, payload_len: usize) -> bool {
        // Live and replayed samples of a retained topic must share a lane.
        let logical = crate::runtime::retained_topic::internal_source_topic(topic).unwrap_or(topic);
        if self.bulk_topics.contains(logical) {
            return true;
        }
        if payload_len < BULK_BYTES {
            return false;
        }
        self.bulk_topics.insert(logical.to_owned());
        true
    }

    /// Hop path for a message this broker publishes to its peers: its own id, stamped with
    /// a per-start epoch and a sequence number so receivers can drop duplicates.
    fn originate(&mut self) -> String {
        self.next_seq += 1;
        format!("{}#{}#{}", self.id, self.epoch_tag, self.next_seq)
    }

    // ── demand ───────────────────────────────────────────────────────────

    /// A subscription event from our XPUB (local client).
    fn on_subscription(&mut self, frames: &[Vec<u8>]) -> Result<()> {
        let Some((topic, is_sub)) = parse_subscription(frames) else {
            return Ok(());
        };
        let changed = if is_sub {
            self.client_demand.insert(topic.clone())
        } else {
            self.client_demand.remove(&topic)
        };
        if changed {
            self.refresh_upstream(&topic)?;
            self.demand_dirty = true;
        }
        Ok(())
    }

    /// Keep our XSUB subscribed to exactly the topics somebody (client or peer) wants,
    /// so local publishers only publish what is needed.
    fn refresh_upstream(&mut self, topic: &str) -> Result<()> {
        let wanted = self.client_demand.contains(topic)
            || self.links.iter().any(|l| l.peer_demand.contains(topic));
        {
            let mut upstream = self.upstream.lock().unwrap_or_else(|e| e.into_inner());
            if wanted == upstream.contains(topic) {
                return Ok(());
            }
            if wanted {
                upstream.insert(topic.to_owned());
            } else {
                upstream.remove(topic);
            }
        }
        let mut frame = Vec::with_capacity(topic.len() + 1);
        frame.push(u8::from(wanted));
        frame.extend_from_slice(topic.as_bytes());
        self.xsub
            .send(&frame, 0)
            .context("update XSUB subscription")?;
        Ok(())
    }

    /// Replace a link's demand with `new` and update what local publishers see.
    fn set_peer_demand(&mut self, idx: usize, new: HashSet<String>) -> Result<()> {
        let old = std::mem::replace(&mut self.links[idx].peer_demand, new);
        let changed: Vec<String> = old
            .symmetric_difference(&self.links[idx].peer_demand)
            .cloned()
            .collect();
        for topic in &changed {
            self.refresh_upstream(topic)?;
        }
        if !changed.is_empty() {
            self.demand_dirty = true;
        }
        Ok(())
    }

    /// What we want from link `idx`: our clients' demand plus every other link's demand
    /// (so brokers in a chain relay), minus reserved topics.
    fn desired_demand(&self, idx: usize) -> HashSet<String> {
        let mut out: HashSet<String> = self
            .client_demand
            .iter()
            .filter(|t| should_federate(t))
            .cloned()
            .collect();
        for (i, other) in self.links.iter().enumerate() {
            if i != idx && other.active() {
                out.extend(
                    other
                        .peer_demand
                        .iter()
                        .filter(|t| should_federate(t))
                        .cloned(),
                );
            }
        }
        out
    }

    fn sync_demand(&mut self, now: Instant) {
        for idx in 0..self.links.len() {
            if !self.links[idx].active() {
                continue;
            }
            let desired = self.desired_demand(idx);
            let router = self.router.as_ref();
            let link = &mut self.links[idx];
            if now >= link.full_due {
                let mut frames: Vec<&[u8]> = Vec::with_capacity(desired.len() + 1);
                frames.push(CMD_SET);
                frames.extend(desired.iter().map(|t| t.as_bytes()));
                if link.send(router, &frames) {
                    link.sent_demand = desired;
                    link.full_due = now + FULL_SYNC_INTERVAL;
                }
                continue;
            }
            let added: Vec<String> = desired.difference(&link.sent_demand).cloned().collect();
            let removed: Vec<String> = link.sent_demand.difference(&desired).cloned().collect();
            for topic in added {
                if link.send(router, &[CMD_SUB, topic.as_bytes()]) {
                    link.sent_demand.insert(topic);
                }
            }
            for topic in removed {
                if link.send(router, &[CMD_UNSUB, topic.as_bytes()]) {
                    link.sent_demand.remove(&topic);
                }
            }
        }
    }

    // ── link control ─────────────────────────────────────────────────────

    fn on_router(&mut self) -> Result<()> {
        loop {
            let Some(router) = &self.router else {
                return Ok(());
            };
            let Ok(frames) = router.recv_multipart(zmq::DONTWAIT) else {
                return Ok(());
            };
            if frames.len() < 2
                || crate::broker::federation::answer_probe(
                    router,
                    &frames,
                    self.instance,
                    super::FED_CHANNEL,
                )
            {
                continue;
            }
            let now = Instant::now();
            if frames[1] == CMD_HELLO {
                self.on_hello(&frames, now)?;
                continue;
            }
            if frames[1] == CMD_LANE {
                self.on_lane(&frames, now);
                continue;
            }
            if let Some(idx) = self.links.iter().position(|l| l.is_bulk_in(&frames[0])) {
                self.on_bulk_frame(idx, &frames[1], &frames[2..], now)?;
                continue;
            }
            let Some(idx) = self.links.iter().position(|l| l.is_in(&frames[0])) else {
                continue; // not joined (or expired): its next HELLO re-creates the link
            };
            self.on_link_frame(idx, &frames[1], &frames[2..], now)?;
        }
    }

    /// `[identity] HELLO id epoch [LANE]`
    fn on_hello(&mut self, frames: &[Vec<u8>], now: Instant) -> Result<()> {
        if !matches!(frames.len(), 4 | 5) || frames.get(4).is_some_and(|flag| flag != CMD_LANE) {
            return Ok(());
        }
        let Some(epoch) = join_epoch(&frames[3]).map(str::to_owned) else {
            return Ok(());
        };
        let has_lane = frames.len() == 5;
        let identity = frames[0].clone();
        let peer_id = String::from_utf8_lossy(&frames[2]).into_owned();
        if peer_id.is_empty() || crate::broker::validate_broker_id(&peer_id).is_err() {
            return Ok(());
        }
        let existing = self.links.iter().position(|l| l.is_in(&identity));

        // Both brokers configured each other: the link belongs to the smaller id. We keep
        // ours and tell the joiner to stay passive.
        if self.id.as_str() < peer_id.as_str() && self.configured_join.contains(&peer_id) {
            if let Some(idx) = existing {
                self.remove_link(idx)?;
            }
            self.send_router(
                &identity,
                &[
                    CMD_WELCOME,
                    self.id.as_bytes(),
                    self.epoch.as_bytes(),
                    DEFER,
                ],
            );
            return Ok(());
        }

        if let Some(idx) = existing {
            if self.links[idx].peer_epoch.as_deref() == Some(epoch.as_str()) {
                self.links[idx].last_seen = now;
                self.send_router(
                    &identity,
                    &[CMD_WELCOME, self.id.as_bytes(), self.epoch.as_bytes()],
                );
                return Ok(());
            }
            // Same connection, new process state: forget what the old one wanted.
            self.remove_link(idx)?;
        }

        self.peers_dirty = true;
        self.links.push(Link::new_in(
            identity.clone(),
            peer_id,
            epoch,
            has_lane,
            now,
        ));
        self.send_router(
            &identity,
            &[CMD_WELCOME, self.id.as_bytes(), self.epoch.as_bytes()],
        );
        if !has_lane {
            self.link_up(self.links.len() - 1, now);
        }
        Ok(())
    }

    /// All connections are attached: exchange the complete demand in both directions.
    fn link_up(&mut self, idx: usize, now: Instant) {
        let link = &mut self.links[idx];
        log::info!("federation: link to broker {} is up", link.peer_id);
        link.sent_demand.clear();
        link.full_due = now;
        link.send(self.router.as_ref(), &[CMD_RESYNC]);
        self.demand_dirty = true;
        self.peers_dirty = true;
    }

    /// `[identity] LANE id epoch`: the second connection of a joined broker.
    fn on_lane(&mut self, frames: &[Vec<u8>], now: Instant) {
        let [identity, _, id, epoch] = frames else {
            return;
        };
        // Unknown until its HELLO arrives on the first connection; the joiner retries.
        let Some(idx) = self.links.iter().position(|l| {
            matches!(l.side, Side::In(_))
                && l.peer_id.as_bytes() == id.as_slice()
                && l.peer_epoch.as_ref().map(String::as_bytes) == Some(epoch.as_slice())
        }) else {
            return;
        };
        let link = &mut self.links[idx];
        link.bulk = Some(Side::In(identity.clone()));
        let was_attached = std::mem::replace(&mut link.attached, true);
        self.send_router(identity, &[CMD_LANE]);
        if !was_attached {
            self.link_up(idx, now);
        }
    }

    /// Frames on a bulk connection. They never refresh `Link::last_seen`: a dead first
    /// connection must be noticed even while bulk data still flows.
    fn on_bulk_frame(
        &mut self,
        idx: usize,
        cmd: &[u8],
        rest: &[Vec<u8>],
        now: Instant,
    ) -> Result<()> {
        let link = &mut self.links[idx];
        if cmd == CMD_LANE && link.alive && !link.passive && !link.attached {
            link.attached = true;
            self.link_up(idx, now);
        } else if cmd == CMD_DATA && rest.len() == 3 && link.active() {
            let hops = std::str::from_utf8(&rest[1]).unwrap_or("");
            self.route(&rest[0], &rest[2], hops, Source::Link(idx))?;
        }
        Ok(())
    }

    fn on_bulk_dealer(&mut self, idx: usize) -> Result<()> {
        for _ in 0..BULK_BATCH {
            let frames = {
                let Some(Side::Out(sock)) = &self.links[idx].bulk else {
                    return Ok(());
                };
                match sock.recv_multipart(zmq::DONTWAIT) {
                    Ok(f) => f,
                    Err(_) => return Ok(()),
                }
            };
            if let Some((cmd, rest)) = frames.split_first() {
                self.on_bulk_frame(idx, cmd, rest, Instant::now())?;
            }
        }
        Ok(())
    }

    /// Announce an outbound bulk connection. Repeated, because the peer knows it by a
    /// connection identity that changes when it reconnects.
    fn announce_lane(&mut self, idx: usize, now: Instant) {
        let link = &mut self.links[idx];
        let Some(lane @ Side::Out(_)) = &link.bulk else {
            return;
        };
        if !link.alive || link.passive || now < link.next_lane {
            return;
        }
        let sent = lane.send(None, &[CMD_LANE, self.id.as_bytes(), self.epoch.as_bytes()]);
        // IMMEDIATE can reject the frame before connect completes.
        let retry = std::time::Duration::from_millis(POLL_MS as u64);
        link.next_lane = now + if sent { HELLO_INTERVAL } else { retry };
    }

    fn send_router(&self, identity: &[u8], frames: &[&[u8]]) {
        if let Some(router) = &self.router {
            let _ = router.send_multipart(
                std::iter::once(identity).chain(frames.iter().copied()),
                zmq::DONTWAIT,
            );
        }
    }

    fn on_dealer(&mut self, idx: usize) -> Result<()> {
        loop {
            let frames = {
                let Side::Out(sock) = &self.links[idx].side else {
                    return Ok(());
                };
                match sock.recv_multipart(zmq::DONTWAIT) {
                    Ok(f) => f,
                    Err(_) => return Ok(()),
                }
            };
            if frames.is_empty() {
                continue;
            }
            let now = Instant::now();
            if frames[0] == CMD_WELCOME {
                self.on_welcome(idx, &frames, now)?;
            } else {
                self.on_link_frame(idx, &frames[0], &frames[1..], now)?;
            }
        }
    }

    /// `WELCOME id epoch [DEFER]`
    fn on_welcome(&mut self, idx: usize, frames: &[Vec<u8>], now: Instant) -> Result<()> {
        if !matches!(frames, [_, _, _] | [_, _, _, _])
            || frames.get(3).is_some_and(|flag| flag != DEFER)
            || frames[1].is_empty()
        {
            return Ok(());
        }
        let Some(epoch) = join_epoch(&frames[2]).map(str::to_owned) else {
            return Ok(());
        };
        let peer_id = String::from_utf8_lossy(&frames[1]).into_owned();
        if peer_id.is_empty() || crate::broker::validate_broker_id(&peer_id).is_err() {
            return Ok(());
        }
        let defer = frames.get(3).is_some_and(|f| f == DEFER);

        let (mut resync, mut forget_peer) = (false, false);
        {
            let link = &mut self.links[idx];
            link.last_seen = now;
            self.peers_dirty = true;
            link.rtt = link.hello_sent.take().map(|sent| now.duration_since(sent));
            if link.peer_id.is_empty() {
                link.peer_id = peer_id.clone();
            }
            if !link.alive {
                link.alive = true;
                resync = true;
            }
            if link.peer_epoch.as_deref().is_some_and(|old| old != epoch) {
                // The peer restarted: what it wanted before is gone, and it knows nothing of us.
                forget_peer = true;
                resync = true;
            }
            link.peer_epoch = Some(epoch);
            if link.passive != defer {
                link.passive = defer;
                if defer {
                    log::info!(
                        "federation: broker {peer_id} also configured this broker; its link \
                         carries the traffic, keeping this connection idle"
                    );
                    forget_peer = true;
                    link.sent_demand.clear();
                } else {
                    log::info!("federation: link to broker {peer_id} is active again");
                    resync = true;
                }
            }
        }
        if forget_peer {
            self.reset_peer(idx)?;
        }
        // With a bulk lane, the link comes up when the peer confirms it.
        if resync && self.links[idx].active() {
            self.link_up(idx, now);
        }
        Ok(())
    }

    /// Frames shared by both link sides (`SUB`, `UNSUB`, `SET`, `RESYNC`, `TYPES`, `DATA`).
    fn on_link_frame(
        &mut self,
        idx: usize,
        cmd: &[u8],
        rest: &[Vec<u8>],
        now: Instant,
    ) -> Result<()> {
        if !self.links[idx].active() {
            return Ok(());
        }
        self.links[idx].last_seen = now;
        if cmd == CMD_DATA {
            if rest.len() == 3 {
                let hops = std::str::from_utf8(&rest[1]).unwrap_or("");
                self.route(&rest[0], &rest[2], hops, Source::Link(idx))?;
            }
        } else if cmd == CMD_TYPES {
            self.receive_types(idx, rest);
        } else if cmd == CMD_SUB || cmd == CMD_UNSUB {
            let Some(topic) = rest.first() else {
                return Ok(());
            };
            let topic = String::from_utf8_lossy(topic).into_owned();
            if !should_federate(&topic) {
                return Ok(());
            }
            let changed = if cmd == CMD_SUB {
                self.links[idx].peer_demand.insert(topic.clone())
            } else {
                self.links[idx].peer_demand.remove(&topic)
            };
            if changed {
                self.types_dirty = true;
                self.refresh_upstream(&topic)?;
                self.demand_dirty = true;
            }
        } else if cmd == CMD_SET {
            let new: HashSet<String> = rest
                .iter()
                .map(|t| String::from_utf8_lossy(t).into_owned())
                .filter(|t| should_federate(t))
                .collect();
            self.set_peer_demand(idx, new)?;
            // A periodic SET repairs a lost announcement (including a withdrawal).
            self.links[idx].sent_types = None;
            self.types_dirty = true;
        } else if cmd == CMD_RESYNC {
            self.links[idx].full_due = now;
            self.demand_dirty = true;
        }
        Ok(())
    }

    fn reset_peer(&mut self, idx: usize) -> Result<()> {
        self.set_peer_demand(idx, HashSet::new())?;
        let link = &mut self.links[idx];
        link.attached = link.bulk.is_none();
        link.next_lane = Instant::now();
        link.received_types.clear();
        link.sent_types = None;
        self.types_dirty = true;
        Ok(())
    }

    fn remove_link(&mut self, idx: usize) -> Result<()> {
        self.reset_peer(idx)?;
        self.peers_dirty = true;
        let link = self.links.remove(idx);
        log::info!("federation: link to broker {} closed", link.peer_id);
        Ok(())
    }

    /// Timers: hello, link expiry, demand sync.
    fn tick(&mut self, now: Instant) -> Result<()> {
        let mut idx = 0;
        while idx < self.links.len() {
            self.announce_lane(idx, now);
            match &self.links[idx].side {
                Side::Out(_) => {
                    if now >= self.links[idx].next_hello {
                        let (id, epoch) = (self.id.clone(), self.epoch.clone());
                        let mut hello = vec![CMD_HELLO, id.as_bytes(), epoch.as_bytes()];
                        if self.links[idx].bulk.is_some() {
                            hello.push(CMD_LANE);
                        }
                        let sent = self.links[idx].send(None, &hello);
                        if sent {
                            // No sequence in WELCOME. Skip ambiguous overlapping probes.
                            let link = &mut self.links[idx];
                            link.hello_sent = link.hello_sent.is_none().then_some(now);
                        }
                        // IMMEDIATE can reject the first HELLO before connect completes.
                        let retry = std::time::Duration::from_millis(POLL_MS as u64);
                        self.links[idx].next_hello =
                            now + if sent { HELLO_INTERVAL } else { retry };
                    }
                    let link = &self.links[idx];
                    if link.alive && now.duration_since(link.last_seen) > LINK_TIMEOUT {
                        log::warn!("federation: link to broker {} is down", link.peer_id);
                        self.reset_peer(idx)?;
                        let link = &mut self.links[idx];
                        self.peers_dirty = true;
                        link.rtt = None;
                        link.hello_sent = None;
                        link.alive = false;
                        link.peer_epoch = None;
                        link.sent_demand.clear();
                    }
                    idx += 1;
                }
                Side::In(_) => {
                    if now.duration_since(self.links[idx].last_seen) > LINK_TIMEOUT {
                        self.remove_link(idx)?;
                    } else {
                        idx += 1;
                    }
                }
            }
        }

        if self.peers_dirty {
            self.peers_dirty = false;
            if let Some(metrics) = &self.metrics {
                let mut peers: Vec<_> = self
                    .links
                    .iter()
                    .filter(|link| !link.passive)
                    .map(|link| PeerSnapshot {
                        broker_id: link.peer_id.clone(),
                        direction: if matches!(link.side, Side::Out(_)) {
                            "out"
                        } else {
                            "in"
                        },
                        status: if link.alive && link.attached {
                            "connected"
                        } else {
                            "disconnected"
                        },
                        transport: link.transport.clone(),
                        rtt_ms: link.rtt.map(|rtt| rtt.as_secs_f64() * 1000.0),
                    })
                    .collect();
                peers.sort_by(|a, b| a.broker_id.cmp(&b.broker_id));
                *metrics.peers.lock().unwrap_or_else(|e| e.into_inner()) = peers;
            }
        }

        let sync_due = self.links.iter().any(|l| l.active() && now >= l.full_due);
        if self.demand_dirty || sync_due {
            self.demand_dirty = false;
            self.sync_demand(now);
            self.types_dirty |= !self.links.is_empty();
        }
        self.sync_types();
        Ok(())
    }
}

// ── helpers ──────────────────────────────────────────────────────────────

fn parse_subscription(frames: &[Vec<u8>]) -> Option<(String, bool)> {
    let frame = frames.first()?;
    if frame.is_empty() {
        return None;
    }
    let is_sub = match frame[0] {
        1 => true,
        0 => false,
        _ => return None,
    };
    let topic = String::from_utf8_lossy(&frame[1..]).into_owned();
    Some((topic, is_sub))
}

/// Console / status namespace stays per-broker; do not federate `/robot_bus*`.
fn should_federate(topic: &str) -> bool {
    let logical = crate::runtime::retained_topic::internal_source_topic(topic).unwrap_or(topic);
    !console_topics::is_reserved_name(logical)
}

/// Whether `broker_id` is the stamped origin or one of the relays.
fn hop_contains(hops: &str, broker_id: &str) -> bool {
    !broker_id.is_empty() && hops.split(HOP_SEP).any(|h| hop_id(h) == broker_id)
}

#[cfg(test)]
mod hop_tests {
    use super::link::topic_wanted;
    use super::*;

    #[test]
    fn stamped_origin_still_counts_as_a_hop() {
        // The origin's id is what loop prevention looks for, stamp or not.
        assert!(hop_contains("a#0a1b2c3d#7,b", "a"));
        assert!(hop_contains("a#0a1b2c3d#7,b", "b"));
        assert!(!hop_contains("a#0a1b2c3d#7,b", "a#0a1b2c3d#7"));
        assert!(!hop_contains("a#0a1b2c3d#7", "c"));
    }

    #[test]
    fn federation_demand_uses_the_node_filter_rule() {
        let mut s = HashSet::new();
        assert!(!topic_wanted(&s, "robot/pose"));
        s.insert("robot/".to_string());
        assert!(topic_wanted(&s, "robot/pose"));
        assert!(!topic_wanted(&s, "other"));
        // An empty filter selects nothing, as for native nodes and WebSocket clients.
        s.insert(String::new());
        assert!(!topic_wanted(&s, "other"));
    }

    #[test]
    fn reserved_console_topics_are_not_federated() {
        assert!(!should_federate("/robot_bus/status"));
        assert!(!should_federate("/robot_bus/topics"));
        assert!(!should_federate("/robot_bus/topology"));
        assert!(!should_federate("/robot_bus/status/detail"));
        assert!(!should_federate("/robot_bus"));
        assert!(should_federate("fleet/pose"));
        assert!(should_federate("/robot1/imu"));
    }
}
