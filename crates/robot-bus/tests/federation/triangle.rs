//! Three brokers that all reach each other (a cycle), for topics, services and actions.
//!
//! In a line `A — B — C` there is one path between any two brokers. Once the links form a
//! triangle, a message from A reaches C directly and again through B. These tests pin what
//! must hold anyway: a subscriber sees one copy, a service worker runs a call once, and an
//! action worker runs a goal once.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::common::lock_brokers;
use crate::message_bus_federation::{
    MessageBrokerPorts, alloc_message_broker_ports, connect_addr, federated_bus_config, join_peer,
    msg_peer,
};
use robot_bus::action_bus::{ActionClient, ActionKind};
use robot_bus::broker::action_bus::ActionPeer;
use robot_bus::broker::message_bus::MessagePeer;
use robot_bus::broker::service_bus::ServicePeer;
use robot_bus::service_bus::ServiceClient;
use robot_bus::worker_thread::WorkerThread;
use robot_bus::{Publisher, RobotBusBroker, RobotBusConfig, Subscriber};

const IDS: [&str; 3] = ["broker-a", "broker-b", "broker-c"];

/// A ring of one-sided joins: A→B, B→C, C→A. Every pair of brokers ends up linked.
#[derive(Clone, Copy)]
enum Wiring {
    /// Each broker lists only the next one (the production, one-sided path).
    JoinRing,
    /// Each broker lists both others (legacy, two-sided configuration).
    FullMesh,
}

fn config(index: usize, ports: &[MessageBrokerPorts], wiring: Wiring) -> RobotBusConfig {
    let others: Vec<usize> = match wiring {
        Wiring::JoinRing => vec![(index + 1) % 3],
        Wiring::FullMesh => (0..3).filter(|i| *i != index).collect(),
    };
    let join = matches!(wiring, Wiring::JoinRing);
    let msg_peers: Vec<MessagePeer> = others
        .iter()
        .map(|&i| {
            if join {
                join_peer(IDS[i], &ports[i])
            } else {
                MessagePeer {
                    broker_id: IDS[i].to_string(),
                    ..msg_peer(&ports[i])
                }
            }
        })
        .collect();

    let mut cfg = federated_bus_config(IDS[index], msg_peers, &ports[index]);
    // `federated_bus_config` lays the other binds out as
    // [svc frontend, svc backend, act frontend, act backend, ws, console].
    let backend = |i: usize, slot: usize| format!("tcp://127.0.0.1:{}", ports[i].other[slot]);
    cfg.service.broker_id = IDS[index].to_string();
    cfg.service.heartbeat_interval_ms = 100;
    cfg.service.heartbeat_timeout_ms = 5000;
    cfg.service.peers = others
        .iter()
        .map(|&i| ServicePeer {
            backend: backend(i, 1),
            broker_id: IDS[i].to_string(),
            join,
        })
        .collect();
    cfg.action.broker_id = IDS[index].to_string();
    cfg.action.heartbeat_interval_ms = 100;
    cfg.action.heartbeat_timeout_ms = 5000;
    cfg.action.peers = others
        .iter()
        .map(|&i| ActionPeer {
            backend: backend(i, 3),
            broker_id: IDS[i].to_string(),
            join,
        })
        .collect();
    cfg
}

fn start_all(ports: &[MessageBrokerPorts], wiring: Wiring) -> Vec<RobotBusBroker> {
    (0..3)
        .map(|i| RobotBusBroker::start(config(i, ports, wiring)).expect("start broker"))
        .collect()
}

fn stop_all(brokers: Vec<RobotBusBroker>) {
    for broker in brokers {
        broker.stop().expect("stop broker");
    }
}

fn subscriber(broker: &RobotBusBroker, topic: &str) -> Subscriber {
    let sub = Subscriber::new(Some(&connect_addr(&broker.message.xpub_bind))).expect("subscriber");
    sub.subscribe(topic).expect("subscribe");
    sub
}

fn publisher(broker: &RobotBusBroker) -> Publisher {
    let publ = Publisher::new(Some(&connect_addr(&broker.message.xsub_bind))).expect("publisher");
    thread::sleep(Duration::from_millis(100));
    publ
}

/// Everything `sub` receives for `window`, as payload → count.
fn drain(sub: &Subscriber, window: Duration) -> HashMap<Vec<u8>, usize> {
    let deadline = Instant::now() + window;
    let mut seen = HashMap::new();
    while Instant::now() < deadline {
        if let Ok((_, payload)) = sub.receive(Some(Duration::from_millis(20))) {
            *seen.entry(payload).or_insert(0) += 1;
        }
    }
    seen
}

/// Publish until `sub` sees `payload`: demand needs a moment to travel between brokers.
fn publish_until_received(publ: &Publisher, topic: &str, sub: &Subscriber, payload: &[u8]) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        publ.publish(topic, payload).expect("publish");
        if let Ok((_, p)) = sub.receive(Some(Duration::from_millis(200)))
            && p == payload
        {
            return;
        }
    }
    panic!("{topic}: {payload:?} never arrived");
}

