//! Shared service and action federation links. The ROUTER consumes the
//! routing id, so the receiving DEALER sees one frame even on a disconnect.
//! Keep IMMEDIATE on: queuing calls offline can execute them after a timeout.

use crate::zmq::{self, Socket};
use anyhow::{Context, Result, ensure};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

const MAGIC: &[u8] = b"RBF\x01";
const MAX_FIELDS: usize = 5;

/// Discovery and JOIN both identify the required ROUTER-to-DEALER wire format.
pub(super) const RPC_FRAME: &str = "rbf1";

pub(super) fn epoch() -> String {
    format!("{RPC_FRAME}:{}", Uuid::new_v4().simple())
}

pub(super) fn join_epoch(raw: &[u8]) -> Option<&str> {
    let epoch = std::str::from_utf8(raw).ok()?;
    let (version, id) = epoch.split_once(':')?;
    (version == RPC_FRAME && !id.is_empty()).then_some(epoch)
}

pub(super) const FED_ID_PREFIX: &str = "fed/";
pub(super) const CMD_JOIN: &[u8] = b"JOIN";
pub(super) const CMD_JOIN_ACK: &[u8] = b"JOIN_ACK";
pub(super) const CMD_READY_FED: &[u8] = b"READY_FED";
/// On mutual configuration the smaller broker id owns the active link.
pub(super) const DEFER: &[u8] = b"DEFER";
pub(super) const JOIN_INTERVAL: Duration = Duration::from_secs(1);

/// How a link reaches the peer.
pub(super) enum LinkKind {
    /// Our DEALER connected to the peer's RPC backend (a configured `--peer`).
    Out(Socket),
    /// The peer joined our backend (`fed/<id>` identity); we answer through the backend ROUTER.
    In(Vec<u8>),
}

pub(super) struct PeerLink {
    pub(super) kind: LinkKind,
    /// Peer broker id (from config, or a `JOIN`).
    pub(super) peer_broker_id: Option<String>,
    /// name -> (origin, hop) we currently advertise on this link.
    pub(super) advertised: HashMap<String, (String, String)>,
    /// Out: the peer owns this pair's link; we only keep the connection.
    pub(super) passive: bool,
    /// Out: the peer answered `JOIN` recently. In: the peer sent `JOIN` recently.
    pub(super) alive: bool,
    pub(super) last_seen: Instant,
    /// The peer's process epoch (from `JOIN` / `JOIN_ACK`); a change means it restarted.
    pub(super) epoch: Option<String>,
    pub(super) next_join: Instant,
}

impl PeerLink {
    /// Advertisements and heartbeats flow on this link.
    pub(super) fn enabled(&self) -> bool {
        self.alive && !self.passive
    }

    pub(super) fn is_in(&self, identity: &[u8]) -> bool {
        matches!(&self.kind, LinkKind::In(id) if id == identity)
    }

    /// Our DEALER (Out links only).
    pub(super) fn dealer(&self) -> Option<&Socket> {
        match &self.kind {
            LinkKind::Out(sock) => Some(sock),
            LinkKind::In(_) => None,
        }
    }

    /// Send control / reply frames toward the peer without blocking.
    pub(super) fn send(&self, backend: &Socket, frames: &[&[u8]]) -> bool {
        match &self.kind {
            LinkKind::Out(dealer) => dealer
                .send_multipart(frames.iter().copied(), zmq::DONTWAIT)
                .is_ok(),
            LinkKind::In(identity) => {
                send_to_peer(backend, identity, frames, zmq::DONTWAIT).is_ok()
            }
        }
    }
}

/// IMMEDIATE rejects JOIN while the connection is opening. Retry soon in
/// that case, then use the normal heartbeat cadence once it is sent.
pub(super) fn send_joins(peers: &mut [PeerLink], epoch: &str, now: Instant, interval: Duration) {
    for link in peers {
        let LinkKind::Out(dealer) = &link.kind else {
            continue;
        };
        if now >= link.next_join {
            let sent = dealer.send_multipart([CMD_JOIN, epoch.as_bytes()], zmq::DONTWAIT);
            link.next_join = now
                + if sent.is_ok() {
                    interval
                } else {
                    interval.min(Duration::from_millis(100))
                };
        }
    }
}

