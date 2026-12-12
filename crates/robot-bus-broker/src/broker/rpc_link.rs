//! Service/action federation, ROUTER → DEALER only. The ROUTER consumes the
//! routing id, so the receiving DEALER sees one frame even on a disconnect.
//! Keep IMMEDIATE on: queuing calls offline can execute them after a timeout.

use crate::zmq::{self, Socket};
use anyhow::{Context, Result, ensure};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

const MAGIC: &[u8] = b"RBF\x01";
const EPOCH_PREFIX: &str = "rbf1:";
const CAPABILITY: &[u8] = b"RBUS_RPC_FRAME_1";
const MAX_FIELDS: usize = 5;

/// JOIN epochs are opaque to older brokers. Include the capability in the
/// very first JOIN so even the first JOIN_ACK (including DEFER) is packed.
pub(super) fn epoch() -> String {
    format!("{EPOCH_PREFIX}{}", Uuid::new_v4().simple())
}

/// Static links have no JOIN epoch. Old backends ignore this one-frame
/// message. Repeat on the heartbeat schedule to survive restarts.
pub(super) fn announce(dealer: &Socket) -> bool {
    dealer.send(CAPABILITY, zmq::DONTWAIT).is_ok()
}

pub(super) fn send_from_dealer(dealer: &Socket, join: bool, fields: &[&[u8]]) -> bool {
    // On a static link the first periodic announcement can precede the
    // connection. Advertisements and goals can immediately elicit a reply.
    if !join
        && matches!(
            fields,
            [b"READY_FED", ..] | [_, _, b"GOAL" | b"CANCEL", _, _]
        )
        && !announce(dealer)
    {
        return false;
    }
    dealer
        .send_multipart(fields.iter().copied(), zmq::DONTWAIT)
        .is_ok()
}

pub(super) struct RpcBackend {
    pub(super) socket: Socket,
    packed: HashMap<Vec<u8>, Instant>,
}

impl RpcBackend {
    pub(super) fn new(socket: Socket) -> Self {
        Self {
            socket,
            packed: HashMap::new(),
        }
    }

    /// Learn support per ROUTER identity, never from the payload of a worker.
    pub(super) fn observe(&mut self, frames: &[Vec<u8>], now: Instant) {
        let Some(id) = frames.first().filter(|id| id.starts_with(b"fed/")) else {
            return;
        };
        match frames {
            [_, cap] if cap == CAPABILITY => {}
            [_, command, epoch] if command == b"JOIN" => {
                if !epoch.starts_with(EPOCH_PREFIX.as_bytes()) {
                    // The broker may have rolled back while retaining its id.
                    self.packed.remove(id);
                    return;
                }
            }
            _ => return,
        }
        self.packed.insert(id.clone(), now);
    }

    pub(super) fn expire(&mut self, now: Instant, timeout: Duration) {
        self.packed
            .retain(|_, seen| now.duration_since(*seen) <= timeout);
    }

    pub(super) fn send_to(&self, id: &[u8], fields: &[&[u8]], flags: i32) -> Result<()> {
        if self.packed.contains_key(id) {
            let payload = encode(fields)?;
            self.socket.send_multipart([id, &payload], flags)?;
        } else {
            // Ordinary workers and older brokers keep their original wire format.
            self.socket
                .send_multipart(std::iter::once(id).chain(fields.iter().copied()), flags)?;
        }
        Ok(())
    }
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

/// All legacy RPC messages contain at least two frames. Ignore malformed
/// single frames without passing them to dispatch or stopping the broker.
pub(super) fn recv(dealer: &Socket) -> Result<Option<Vec<Vec<u8>>>> {
    match dealer.recv_multipart(zmq::DONTWAIT) {
        Ok(frames) => match frames.as_slice() {
            [payload] => Ok(decode(payload)),
            _ => Ok(Some(frames)),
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

    fn sockets() -> (RpcBackend, Socket) {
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
        (RpcBackend::new(router), dealer)
    }

    #[test]
    fn join_ack_is_one_frame_only_for_an_opted_in_dealer() {
        let (mut backend, dealer) = sockets();
        let ack: &[&[u8]] = &[b"JOIN_ACK", b"b", b"epoch", b"DEFER"];
        for (epoch, packed) in [(epoch(), true), ("legacy".to_owned(), false)] {
            dealer
                .send_multipart([b"JOIN".as_slice(), epoch.as_bytes()], 0)
                .unwrap();
            let join = backend.socket.recv_multipart(0).unwrap();
            backend.observe(&join, Instant::now());
            backend.send_to(&join[0], ack, 0).unwrap();
            let wire = dealer.recv_multipart(0).unwrap();
            if packed {
                assert_eq!(wire.len(), 1);
                assert_eq!(decode(&wire[0]).unwrap(), ack);
            } else {
                assert_eq!(wire, ack);
            }
        }
    }

    #[test]
    fn static_capability_precedes_advertisement_and_expires() {
        let (mut backend, dealer) = sockets();
        let now = Instant::now();
        let ready: &[&[u8]] = &[b"READY_FED", b"svc", b"a", b"a"];
        assert!(send_from_dealer(&dealer, false, ready));
        let cap = backend.socket.recv_multipart(0).unwrap();
        backend.observe(&cap, now);
        let advert = backend.socket.recv_multipart(0).unwrap();
        assert_eq!(&advert[1..], ready);
        let call: &[&[u8]] = &[b"cid", b"svc", b"id", b"payload"];
        backend.send_to(b"fed/a", call, 0).unwrap();
        let wire = dealer.recv_multipart(0).unwrap();
        assert_eq!(wire.len(), 1);
        assert_eq!(decode(&wire[0]).unwrap(), call);
        backend.expire(now + Duration::from_secs(2), Duration::from_secs(1));
        backend.send_to(b"fed/a", call, 0).unwrap();
        assert_eq!(dealer.recv_multipart(0).unwrap(), call);
    }

    #[test]
    fn dealer_ignores_bad_envelopes_then_accepts_both_wire_formats() {
        let (backend, dealer) = sockets();
        dealer.send(b"hello", 0).unwrap();
        backend.socket.recv_multipart(0).unwrap();
        let reply: &[&[u8]] = &[b"FED_REPLY", b"id", b"svc", b"req", b""];
        backend
            .socket
            .send_multipart([b"fed/a".as_slice(), b"RBF\x01\x05"], 0)
            .unwrap();
        backend.send_to(b"fed/a", reply, 0).unwrap();
        backend
            .socket
            .send_multipart([b"fed/a".as_slice(), &encode(reply).unwrap()], 0)
            .unwrap();
        assert!(dealer.poll(zmq::POLLIN, 2000).unwrap() > 0);
        assert!(recv(&dealer).unwrap().is_none());
        for _ in 0..2 {
            assert!(dealer.poll(zmq::POLLIN, 2000).unwrap() > 0);
            assert_eq!(recv(&dealer).unwrap().unwrap(), reply);
        }
    }
}