/// A subscriber on every broker, a publisher on every broker; each message must reach
/// every subscriber (its own broker's included) exactly once.
fn topics_arrive_once(wiring: Wiring) {
    let _guard = lock_brokers();
    let ports = alloc_message_broker_ports(3);
    let brokers = start_all(&ports, wiring);

    let subs: Vec<Subscriber> = brokers.iter().map(|b| subscriber(b, "tri/data")).collect();
    let warm: Vec<Subscriber> = brokers.iter().map(|b| subscriber(b, "tri/warm")).collect();
    let pubs: Vec<Publisher> = brokers.iter().map(publisher).collect();

    // Wait until demand has crossed every link: each broker can reach each other one.
    for (from, publ) in pubs.iter().enumerate() {
        for (to, sub) in warm.iter().enumerate() {
            if from != to {
                publish_until_received(
                    publ,
                    "tri/warm",
                    sub,
                    format!("warm-{from}-{to}").as_bytes(),
                );
            }
        }
    }
    for sub in subs.iter().chain(&warm) {
        drain(sub, Duration::from_millis(500));
    }

    const PER_BROKER: usize = 20;
    for i in 0..PER_BROKER {
        for (from, publ) in pubs.iter().enumerate() {
            publ.publish("tri/data", format!("{from}-{i}").as_bytes())
                .expect("publish");
        }
        thread::sleep(Duration::from_millis(5));
    }

    for (to, sub) in subs.iter().enumerate() {
        let seen = drain(sub, Duration::from_millis(1500));
        let mut problems = Vec::new();
        for from in 0..3 {
            for i in 0..PER_BROKER {
                let key = format!("{from}-{i}").into_bytes();
                match seen.get(&key).copied().unwrap_or(0) {
                    1 => {}
                    n => problems.push(format!("{from}-{i} x{n}")),
                }
            }
        }
        assert!(
            problems.is_empty(),
            "subscriber on {} got the wrong number of copies: {problems:?}",
            IDS[to]
        );
    }
    stop_all(brokers);
}

#[test]
fn topic_in_a_ring_of_joins_arrives_once() {
    topics_arrive_once(Wiring::JoinRing);
}

#[test]
fn topic_in_a_full_mesh_arrives_once() {
    topics_arrive_once(Wiring::FullMesh);
}

/// The origin keeps counting from 1 after a restart. Receivers must not take its new
/// messages for copies of the old ones.
#[test]
fn topic_from_a_restarted_origin_is_not_taken_for_a_duplicate() {
    let _guard = lock_brokers();
    let ports = alloc_message_broker_ports(3);
    let mut brokers = start_all(&ports, Wiring::JoinRing);

    let sub_c = subscriber(&brokers[2], "tri/restart");
    {
        let pub_a = publisher(&brokers[0]);
        publish_until_received(&pub_a, "tri/restart", &sub_c, b"warm");
        // Push A's sequence counter far above anything a fresh counter reaches soon.
        for i in 0..400 {
            pub_a
                .publish("tri/restart", format!("before-{i}").as_bytes())
                .expect("publish");
            thread::sleep(Duration::from_millis(1));
        }
        drain(&sub_c, Duration::from_millis(500));
    }

    let old = brokers.remove(0);
    old.stop().expect("stop a");
    thread::sleep(Duration::from_millis(300));
    brokers.insert(
        0,
        RobotBusBroker::start(config(0, &ports, Wiring::JoinRing)).expect("restart a"),
    );
    let pub_a = publisher(&brokers[0]);

    // Fewer messages than the counter reached before the restart, so a receiver that
    // still remembered the old counter would drop every one of them.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut delivered = false;
    for i in 0..80 {
        if Instant::now() >= deadline {
            break;
        }
        pub_a
            .publish("tri/restart", format!("after-{i}").as_bytes())
            .expect("publish");
        if let Ok((_, p)) = sub_c.receive(Some(Duration::from_millis(100)))
            && p.starts_with(b"after-")
        {
            delivered = true;
            break;
        }
    }
    assert!(
        delivered,
        "C never received a message from the restarted A: treated as duplicates?"
    );
    stop_all(brokers);
}

