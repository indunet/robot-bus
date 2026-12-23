//! Federation links over the dedicated federation channel.
//!
//! The joining broker (A) connects a DEALER to the joined broker's (B) federation
//! ROUTER, and over TCP a second one, the bulk lane (below):
//!
//! | frames (DEALER view)                  | meaning                                      |
//! |---------------------------------------|----------------------------------------------|
//! | `HELLO  id epoch [LANE]`     A → B    | keep-alive / join request (every second);    |
//! |                                       | `LANE`: A also opens a bulk connection       |
//! | `WELCOME id epoch [DEFER]`   B → A    | answer to HELLO; `DEFER`: B owns the link    |
//! | `SUB topic` / `UNSUB topic`  both     | incremental change of the sender's demand    |
//! | `SET topic…`                 both     | the sender's whole demand (periodic sync)    |
//! | `RESYNC`                     both     | "I lost your demand: send `SET` again"       |
//! | `TYPES [topic type hops]…` both | replace the type hints for requested topics  |
//! | `DATA topic hops payload`    both     | a message the receiver's side wants          |
//! | `LANE id epoch`              A → B    | bulk connection: belongs to A's link (every  |
//! |                                       | second, so a reconnect is noticed)           |
//! | `LANE`                       B → A    | bulk connection: attached                    |
//!
//! Epochs start with the protocol version; a broker ignores handshakes of any other.
//!
//! Large messages delay everything queued behind them on one TCP connection. The sender
//! therefore moves topics that carry large payloads to the bulk lane, and the first
//! connection keeps control frames and small topics. The lane carries only `LANE` and
//! `DATA`. A TCP link is up once both connections are attached.
//!
//! "Demand" is the set of topic prefixes the sender's side has subscribers for. A
//! broker only sends a topic over a link when the other side asked for it.

use crate::zmq::{self, Socket};
use std::collections::HashSet;
use std::time::{Duration, Instant};

pub(super) const CMD_HELLO: &[u8] = b"HELLO";
pub(super) const CMD_WELCOME: &[u8] = b"WELCOME";
pub(super) const CMD_SUB: &[u8] = b"SUB";
pub(super) const CMD_UNSUB: &[u8] = b"UNSUB";
pub(super) const CMD_SET: &[u8] = b"SET";
pub(super) const CMD_RESYNC: &[u8] = b"RESYNC";
pub(super) const CMD_TYPES: &[u8] = b"TYPES";
pub(super) const CMD_DATA: &[u8] = b"DATA";
pub(super) const CMD_LANE: &[u8] = b"LANE";
/// Fourth `WELCOME` frame: both brokers configured each other and the answering broker
/// owns the link (its id sorts first); the joining side keeps the connection only.
pub(super) const DEFER: &[u8] = b"DEFER";

pub(super) const HELLO_INTERVAL: Duration = Duration::from_secs(1);
/// A link without any frame from the peer for this long is considered gone.
pub(super) const LINK_TIMEOUT: Duration = Duration::from_secs(5);
/// Re-send the whole demand this often (heals lost `SUB` / `UNSUB` frames).
pub(super) const FULL_SYNC_INTERVAL: Duration = Duration::from_secs(10);

/// A topic moves to the bulk lane once it carries a payload of at least this size.
pub(super) const BULK_BYTES: usize = 16 * 1024;

pub(super) enum Side {
    /// We connected (a configured `--peer`).
    Out(Socket),
    /// The peer joined us; its ROUTER identity.
    In(Vec<u8>),
}

pub(super) struct Link {
    pub(super) side: Side,
    pub(super) peer_id: String,
    /// Topic prefixes the peer wants from us.
    pub(super) peer_demand: HashSet<String>,
    /// What we last told the peer we want from it.
    pub(super) sent_demand: HashSet<String>,
    /// Full snapshots, scoped to this connection and the corresponding demand.
    pub(super) received_types: super::types::Routes,
    pub(super) sent_types: Option<super::types::Routes>,
    /// The peer answered recently.
    pub(super) alive: bool,
    /// Out links only: the peer owns this pair's link; we keep the connection but
    /// exchange no demand or data.
    pub(super) passive: bool,
    pub(super) last_seen: Instant,
    pub(super) next_hello: Instant,
    pub(super) transport: Option<String>,
    pub(super) hello_sent: Option<Instant>,
    pub(super) rtt: Option<Duration>,
    /// Out: epoch from the peer's last `WELCOME`; In: epoch from its `HELLO`.
    pub(super) peer_epoch: Option<String>,
    /// Send a full `SET` once this time has passed.
    pub(super) full_due: Instant,
    /// The second connection of a TCP link. In links learn it from `LANE`.
    pub(super) bulk: Option<Side>,
    /// Every connection of this link is attached. Always true with a single connection.
    pub(super) attached: bool,
    /// Out links only: when to send the next `LANE`.
    pub(super) next_lane: Instant,
}

impl Link {
    pub(super) fn new_out(
        socket: Socket,
        bulk: Option<Socket>,
        peer_id: String,
        now: Instant,
    ) -> Self {
        Self {
            side: Side::Out(socket),
            peer_id,
            peer_demand: HashSet::new(),
            sent_demand: HashSet::new(),
            received_types: Default::default(),
            sent_types: Default::default(),
            alive: false,
            passive: false,
            last_seen: now,
            next_hello: now,
            transport: None,
            hello_sent: None,
            rtt: None,
            peer_epoch: None,
            full_due: now,
            attached: bulk.is_none(),
            bulk: bulk.map(Side::Out),
            next_lane: now,
        }
    }

