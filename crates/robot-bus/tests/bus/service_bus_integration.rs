//! Integration tests for the service bus broker.
//!
//! Each test spins up a real broker (in-process, ephemeral ports) plus a
//! client (REQ or DEALER) and worker(s) (DEALER), then verifies end-to-end routing.

use robot_bus::RobotBusBroker;
use robot_bus::broker::service_bus::ServiceBusConfig;
use robot_bus::zmq_helpers::{self as zmq, Context as ZmqContext, SocketType};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use crate::common::{BrokerLockGuard, ephemeral_robot_bus_config, lock_brokers};

/// Spawn all buses via [`RobotBusBroker::start`]; expose service endpoints.
struct BrokerHandle {
    _guard: BrokerLockGuard,
    frontend_ep: String,
    backend_ep: String,
    _broker: RobotBusBroker,
}

fn spawn_broker(service: ServiceBusConfig) -> BrokerHandle {
    let guard = lock_brokers();
    let mut config = ephemeral_robot_bus_config();
    config.service = ServiceBusConfig {
        frontend_bind: config.service.frontend_bind.clone(),
        backend_bind: config.service.backend_bind.clone(),
        ..service
    };
    let broker = RobotBusBroker::start(config).expect("start RobotBusBroker");
    BrokerHandle {
        frontend_ep: broker.service.frontend_bind.clone(),
        backend_ep: broker.service.backend_bind.clone(),
        _guard: guard,
        _broker: broker,
    }
}

