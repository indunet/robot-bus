//! One-sided service federation: only the joining broker lists `--peer`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::common::lock_brokers;
use crate::service_bus_federation::{
    ServiceBrokerPorts, alloc_service_broker_ports, connect_addr, federated_service_config,
};
use robot_bus::broker::service_bus::ServicePeer;
use robot_bus::service_bus::ServiceClient;
use robot_bus::worker_thread::WorkerThread;
use robot_bus::{RobotBusBroker, RobotBusConfig};

fn join_peer(broker_id: &str, ports: &ServiceBrokerPorts) -> ServicePeer {
    ServicePeer {
        backend: format!("tcp://127.0.0.1:{}", ports.svc_be),
        broker_id: broker_id.to_string(),
    }
}

fn config(id: &str, peers: Vec<ServicePeer>, ports: &ServiceBrokerPorts) -> RobotBusConfig {
    let mut cfg = federated_service_config(id, peers, ports);
    cfg.service.heartbeat_interval_ms = 100;
    cfg.service.heartbeat_timeout_ms = 1000;
    cfg
}

fn client(broker: &RobotBusBroker) -> ServiceClient {
    ServiceClient::new(Some(&connect_addr(&broker.service.frontend_bind))).expect("client")
}

fn worker(broker: &RobotBusBroker, svc: &str, tag: &'static str) -> WorkerThread {
    WorkerThread::spawn_service(
        svc,
        Arc::new(move |body| [tag.as_bytes(), b":", body].concat()),
        &connect_addr(&broker.service.backend_bind),
    )
    .expect("worker")
}

/// Call until it succeeds (links need a moment to advertise).
fn call_until(client: &ServiceClient, svc: &str, body: &[u8]) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match client.call(svc, body, None, Some(Duration::from_millis(800))) {
            Ok(reply) => return reply,
            Err(e) if Instant::now() >= deadline => panic!("{svc}: never answered: {e:?}"),
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

#[test]
fn joining_broker_calls_and_is_called_in_both_directions() {
    let _guard = lock_brokers();
    let ports = alloc_service_broker_ports(2);
    let (a, b) = (&ports[0], &ports[1]);

    // B has no peers and is never reconfigured.
    let broker_b = RobotBusBroker::start(config("broker-b", Vec::new(), b)).expect("broker b");
    let w_b = worker(&broker_b, "svc.b", "b");
    thread::sleep(Duration::from_millis(100));
    let broker_a = RobotBusBroker::start(config("broker-a", vec![join_peer("broker-b", b)], a))
        .expect("broker a");
    let w_a = worker(&broker_a, "svc.a", "a");

    assert_eq!(call_until(&client(&broker_a), "svc.b", b"1"), b"b:1");
    assert_eq!(call_until(&client(&broker_b), "svc.a", b"2"), b"a:2");

    w_a.stop();
    w_b.stop();
    broker_a.stop().expect("stop a");
    broker_b.stop().expect("stop b");
}

/// Keep both brokers and the worker alive, but interrupt their TCP connection.
/// While the relay is paused a new connection cannot finish the ZMTP handshake.
#[test]
fn offline_call_is_not_replayed_after_reconnect() {
    use robot_bus::errors::BusError;
    use std::net::{Shutdown, TcpListener, TcpStream};

    let _guard = lock_brokers();
    let ports = alloc_service_broker_ports(2);
    let (a, b) = (&ports[0], &ports[1]);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let relay = || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let incoming = loop {
            match listener.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "federation DEALER did not connect"
                    );
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("relay accept: {e}"),
            }
        };
        incoming.set_nonblocking(false).unwrap();
        let outgoing = TcpStream::connect(("127.0.0.1", b.svc_be)).unwrap();
        let copy = |from: &TcpStream, to: &TcpStream| {
            let mut reader = from.try_clone().unwrap();
            let mut writer = to.try_clone().unwrap();
            thread::spawn(move || {
                let _ = std::io::copy(&mut reader, &mut writer);
            })
        };
        let forward = copy(&incoming, &outgoing);
        let reverse = copy(&outgoing, &incoming);
        move || {
            let _ = incoming.shutdown(Shutdown::Both);
            let _ = outgoing.shutdown(Shutdown::Both);
            forward.join().unwrap();
            reverse.join().unwrap();
        }
    };

    let mut peer = join_peer("broker-b", b);
    peer.backend = format!("tcp://{}", listener.local_addr().unwrap());
    let mut cfg = config("broker-a", vec![peer], a);
    // Keep the route alive and rule out the broker's own pending queue.
    cfg.service.heartbeat_timeout_ms = 15_000;
    cfg.service.max_pending = 0;
    let broker_b = RobotBusBroker::start(config("broker-b", vec![], b)).unwrap();
    let broker_a = RobotBusBroker::start(cfg).unwrap();
    let disconnect = relay();
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let worker = WorkerThread::spawn_service(
        "svc.b",
        Arc::new(move |body| {
            if body == b"expired" {
                counter.fetch_add(1, Ordering::SeqCst);
            }
            body.to_vec()
        }),
        connect_addr(&broker_b.service.backend_bind),
    )
    .unwrap();
    assert_eq!(call_until(&client(&broker_a), "svc.b", b"warm"), b"warm");
    disconnect();
    thread::sleep(Duration::from_millis(250));
    let result =
        client(&broker_a).call("svc.b", b"expired", None, Some(Duration::from_millis(200)));
    assert!(matches!(result, Err(BusError::Timeout(_))), "{result:?}");

    let close = relay();
    assert_eq!(call_until(&client(&broker_a), "svc.b", b"fresh"), b"fresh");
    close();
    worker.stop();
    broker_a.stop().unwrap();
    broker_b.stop().unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 0, "offline call was replayed");
}

