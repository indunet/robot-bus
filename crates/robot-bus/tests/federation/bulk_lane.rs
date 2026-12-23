//! TCP federation links carry topics with large payloads on a second connection.

use robot_bus::zmq_helpers as zmq;
use std::time::{Duration, Instant};

use crate::common::{ephemeral_robot_bus_config, lock_brokers};
use crate::join_topics::{publish_until_received, publisher, subscriber};
use robot_bus::{MessagePeer, Publisher, RobotBusBroker};

const LARGE: usize = 20_000;
const SMALL: usize = 100;

const EPOCH: &[u8] = b"rbf2:epoch";

/// A hand-driven joined broker: the ROUTER side of one link.
struct Peer {
    router: zmq::Socket,
    epoch: &'static [u8],
    answer_lane: bool,
    /// Whether `HELLO` announced a second connection.
    announced: bool,
    /// Identity of the connection that sent `LANE`.
    lane: Option<Vec<u8>>,
}

impl Peer {
    fn bind(endpoint: &str) -> (Self, String) {
        let router = zmq::Context::new().socket(zmq::SocketType::ROUTER).unwrap();
        router.set_linger(0).unwrap();
        router.bind(endpoint).unwrap();
        let endpoint = router.get_last_endpoint().unwrap().unwrap();
        let peer = Self {
            router,
            epoch: EPOCH,
            answer_lane: true,
            announced: false,
            lane: None,
        };
        (peer, endpoint)
    }

    /// Answer control frames for up to `timeout`. Returns the next DATA as
    /// `(arrived on the bulk connection, payload length)`.
    fn next_data(&mut self, timeout: Duration) -> Option<(bool, usize)> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.router.poll(zmq::POLLIN, 20).unwrap() == 0 {
                continue;
            }
            let frames = self.router.recv_multipart(0).unwrap();
            let id = frames[0].as_slice();
            match frames[1].as_slice() {
                b"HELLO" => {
                    self.announced = frames.get(4).is_some_and(|flag| flag == b"LANE");
                    self.send(&[id, b"WELCOME", b"peer", self.epoch]);
                    self.send(&[id, b"SET", b"large", b"small"]);
                }
                b"RESYNC" => self.send(&[id, b"SET", b"large", b"small"]),
                b"LANE" => {
                    assert_eq!(frames.len(), 4);
                    if self.answer_lane {
                        self.send(&[id, b"LANE"]);
                    }
                    self.lane = Some(id.to_vec());
                }
                b"DATA" => return Some((self.lane.as_deref() == Some(id), frames[4].len())),
                _ => {}
            }
        }
        None
    }

    /// Publish for a while without anything arriving.
    fn expect_no_data(&mut self, publ: &Publisher) {
        for _ in 0..15 {
            publ.publish("large", &[0; LARGE]).unwrap();
            publ.publish("small", &[0; SMALL]).unwrap();
            assert_eq!(self.next_data(Duration::from_millis(100)), None);
        }
    }

    fn send(&self, frames: &[&[u8]]) {
        self.router
            .send_multipart(frames.iter().copied(), 0)
            .unwrap();
    }

    /// Publish until a message of this size arrives; whether it used the bulk connection.
    fn lane_of(&mut self, publ: &Publisher, topic: &str, len: usize) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            publ.publish(topic, &vec![0; len]).unwrap();
            while let Some((bulk, got)) = self.next_data(Duration::from_millis(100)) {
                if got == len {
                    return bulk;
                }
            }
        }
        panic!("{topic} never arrived");
    }
}

fn joining_broker(endpoint: String) -> RobotBusBroker {
    let mut cfg = ephemeral_robot_bus_config();
    cfg.message.peers.push(MessagePeer {
        broker_id: "peer".into(),
        fed: endpoint,
    });
    RobotBusBroker::start(cfg).unwrap()
}

#[test]
fn tcp_link_needs_both_connections_and_keeps_large_topics_off_the_first() {
    let _guard = lock_brokers();
    let (mut peer, endpoint) = Peer::bind("tcp://127.0.0.1:*");
    let broker = joining_broker(endpoint);
    let publ = publisher(&broker);

    // A peer with another protocol version is ignored.
    peer.epoch = b"rbf1:epoch";
    peer.expect_no_data(&publ);
    assert!(peer.announced && peer.lane.is_none());

    // Nothing flows until the second connection is attached.
    peer.epoch = EPOCH;
    peer.answer_lane = false;
    peer.expect_no_data(&publ);
    assert!(peer.lane.is_some());

    peer.answer_lane = true;
    assert!(peer.lane_of(&publ, "large", LARGE));
    assert!(!peer.lane_of(&publ, "small", SMALL));
    // A topic keeps its lane, so its small samples cannot overtake its large ones.
    assert!(peer.lane_of(&publ, "large", SMALL));

    // A backlog can delay LANE for long. Large topics must not fall back to the first
    // connection, where they would delay small ones.
    peer.answer_lane = false;
    let quiet = Instant::now() + Duration::from_millis(6500);
    while Instant::now() < quiet {
        peer.next_data(Duration::from_millis(100));
    }
    assert!(peer.lane_of(&publ, "large", LARGE));
    assert!(!peer.lane_of(&publ, "small", SMALL));
    broker.stop().unwrap();
}