/// A minimal worker: connect DEALER, send READY, then loop replying to
/// any request it receives. `tag` is prepended to the response body so
/// the test can identify which worker answered.
struct WorkerHandle {
    handle: Option<thread::JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

fn spawn_worker(backend_ep: &str, service: &str, tag: &str) -> WorkerHandle {
    let tag = tag.to_string();
    let ctx = ZmqContext::new();
    let sock = ctx.socket(SocketType::DEALER).expect("create DEALER");
    let id = format!("worker-{tag}");
    sock.set_identity(id.as_bytes()).expect("set identity");
    sock.connect(backend_ep).expect("connect backend");

    sock.send_multipart([b"READY".as_ref(), service.as_bytes()], 0)
        .expect("send READY");

    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();
    let handle = thread::spawn(move || {
        sock.set_rcvtimeo(100).expect("set rcvtimeo");
        while !stop_clone.load(Ordering::Acquire) {
            let frames = match sock.recv_multipart(0) {
                Ok(f) => f,
                Err(zmq::Error::EAGAIN) => continue,
                Err(e) => panic!("worker recv: {e}"),
            };
            if frames.len() != 4 {
                continue;
            }
            let client_id = &frames[0];
            let svc = &frames[1];
            let req_id = &frames[2];
            let body = &frames[3];
            let resp_body = format!("{}:{}", tag, String::from_utf8_lossy(body)).into_bytes();
            sock.send_multipart(
                [
                    client_id.as_slice(),
                    svc.as_slice(),
                    req_id.as_slice(),
                    resp_body.as_slice(),
                ],
                0,
            )
            .expect("worker send reply");
        }
    });
    thread::sleep(Duration::from_millis(80));
    WorkerHandle {
        handle: Some(handle),
        stop,
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Send a request and wait for a reply (with timeout).
fn request_reply(client: &zmq::Socket, svc: &str, req_id: &str, body: &str) -> Vec<Vec<u8>> {
    client
        .send_multipart([svc.as_bytes(), req_id.as_bytes(), body.as_bytes()], 0)
        .expect("client send");
    client.set_rcvtimeo(2000).expect("set rcvtimeo");
    client.recv_multipart(0).expect("client recv")
}

fn make_client(frontend_ep: &str) -> zmq::Socket {
    let ctx = ZmqContext::new();
    let sock = ctx.socket(SocketType::REQ).expect("create REQ");
    sock.connect(frontend_ep).expect("connect frontend");
    sock
}

fn default_test_config() -> ServiceBusConfig {
    ServiceBusConfig {
        heartbeat_interval_ms: 200,
        heartbeat_timeout_ms: 600,
        ..ServiceBusConfig::default()
    }
}

#[test]
fn e2e_request_reply() {
    let broker = spawn_broker(default_test_config());
    let _worker = spawn_worker(&broker.backend_ep, "svc.x", "A");
    let client = make_client(&broker.frontend_ep);

    let reply = request_reply(&client, "svc.x", "req-1", "ping");
    // reply: [svc][req_id][body]
    assert_eq!(reply.len(), 3);
    assert_eq!(reply[0], b"svc.x");
    assert_eq!(reply[1], b"req-1");
    assert_eq!(reply[2], b"A:ping".to_vec());
}

#[test]
fn route_by_service_name() {
    let broker = spawn_broker(default_test_config());
    let _w1 = spawn_worker(&broker.backend_ep, "svc.a", "AA");
    let _w2 = spawn_worker(&broker.backend_ep, "svc.b", "BB");
    let client = make_client(&broker.frontend_ep);

    let reply_a = request_reply(&client, "svc.a", "r1", "hello");
    assert_eq!(reply_a[2], b"AA:hello".to_vec());

    let reply_b = request_reply(&client, "svc.b", "r2", "world");
    assert_eq!(reply_b[2], b"BB:world".to_vec());
}

#[test]
fn no_worker_returns_error() {
    let mut cfg = default_test_config();
    cfg.heartbeat_interval_ms = 50;
    let broker = spawn_broker(cfg);
    let client = make_client(&broker.frontend_ep);

    // No worker registered. The broker queues the request; the pending
    // timeout (5s) fires and returns NO_WORKER.
    client
        .send_multipart(
            ["svc.none".as_bytes(), "r1".as_bytes(), "body".as_bytes()],
            0,
        )
        .expect("send");
    client.set_rcvtimeo(8000).expect("rcvtimeo");
    let reply = client.recv_multipart(0).expect("recv");
    assert_eq!(reply.len(), 3);
    assert_eq!(reply[0], b"svc.none");
    assert_eq!(reply[1], b"r1");
    assert!(reply[2].starts_with(b"NO_WORKER"));
    assert!(reply[2].ends_with(b"svc.none"));
}

#[test]
fn ready_registers_multiple_workers_same_service() {
    let broker = spawn_broker(default_test_config());
    let _w1 = spawn_worker(&broker.backend_ep, "svc.m", "M1");
    let _w2 = spawn_worker(&broker.backend_ep, "svc.m", "M2");
    let client = make_client(&broker.frontend_ep);

    let mut tags = std::collections::HashSet::new();
    for i in 0..4 {
        let reply = request_reply(&client, "svc.m", &format!("r{i}"), "x");
        let body = String::from_utf8_lossy(&reply[2]).into_owned();
        let tag = body.split(':').next().unwrap();
        tags.insert(tag.to_string());
    }
    assert!(tags.contains("M1"), "M1 never got a request: {tags:?}");
    assert!(tags.contains("M2"), "M2 never got a request: {tags:?}");
}

#[test]
fn worker_death_mid_request_returns_worker_died() {
    let mut cfg = default_test_config();
    cfg.heartbeat_interval_ms = 100;
    cfg.heartbeat_timeout_ms = 300;
    let broker = spawn_broker(cfg);

    let ctx = ZmqContext::new();
    let sock = ctx.socket(SocketType::DEALER).expect("DEALER");
    sock.set_identity(b"worker-dying").expect("identity");
    sock.connect(&broker.backend_ep).expect("connect");
    sock.send_multipart([b"READY".as_ref(), b"svc.die".as_ref()], 0)
        .expect("READY");
    thread::sleep(Duration::from_millis(80));

    let client = make_client(&broker.frontend_ep);
    client.set_rcvtimeo(5000).expect("rcvtimeo");
    client
        .send_multipart(
            ["svc.die".as_bytes(), "r1".as_bytes(), "body".as_bytes()],
            0,
        )
        .expect("send");
    // Worker took the request but never replies; after HB eviction the broker
    // synthesizes WORKER_DIED.
    let reply = client.recv_multipart(0).expect("recv worker-died");
    assert_eq!(reply.len(), 3);
    assert_eq!(reply[0], b"svc.die");
    assert_eq!(reply[1], b"r1");
    assert!(
        reply[2].starts_with(b"WORKER_DIED"),
        "expected WORKER_DIED, got {:?}",
        String::from_utf8_lossy(&reply[2])
    );
}

#[test]
fn pending_timeout_returns_no_worker() {
    let mut cfg = default_test_config();
    cfg.pending_timeout_ms = 300;
    cfg.heartbeat_interval_ms = 100;
    let broker = spawn_broker(cfg);
    let client = make_client(&broker.frontend_ep);
    client.set_rcvtimeo(3000).expect("rcvtimeo");
    client
        .send_multipart(
            ["svc.none".as_bytes(), "r1".as_bytes(), "body".as_bytes()],
            0,
        )
        .expect("send");
    let reply = client.recv_multipart(0).expect("recv no-worker");
    assert!(reply[2].starts_with(b"NO_WORKER"));
}

#[test]
fn client_timeout_then_second_call_ok() {
    use robot_bus::service_bus::ServiceClient;
    use std::time::Duration as StdDuration;

    let broker = spawn_broker(default_test_config());
    // No worker initially — call with short timeout, then register worker and retry.
    let client = ServiceClient::new(Some(&broker.frontend_ep)).expect("client");
    let err = client
        .call(
            "svc.late",
            b"x",
            Some("t1"),
            Some(StdDuration::from_millis(200)),
        )
        .expect_err("expected timeout");
    assert!(matches!(err, robot_bus::BusError::Timeout(_)), "{err:?}");

    let _worker = spawn_worker(&broker.backend_ep, "svc.late", "OK");
    let reply = client
        .call(
            "svc.late",
            b"y",
            Some("t2"),
            Some(StdDuration::from_secs(2)),
        )
        .expect("second call after timeout");
    assert_eq!(reply, b"OK:y");
}

#[test]
fn multiple_services_concurrent() {
    let broker = spawn_broker(default_test_config());
    let _w1 = spawn_worker(&broker.backend_ep, "svc.p", "P");
    let _w2 = spawn_worker(&broker.backend_ep, "svc.q", "Q");
    let client = make_client(&broker.frontend_ep);

    let r1 = request_reply(&client, "svc.p", "1", "a");
    let r2 = request_reply(&client, "svc.q", "2", "b");
    let r3 = request_reply(&client, "svc.p", "3", "c");

    assert_eq!(r1[2], b"P:a".to_vec());
    assert_eq!(r2[2], b"Q:b".to_vec());
    assert_eq!(r3[2], b"P:c".to_vec());
}

#[test]
fn stuck_worker_gets_rpc_timeout_after_call_timeout() {
    let mut cfg = default_test_config();
    cfg.heartbeat_interval_ms = 100;
    cfg.heartbeat_timeout_ms = 10_000;
    cfg.call_timeout_ms = 300;
    let broker = spawn_broker(cfg);

    // A worker that registers, takes the request and never answers.
    let ctx = ZmqContext::new();
    let worker = ctx.socket(SocketType::DEALER).expect("DEALER");
    worker.set_identity(b"worker-stuck").expect("identity");
    worker.connect(&broker.backend_ep).expect("connect");
    worker
        .send_multipart([b"READY".as_ref(), b"svc.stuck".as_ref()], 0)
        .expect("READY");
    thread::sleep(Duration::from_millis(80));

    let client = make_client(&broker.frontend_ep);
    client
        .send_multipart(["svc.stuck".as_bytes(), b"r1", b"x"], 0)
        .expect("send");
    client.set_rcvtimeo(3000).expect("rcvtimeo");
    let started = std::time::Instant::now();
    let reply = client.recv_multipart(0).expect("recv RPC_TIMEOUT");
    assert!(reply[2].starts_with(b"RPC_TIMEOUT"), "{reply:?}");
    assert!(started.elapsed() < Duration::from_secs(2));

    // The answer that comes after the broker gave up is dropped.
    worker.set_rcvtimeo(1000).expect("rcvtimeo");
    let frames = worker.recv_multipart(0).expect("worker recv request");
    worker
        .send_multipart(
            [
                frames[0].as_slice(),
                frames[1].as_slice(),
                frames[2].as_slice(),
                b"too-late",
            ],
            0,
        )
        .expect("late reply");
    // A delivered stale reply would answer the next request on this socket instead.
    let _ok = spawn_worker(&broker.backend_ep, "svc.ok", "OK");
    thread::sleep(Duration::from_millis(100));
    let reply = request_reply(&client, "svc.ok", "r2", "fresh");
    assert_eq!(reply[1], b"r2");
    assert_eq!(reply[2], b"OK:fresh".to_vec());
}

#[tokio::test]
async fn service_dealer_multiplexes_and_node_shutdown_wakes_waiters() {
    let broker = spawn_broker(ServiceBusConfig::default());
    let ctx = ZmqContext::new();
    let worker = ctx.socket(SocketType::DEALER).unwrap();
    worker.set_rcvtimeo(3000).unwrap();
    worker.set_linger(0).unwrap();
    worker.connect(&broker.backend_ep).unwrap();
    worker
        .send_multipart([b"READY".as_slice(), b"echo"], 0)
        .unwrap();
    let mut node = robot_bus::Node::with_options(
        "concurrent",
        robot_bus::NodeOptions {
            service_frontend: Some(broker.frontend_ep.clone()),
            ..robot_bus::NodeOptions::tcp()
        },
    );
    let a = node.create_client_raw("echo").unwrap();
    let b = node.create_client_raw("echo").unwrap();
    let server = thread::spawn(move || {
        let first = worker.recv_multipart(0).unwrap();
        let second = worker.recv_multipart(0).unwrap();
        assert_eq!(first[0], second[0]);
        assert_ne!(first[2], second[2]);
        worker.send_multipart(&second, 0).unwrap();
        worker.send_multipart(&first, 0).unwrap();
        let last = worker.recv_multipart(0).unwrap();
        assert_ne!(last[0], first[0]);
        worker.send_multipart(last, 0).unwrap();
        worker
    });
    let timeout = Some(Duration::from_secs(4));
    let (one, two) = tokio::join!(a.call_async(b"one", timeout), a.call_async(b"two", timeout));
    assert_eq!(one.unwrap(), b"one");
    assert_eq!(two.unwrap(), b"two");
    a.close().unwrap();
    assert_eq!(b.call(b"three", timeout).unwrap(), b"three");
    let worker = server.join().unwrap();
    let waiting = Arc::new(b);
    let pending = Arc::clone(&waiting);
    let (done, rx) = std::sync::mpsc::channel();
    let caller = thread::spawn(move || done.send(pending.call(b"unlimited", None)).unwrap());
    worker.recv_multipart(0).unwrap();
    node.shutdown().unwrap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(1)),
        Ok(Err(robot_bus::BusError::Closed))
    ));
    caller.join().unwrap();
    assert!(matches!(
        waiting.call(b"after", None),
        Err(robot_bus::BusError::Closed)
    ));
    assert!(matches!(
        node.create_client_raw("echo"),
        Err(robot_bus::BusError::Closed)
    ));
}