    pub(super) fn new_in(
        identity: Vec<u8>,
        peer_id: String,
        epoch: String,
        has_lane: bool,
        now: Instant,
    ) -> Self {
        Self {
            side: Side::In(identity),
            peer_id,
            peer_demand: HashSet::new(),
            sent_demand: HashSet::new(),
            received_types: Default::default(),
            sent_types: Default::default(),
            alive: true,
            passive: false,
            last_seen: now,
            next_hello: now,
            transport: None,
            hello_sent: None,
            rtt: None,
            peer_epoch: Some(epoch),
            full_due: now,
            bulk: None,
            attached: !has_lane,
            next_lane: now,
        }
    }

    /// Demand and data may flow.
    pub(super) fn active(&self) -> bool {
        self.alive && self.attached && !self.passive
    }

    pub(super) fn wants(&self, topic: &str) -> bool {
        topic_wanted(&self.peer_demand, topic)
    }

    pub(super) fn is_in(&self, identity: &[u8]) -> bool {
        self.side.is_in(identity)
    }

    pub(super) fn is_bulk_in(&self, identity: &[u8]) -> bool {
        self.bulk.as_ref().is_some_and(|side| side.is_in(identity))
    }

    /// Send without blocking. Returns whether the frames were accepted.
    pub(super) fn send(&self, router: Option<&Socket>, frames: &[&[u8]]) -> bool {
        self.side.send(router, frames)
    }

    /// Send `DATA`, over the bulk lane when `bulk` is set and the link has one.
    pub(super) fn send_data(&self, router: Option<&Socket>, frames: &[&[u8]], bulk: bool) -> bool {
        match &self.bulk {
            Some(lane) if bulk => lane.send(router, frames),
            _ => self.send(router, frames),
        }
    }
}

impl Side {
    fn is_in(&self, identity: &[u8]) -> bool {
        matches!(self, Side::In(id) if id == identity)
    }

    pub(super) fn send(&self, router: Option<&Socket>, frames: &[&[u8]]) -> bool {
        match self {
            Side::Out(dealer) => dealer
                .send_multipart(frames.iter().copied(), zmq::DONTWAIT)
                .is_ok(),
            Side::In(identity) => match router {
                Some(router) => router
                    .send_multipart(
                        std::iter::once(identity.as_slice()).chain(frames.iter().copied()),
                        zmq::DONTWAIT,
                    )
                    .is_ok(),
                None => false,
            },
        }
    }
}

/// Whether any subscription filter in `demand` selects `topic`.
///
/// Uses the same rule as native nodes and the WebSocket fan-out
/// ([`robot_bus_core::message_bus::topic_filter_matches`]): a filter is an exact topic
/// name, or a namespace when it ends in `/`. It is not a raw prefix, so a peer that
/// subscribes to `/imu` does not receive `/imu_raw`. ZeroMQ SUB sockets do match raw
/// prefixes, so brokers keep subscribing upstream by prefix, but nothing crosses a
/// federation link unless the filter really selects it.
pub(super) fn topic_wanted(demand: &HashSet<String>, topic: &str) -> bool {
    if demand.is_empty() {
        return false;
    }
    demand.contains(topic)
        || demand
            .iter()
            .any(|filter| robot_bus_core::message_bus::topic_filter_matches(filter, topic))
}

#[cfg(test)]
mod tests {
    use super::topic_wanted;
    use std::collections::HashSet;

    fn demand(filters: &[&str]) -> HashSet<String> {
        filters.iter().map(|f| f.to_string()).collect()
    }

    #[test]
    fn exact_filter_does_not_match_longer_names() {
        let d = demand(&["/imu"]);
        assert!(topic_wanted(&d, "/imu"));
        assert!(!topic_wanted(&d, "/imu_raw"));
        assert!(!topic_wanted(&d, "/imu/data"));
    }

    #[test]
    fn trailing_slash_filter_is_a_namespace() {
        let d = demand(&["/robot/"]);
        assert!(topic_wanted(&d, "/robot/pose"));
        assert!(!topic_wanted(&d, "/robot"));
        assert!(!topic_wanted(&d, "/robot_2/pose"));
        assert!(topic_wanted(&demand(&["/"]), "/anything"));
    }

    #[test]
    fn empty_demand_and_empty_filter_select_nothing() {
        assert!(!topic_wanted(&demand(&[]), "/imu"));
        assert!(!topic_wanted(&demand(&[""]), "/imu"));
    }

    #[test]
    fn any_filter_may_select() {
        let d = demand(&["/a", "/b/"]);
        assert!(topic_wanted(&d, "/a"));
        assert!(topic_wanted(&d, "/b/c"));
        assert!(!topic_wanted(&d, "/c"));
    }

    #[test]
    fn transient_local_private_topics_match_their_own_filters() {
        // Retained-state filters are full topic names, so they match exactly.
        let live = "\0rbus-state-v1/live//imu\0";
        let replay = "\0rbus-state-v1/replay//imu\0abcd";
        let d = demand(&[live, replay]);
        assert!(topic_wanted(&d, live));
        assert!(topic_wanted(&d, replay));
        assert!(!topic_wanted(&d, "\0rbus-state-v1/replay//imu\0other"));
    }
}