#[test]
fn joined_broker_sends_large_topics_back_over_the_bulk_lane() {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(ephemeral_robot_bus_config()).unwrap();
    let ctx = zmq::Context::new();
    let dealer = || {
        let socket = ctx.socket(zmq::SocketType::DEALER).unwrap();
        socket.set_linger(0).unwrap();
        socket.set_rcvtimeo(3000).unwrap();
        socket.connect(&broker.message.fed_bind).unwrap();
        socket
    };
    let recv = |socket: &zmq::Socket, want: &[u8]| loop {
        let frames = socket.recv_multipart(0).expect("frame before timeout");
        if frames[0] == want {
            return frames;
        }
    };
    let (first, bulk) = (dealer(), dealer());
    let hello = |epoch: &[u8]| {
        first
            .send_multipart([b"HELLO".as_slice(), b"joiner", epoch, b"LANE"], 0)
            .unwrap();
    };
    // Another protocol version gets no answer.
    hello(b"rbf1:epoch");
    assert_eq!(first.poll(zmq::POLLIN, 300).unwrap(), 0);
    hello(EPOCH);
    recv(&first, b"WELCOME");
    // A stale process must not attach to the current link.
    bulk.send_multipart([b"LANE".as_slice(), b"joiner", b"rbf2:old"], 0)
        .unwrap();
    assert_eq!(bulk.poll(zmq::POLLIN, 300).unwrap(), 0);
    let attach = |socket: &zmq::Socket| {
        socket
            .send_multipart([b"LANE".as_slice(), b"joiner", EPOCH], 0)
            .unwrap();
        recv(socket, b"LANE");
    };
    attach(&bulk);
    recv(&first, b"RESYNC");
    first
        .send_multipart([b"SET".as_slice(), b"large", b"small"], 0)
        .unwrap();

    let publ = publisher(&broker);
    std::thread::sleep(Duration::from_millis(300));
    publ.publish("large", &[1; LARGE]).unwrap();
    publ.publish("small", &[2; SMALL]).unwrap();
    assert_eq!(recv(&bulk, b"DATA")[3].len(), LARGE);
    assert_eq!(recv(&first, b"DATA")[3].len(), SMALL);

    // Data from the joiner is accepted on the bulk connection as well.
    let sub = subscriber(&broker, "up");
    std::thread::sleep(Duration::from_millis(200));
    bulk.send_multipart(
        [b"DATA".as_slice(), b"up", b"joiner#01234567#1", b"image"],
        0,
    )
    .unwrap();
    assert_eq!(
        sub.receive(Some(Duration::from_secs(2))).unwrap().1,
        b"image"
    );

    // A reconnected bulk connection has a new identity and takes over.
    let again = dealer();
    attach(&again);
    publ.publish("large", &[3; LARGE]).unwrap();
    assert_eq!(recv(&again, b"DATA")[3][0], 3);
    broker.stop().unwrap();
}

#[test]
fn both_directions_deliver_each_message_once_and_in_topic_order() {
    let _guard = lock_brokers();
    let b = RobotBusBroker::start(ephemeral_robot_bus_config()).unwrap();
    let a = joining_broker(b.message.fed_bind.clone());
    for (from, to) in [(&a, &b), (&b, &a)] {
        let publ = publisher(from);
        let subs = ["large", "small"].map(|topic| subscriber(to, topic));
        for (topic, sub) in ["large", "small"].iter().zip(&subs) {
            publish_until_received(&publ, topic, sub, b"ready");
        }
        std::thread::sleep(Duration::from_millis(500));
        for sub in &subs {
            while sub.receive(Some(Duration::from_millis(50))).is_ok() {}
        }
        for n in 0..100u8 {
            publ.publish("large", &vec![n; LARGE]).unwrap();
            publ.publish("small", &[n; SMALL]).unwrap();
        }
        for (sub, len) in subs.iter().zip([LARGE, SMALL]) {
            for n in 0..100u8 {
                let (_, payload) = sub.receive(Some(Duration::from_secs(3))).unwrap();
                assert_eq!((payload[0], payload.len()), (n, len));
            }
            assert!(sub.receive(Some(Duration::from_millis(100))).is_err());
        }
    }
    a.stop().unwrap();
    b.stop().unwrap();
}

#[cfg(unix)]
#[test]
fn ipc_links_keep_a_single_connection() {
    let _guard = lock_brokers();
    let path = format!("/tmp/rbus-lane-{}.ipc", std::process::id());
    let (mut peer, endpoint) = Peer::bind(&format!("ipc://{path}"));
    let broker = joining_broker(endpoint);
    let publ = publisher(&broker);
    assert!(!peer.lane_of(&publ, "large", LARGE));
    peer.next_data(Duration::from_millis(1500));
    assert!(!peer.announced && peer.lane.is_none());
    broker.stop().unwrap();
    let _ = std::fs::remove_file(path);
}