#[test]
fn configuring_both_sides_serves_each_call_once() {
    let _guard = lock_brokers();
    let ports = alloc_service_broker_ports(2);
    let (a, b) = (&ports[0], &ports[1]);

    let broker_a = RobotBusBroker::start(config("broker-a", vec![join_peer("broker-b", b)], a))
        .expect("broker a");
    let broker_b = RobotBusBroker::start(config("broker-b", vec![join_peer("broker-a", a)], b))
        .expect("broker b");

    let hits_a = Arc::new(AtomicUsize::new(0));
    let hits_b = Arc::new(AtomicUsize::new(0));
    let (ha, hb) = (hits_a.clone(), hits_b.clone());
    let w_a = WorkerThread::spawn_service(
        "svc.a",
        Arc::new(move |body| {
            ha.fetch_add(1, Ordering::SeqCst);
            [b"a:", body].concat()
        }),
        &connect_addr(&broker_a.service.backend_bind),
    )
    .expect("worker a");
    let w_b = WorkerThread::spawn_service(
        "svc.b",
        Arc::new(move |body| {
            hb.fetch_add(1, Ordering::SeqCst);
            [b"b:", body].concat()
        }),
        &connect_addr(&broker_b.service.backend_bind),
    )
    .expect("worker b");

    assert_eq!(call_until(&client(&broker_a), "svc.b", b"x"), b"b:x");
    assert_eq!(call_until(&client(&broker_b), "svc.a", b"y"), b"a:y");
    // Let any stray duplicate show up.
    thread::sleep(Duration::from_millis(300));
    assert_eq!(hits_a.load(Ordering::SeqCst), 1, "svc.a handled once");
    assert_eq!(hits_b.load(Ordering::SeqCst), 1, "svc.b handled once");

    w_a.stop();
    w_b.stop();
    broker_a.stop().expect("stop a");
    broker_b.stop().expect("stop b");
}

#[test]
fn two_brokers_joining_one_hub_reach_each_other_through_it() {
    let _guard = lock_brokers();
    let ports = alloc_service_broker_ports(3);
    let (a, b, c) = (&ports[0], &ports[1], &ports[2]);

    let hub = RobotBusBroker::start(config("hub", Vec::new(), b)).expect("hub");
    let broker_a =
        RobotBusBroker::start(config("broker-a", vec![join_peer("hub", b)], a)).expect("broker a");
    let broker_c =
        RobotBusBroker::start(config("broker-c", vec![join_peer("hub", b)], c)).expect("broker c");
    let w_a = worker(&broker_a, "svc.a", "a");
    let w_c = worker(&broker_c, "svc.c", "c");

    assert_eq!(call_until(&client(&broker_a), "svc.c", b"1"), b"c:1");
    assert_eq!(call_until(&client(&broker_c), "svc.a", b"2"), b"a:2");

    w_a.stop();
    w_c.stop();
    broker_a.stop().expect("stop a");
    broker_c.stop().expect("stop c");
    hub.stop().expect("stop hub");
}