fn service_call_until(client: &ServiceClient, svc: &str, body: &[u8]) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match client.call(svc, body, None, Some(Duration::from_millis(800))) {
            Ok(reply) => return reply,
            Err(e) if Instant::now() >= deadline => panic!("{svc}: never answered: {e:?}"),
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn services_run_once(wiring: Wiring) {
    let _guard = lock_brokers();
    let ports = alloc_message_broker_ports(3);
    let brokers = start_all(&ports, wiring);

    let runs = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&runs);
    let worker = WorkerThread::spawn_service(
        "svc.tri",
        Arc::new(move |body| {
            // Warm-up probes are not counted: a probe may legitimately run more than once
            // if its client gave up first.
            if body.starts_with(b"call-") {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            [b"ok:", body].concat()
        }),
        connect_addr(&brokers[2].service.backend_bind),
    )
    .expect("worker on c");

    let clients: Vec<ServiceClient> = brokers[..2]
        .iter()
        .map(|b| ServiceClient::new(Some(&connect_addr(&b.service.frontend_bind))).expect("client"))
        .collect();
    for client in &clients {
        service_call_until(client, "svc.tri", b"warm");
    }

    const CALLS: usize = 8;
    for (n, client) in clients.iter().enumerate() {
        for i in 0..CALLS {
            let body = format!("call-{n}-{i}");
            let reply = client
                .call(
                    "svc.tri",
                    body.as_bytes(),
                    None,
                    Some(Duration::from_secs(5)),
                )
                .unwrap_or_else(|e| panic!("{body}: {e:?}"));
            assert_eq!(reply, [b"ok:", body.as_bytes()].concat());
        }
    }
    // Let any stray second copy of a request finish before counting.
    thread::sleep(Duration::from_millis(500));
    assert_eq!(
        runs.load(Ordering::SeqCst),
        CALLS * clients.len(),
        "each call must run on the worker exactly once"
    );

    worker.stop();
    stop_all(brokers);
}

#[test]
fn service_in_a_ring_of_joins_runs_once() {
    services_run_once(Wiring::JoinRing);
}

#[test]
fn service_in_a_full_mesh_runs_once() {
    services_run_once(Wiring::FullMesh);
}

fn actions_run_once(wiring: Wiring) {
    let _guard = lock_brokers();
    let ports = alloc_message_broker_ports(3);
    let brokers = start_all(&ports, wiring);

    let runs = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&runs);
    let worker = WorkerThread::spawn_action(
        "act.tri",
        Arc::new(move |body| {
            if body.starts_with(b"goal-") {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            vec![
                ("FEEDBACK".into(), b"fb".to_vec()),
                ("RESULT".into(), [b"done:", body].concat()),
            ]
        }),
        connect_addr(&brokers[2].action.backend_bind),
    )
    .expect("worker on c");

    let new_client = |b: &RobotBusBroker| {
        ActionClient::new(Some(&connect_addr(&b.action.frontend_bind))).expect("client")
    };
    for broker in &brokers[..2] {
        // A fresh client per attempt: a late answer must not reach the next attempt.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let msgs = new_client(broker).send_goal(
                "act.tri",
                b"warm",
                None,
                Some(Duration::from_millis(800)),
            );
            if matches!(&msgs, Ok(m) if m.iter().any(|m| m.kind == ActionKind::Result)) {
                break;
            }
            assert!(Instant::now() < deadline, "act.tri never answered");
            thread::sleep(Duration::from_millis(100));
        }
    }

    const GOALS: usize = 8;
    for (n, broker) in brokers[..2].iter().enumerate() {
        let client = new_client(broker);
        for i in 0..GOALS {
            let body = format!("goal-{n}-{i}");
            let msgs = client
                .send_goal(
                    "act.tri",
                    body.as_bytes(),
                    None,
                    Some(Duration::from_secs(5)),
                )
                .unwrap_or_else(|e| panic!("{body}: {e:?}"));
            let results: Vec<_> = msgs
                .iter()
                .filter(|m| m.kind == ActionKind::Result)
                .collect();
            assert_eq!(results.len(), 1, "{body}: expected exactly one RESULT");
            assert_eq!(results[0].body, [b"done:", body.as_bytes()].concat());
        }
    }
    thread::sleep(Duration::from_millis(500));
    assert_eq!(
        runs.load(Ordering::SeqCst),
        GOALS * 2,
        "each goal must run on the worker exactly once"
    );

    worker.stop();
    stop_all(brokers);
}

#[test]
fn action_in_a_ring_of_joins_runs_once() {
    actions_run_once(Wiring::JoinRing);
}

#[test]
fn action_in_a_full_mesh_runs_once() {
    actions_run_once(Wiring::FullMesh);
}

/// Stop brokers while service calls are still crossing the links.
///
/// libzmq aborts the process if a peer disconnects between the frames of a
/// multipart message. This used to kill the test run from inside a broker
/// thread; surviving every round is the assertion.
#[test]
fn stopping_a_linked_broker_mid_call_does_not_abort() {
    let _guard = lock_brokers();
    for _ in 0..20 {
        let ports = alloc_message_broker_ports(3);
        let brokers = start_all(&ports, Wiring::JoinRing);
        let worker = WorkerThread::spawn_service(
            "svc.stop",
            Arc::new(|body| [b"ok:", body].concat()),
            connect_addr(&brokers[2].service.backend_bind),
        )
        .expect("worker");
        let client = ServiceClient::new(Some(&connect_addr(&brokers[0].service.frontend_bind)))
            .expect("client");
        let _ = service_call_until(&client, "svc.stop", b"warm");

        let calling = thread::spawn(move || {
            for i in 0..30 {
                let _ = client.call(
                    "svc.stop",
                    format!("n-{i}").as_bytes(),
                    None,
                    Some(Duration::from_millis(200)),
                );
            }
        });
        thread::sleep(Duration::from_millis(20));
        worker.stop();
        stop_all(brokers);
        calling.join().expect("caller thread");
    }
}