/// Refreshing the full set also repairs missed advertisements after a restart.
pub(super) fn refresh_routes(peers: &[PeerLink], backend: &Socket) {
    for link in peers.iter().filter(|p| p.enabled()) {
        for (name, (origin, hop)) in &link.advertised {
            link.send(
                backend,
                &[
                    CMD_READY_FED,
                    name.as_bytes(),
                    origin.as_bytes(),
                    hop.as_bytes(),
                ],
            );
        }
    }
}

pub(super) fn connect_peer(
    context: &zmq::Context,
    backend: &str,
    broker_id: &str,
    peer_broker_id: &str,
    snd_hwm: i32,
    rcv_hwm: i32,
) -> Result<PeerLink> {
    let dealer = context
        .socket(zmq::SocketType::DEALER)
        .context("create federation DEALER")?;
    dealer.set_linger(0).context("set linger")?;
    // Calls and control frames share this pipe and are sent without blocking.
    dealer.set_sndhwm(snd_hwm.max(1000)).context("set sndhwm")?;
    dealer.set_rcvhwm(rcv_hwm.max(1000)).context("set rcvhwm")?;
    dealer.set_immediate(true).context("set immediate")?;
    let identity = format!("{FED_ID_PREFIX}{broker_id}");
    dealer
        .set_identity(identity.as_bytes())
        .context("set federation identity")?;
    dealer
        .connect(backend)
        .with_context(|| format!("connect federation DEALER to {backend}"))?;
    Ok(PeerLink {
        kind: LinkKind::Out(dealer),
        peer_broker_id: if peer_broker_id.is_empty() {
            None
        } else {
            Some(peer_broker_id.to_string())
        },
        advertised: HashMap::new(),
        passive: false,
        alive: false,
        last_seen: Instant::now(),
        epoch: None,
        next_join: Instant::now(),
    })
}

pub(super) fn parse_fed_broker_id(identity: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(identity).ok()?;
    s.strip_prefix(FED_ID_PREFIX)
        .filter(|id| !id.is_empty() && super::validate_broker_id(id).is_ok())
        .map(str::to_string)
}

/// Index of the outgoing joining link to `peer_id`.
pub(super) fn find_join_link(peers: &[PeerLink], peer_id: &str) -> Option<usize> {
    peers
        .iter()
        .position(|p| p.dealer().is_some() && p.peer_broker_id.as_deref() == Some(peer_id))
}

/// Index of the joined-us link with this backend identity.
pub(super) fn find_in_link(peers: &[PeerLink], identity: &[u8]) -> Option<usize> {
    peers.iter().position(|p| p.is_in(identity))
}

/// Only broker links use the envelope. Local workers use their own protocol.
pub(super) fn send_to_peer(
    backend: &Socket,
    id: &[u8],
    fields: &[&[u8]],
    flags: i32,
) -> Result<()> {
    let payload = encode(fields)?;
    backend.send_multipart([id, &payload], flags)?;
    Ok(())
}

/// V1: magic, u8 count, then a big-endian u32 byte length and opaque bytes per field.
/// Empty delimiters and binary request/goal ids must round-trip unchanged.
fn encode(fields: &[&[u8]]) -> Result<Vec<u8>> {
    ensure!(
        (2..=MAX_FIELDS).contains(&fields.len()),
        "invalid RPC field count"
    );
    let size = fields
        .iter()
        .try_fold(MAGIC.len() + 1, |n, field| {
            n.checked_add(4)?.checked_add(field.len())
        })
        .context("RPC frame too large")?;
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(MAGIC);
    out.push(fields.len() as u8);
    for field in fields {
        let len = u32::try_from(field.len()).context("RPC field too large")?;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(field);
    }
    Ok(out)
}