#[test]
fn restarted_joined_broker_is_found_again() {
    let _guard = lock_brokers();
    let ports = alloc_service_broker_ports(2);
    let (a, b) = (&ports[0], &ports[1]);

    let broker_a = RobotBusBroker::start(config("broker-a", vec![join_peer("broker-b", b)], a))
        .expect("broker a");
    let broker_b = RobotBusBroker::start(config("broker-b", Vec::new(), b)).expect("broker b");
    let w_b = worker(&broker_b, "svc.b", "b");
    assert_eq!(call_until(&client(&broker_a), "svc.b", b"1"), b"b:1");

    w_b.stop();
    broker_b.stop().expect("stop b");

    // B comes back with nothing configured; A rejoins on its own.
    let broker_b = RobotBusBroker::start(config("broker-b", Vec::new(), b)).expect("broker b2");
    let w_b = worker(&broker_b, "svc.b", "b2");
    assert_eq!(call_until(&client(&broker_a), "svc.b", b"2"), b"b2:2");
    let w_a = worker(&broker_a, "svc.a", "a");
    assert_eq!(call_until(&client(&broker_b), "svc.a", b"3"), b"a:3");

    w_a.stop();
    w_b.stop();
    broker_a.stop().expect("stop a");
    broker_b.stop().expect("stop b");
}

#[test]
fn leaving_broker_takes_its_services_with_it() {
    let _guard = lock_brokers();
    let ports = alloc_service_broker_ports(2);
    let (a, b) = (&ports[0], &ports[1]);

    let broker_b = RobotBusBroker::start(config("broker-b", Vec::new(), b)).expect("broker b");
    let broker_a = RobotBusBroker::start(config("broker-a", vec![join_peer("broker-b", b)], a))
        .expect("broker a");
    let w_a = worker(&broker_a, "svc.a", "a");
    let client_b = client(&broker_b);
    assert_eq!(call_until(&client_b, "svc.a", b"1"), b"a:1");

    w_a.stop();
    broker_a.stop().expect("stop a");

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if client_b
            .call("svc.a", b"2", None, Some(Duration::from_millis(500)))
            .is_err()
        {
            break;
        }
        assert!(Instant::now() < deadline, "svc.a still routed after A left");
        thread::sleep(Duration::from_millis(100));
    }
    broker_b.stop().expect("stop b");
}

#[test]
fn advertisements_before_join_do_not_register_a_service() {
    use robot_bus::zmq_helpers as zmq;
    let _guard = lock_brokers();
    let mut cfg = crate::common::ephemeral_robot_bus_config();
    cfg.service.pending_timeout_ms = 100;
    cfg.service.heartbeat_interval_ms = 100;
    let broker = RobotBusBroker::start(cfg).unwrap();
    let ctx = zmq::Context::new();
    let dealer = ctx.socket(zmq::SocketType::DEALER).unwrap();
    dealer.set_identity(b"fed/early").unwrap();
    dealer.connect(&broker.service.backend_bind).unwrap();
    // An unversioned JOIN must not activate the link.
    dealer
        .send_multipart([b"JOIN".as_slice(), b"old-epoch"], 0)
        .unwrap();
    dealer
        .send_multipart(
            [b"READY_FED".as_slice(), b"early.svc", b"early", b"early"],
            0,
        )
        .unwrap();
    // JOIN_ACK is a barrier: the broker has already processed the earlier frame.
    dealer
        .send_multipart([b"JOIN".as_slice(), b"rbf1:epoch"], 0)
        .unwrap();
    assert!(dealer.poll(zmq::POLLIN, 3000).unwrap() > 0);
    let ack = dealer.recv_multipart(0).unwrap();
    assert_eq!(ack.len(), 1);
    assert!(ack[0].starts_with(b"RBF\x01\x03\x00\x00\x00\x08JOIN_ACK"));
    let result = client(&broker).call("early.svc", b"ping", None, Some(Duration::from_secs(2)));
    assert!(
        matches!(result, Err(robot_bus::BusError::NoWorker { .. })),
        "{result:?}"
    );
    broker.stop().unwrap();
}