fn decode(payload: &[u8]) -> Option<Vec<Vec<u8>>> {
    let (&count, mut rest) = payload.strip_prefix(MAGIC)?.split_first()?;
    let count = count as usize;
    if !(2..=MAX_FIELDS).contains(&count) {
        return None;
    }
    let mut fields = Vec::with_capacity(count);
    for _ in 0..count {
        let (len, data) = rest.split_at_checked(4)?;
        let (field, tail) =
            data.split_at_checked(u32::from_be_bytes(len.try_into().ok()?) as usize)?;
        fields.push(field.to_vec());
        rest = tail;
    }
    rest.is_empty().then_some(fields)
}

/// Drain the entire message, ignoring malformed envelopes and multipart replies.
pub(super) fn recv(dealer: &Socket) -> Result<Option<Vec<Vec<u8>>>> {
    match dealer.recv_multipart(zmq::DONTWAIT) {
        Ok(frames) => match frames.as_slice() {
            [payload] => Ok(decode(payload)),
            _ => Ok(None),
        },
        Err(zmq::Error::EAGAIN) => Ok(None),
        Err(e) => Err(e).context("peer dealer receive"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zmq::SocketType;

    #[test]
    fn binary_fields_round_trip_only_as_a_complete_message() {
        let fields: &[&[u8]] = &[b"act", b"\x00\xff", b"RESULT", b"", b"\xffpayload"];
        let mut payload = encode(fields).unwrap();
        assert_eq!(decode(&payload).unwrap(), fields);
        for end in 0..payload.len() {
            assert!(decode(&payload[..end]).is_none());
        }
        payload.push(0);
        assert!(decode(&payload).is_none());
        assert!(decode(b"RBF\x02\x02").is_none());
        assert!(decode(b"RBF\x01\xff").is_none());
        assert!(decode(b"RBF\x01\x02\xff\xff\xff\xff").is_none());
    }

    fn sockets() -> (Socket, Socket) {
        let ctx = zmq::Context::new();
        let router = ctx.socket(SocketType::ROUTER).unwrap();
        let dealer = ctx.socket(SocketType::DEALER).unwrap();
        for socket in [&router, &dealer] {
            socket.set_linger(0).unwrap();
            socket.set_rcvtimeo(2000).unwrap();
            socket.set_sndtimeo(2000).unwrap();
        }
        router.bind("inproc://rpc-test").unwrap();
        dealer.set_identity(b"fed/a").unwrap();
        dealer.connect("inproc://rpc-test").unwrap();
        (router, dealer)
    }

    #[test]
    fn join_requires_current_framing() {
        let epoch = epoch();
        assert_eq!(join_epoch(epoch.as_bytes()), Some(epoch.as_str()));
        for invalid in ["old-epoch", "rbf1:", "rbf2:epoch"] {
            assert_eq!(join_epoch(invalid.as_bytes()), None);
        }
    }

    #[test]
    fn dealer_ignores_multipart_and_damaged_replies_then_accepts_one_frame() {
        let (backend, dealer) = sockets();
        dealer
            .send_multipart([CMD_JOIN, epoch().as_bytes()], 0)
            .unwrap();
        let join = backend.recv_multipart(0).unwrap();
        let id = join[0].as_slice();
        let ack: &[&[u8]] = &[CMD_JOIN_ACK, b"b", b"rbf1:epoch", DEFER];
        backend
            .send_multipart(std::iter::once(id).chain(ack.iter().copied()), 0)
            .unwrap();
        backend.send_multipart([id, b"RBF\x01\x05"], 0).unwrap();
        send_to_peer(&backend, id, ack, 0).unwrap();
        for _ in 0..2 {
            assert!(dealer.poll(zmq::POLLIN, 2000).unwrap() > 0);
            assert!(recv(&dealer).unwrap().is_none());
        }
        assert!(dealer.poll(zmq::POLLIN, 2000).unwrap() > 0);
        assert_eq!(recv(&dealer).unwrap().unwrap(), ack);
    }
}
