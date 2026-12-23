use super::*;
use crate::zmq::{Socket, SocketType};
use std::thread;

fn server() -> (Socket, String) {
    let context = Context::new();
    let server = context.socket(SocketType::ROUTER).unwrap();
    server.set_linger(1000).unwrap();
    server.set_rcvtimeo(2000).unwrap();
    server.bind("tcp://127.0.0.1:*").unwrap();
    let endpoint = server.get_last_endpoint().unwrap().unwrap();
    (server, endpoint)
}

#[test]
fn one_timeout_does_not_reset_another_active_call() {
    let (server, endpoint) = server();
    let client = Arc::new(ServiceClient::new(Some(&endpoint)).unwrap());
    let (received_tx, received_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        let frames = server.recv_multipart(0).unwrap();
        received_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        server.send_multipart(frames, 0).unwrap();
        server // keep the peer connected until the caller has received the reply
    });
    let first_client = Arc::clone(&client);
    let first = thread::spawn(move || {
        first_client.call("echo", b"first", None, Some(Duration::from_secs(2)))
    });
    received_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let start = Instant::now();
    let second = client.call("echo", b"second", None, Some(Duration::from_millis(40)));
    let elapsed = start.elapsed();
    release_tx.send(()).unwrap();
    let first_result = first.join().unwrap();
    worker.join().unwrap();
    assert!(matches!(second, Err(BusError::Timeout(_))));
    assert!(elapsed < Duration::from_millis(500));
    assert_eq!(first_result.unwrap(), b"first");
}

#[test]
fn send_timeout_is_typed_and_socket_can_be_reused() {
    let context = Context::new();
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("tcp://{}", reservation.local_addr().unwrap());
    let client = ServiceClient::new(Some(&endpoint)).unwrap();
    let result = client.call("echo", b"expired", None, Some(Duration::from_millis(40)));
    assert!(matches!(result, Err(BusError::Timeout(_))), "{result:?}");
    drop(reservation);
    let server = context.socket(SocketType::ROUTER).unwrap();
    server.set_linger(1000).unwrap();
    server.set_rcvtimeo(2000).unwrap();
    server.bind(&endpoint).unwrap();
    let worker = thread::spawn(move || {
        let frames = server.recv_multipart(0).unwrap();
        assert_eq!(frames[3], b"retry");
        server.send_multipart(frames, 0).unwrap();
        server // keep the peer connected until the caller has received the reply
    });
    let reply = client.call("echo", b"retry", None, Some(Duration::from_secs(2)));
    worker.join().unwrap();
    assert_eq!(reply.unwrap(), b"retry");
}

#[test]
fn unlimited_call_has_its_own_deadline() {
    let (server, endpoint) = server();
    let client = ServiceClient::new(Some(&endpoint)).unwrap();
    let worker = thread::spawn(move || {
        for index in 0..2 {
            let frames = server.recv_multipart(0).unwrap();
            if index == 1 {
                thread::sleep(Duration::from_millis(150));
            }
            server.send_multipart(frames, 0).unwrap();
        }
        server
    });
    client
        .call("echo", b"finite", None, Some(Duration::from_secs(1)))
        .unwrap();
    let reply = client.call("echo", b"unlimited", None, None);
    worker.join().unwrap();
    assert_eq!(reply.unwrap(), b"unlimited");
}

#[tokio::test]
async fn async_calls_share_one_identity_and_match_out_of_order_replies() {
    let (server, endpoint) = server();
    let client = ServiceClient::new(Some(&endpoint)).unwrap();
    let worker = thread::spawn(move || {
        let a = server.recv_multipart(0).unwrap();
        let b = server.recv_multipart(0).unwrap();
        assert_eq!(a.len(), 4);
        assert_eq!(a[0], b[0]);
        assert_ne!(a[2], b[2]);
        server.send_multipart(b, 0).unwrap();
        server.send_multipart(a, 0).unwrap();
        server
    });
    let timeout = Some(Duration::from_secs(3));
    let (a, b) = tokio::join!(
        client.call_async("echo", b"first", Some("same"), timeout),
        client.call_async("echo", b"second", Some("same"), timeout)
    );
    worker.join().unwrap();
    assert_eq!(a.unwrap(), b"first");
    assert_eq!(b.unwrap(), b"second");
}

#[test]
fn late_reply_cannot_complete_reused_request_id() {
    let (server, endpoint) = server();
    let client = ServiceClient::new(Some(&endpoint)).unwrap();
    let worker = thread::spawn(move || {
        let old = server.recv_multipart(0).unwrap();
        let new = server.recv_multipart(0).unwrap();
        assert_eq!(old[0], new[0]);
        assert_ne!(old[2], new[2]);
        server.send_multipart(old, 0).unwrap();
        server.send_multipart(new, 0).unwrap();
        server
    });
    assert!(matches!(
        client.call("echo", b"old", Some("id"), Some(Duration::from_millis(200))),
        Err(BusError::Timeout(_))
    ));
    let reply = client.call("echo", b"new", Some("id"), Some(Duration::from_secs(3)));
    worker.join().unwrap();
    assert_eq!(reply.unwrap(), b"new");
}

#[test]
fn close_wakes_unlimited_call_and_rejects_new_calls() {
    let (server, endpoint) = server();
    let client = Arc::new(ServiceClient::new(Some(&endpoint)).unwrap());
    let caller = client.clone();
    let (tx, rx) = mpsc::channel();
    let thread = thread::spawn(move || tx.send(caller.call("echo", b"open", None, None)).unwrap());
    server.recv_multipart(0).unwrap();
    client.close();
    client.close();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(1)),
        Ok(Err(BusError::Closed))
    ));
    thread.join().unwrap();
    assert!(matches!(
        client.call("echo", b"new", None, None),
        Err(BusError::Closed)
    ));
}

#[tokio::test]
async fn bounded_admission_and_dropped_futures_release_capacity() {
    let (_server, endpoint) = server();
    let client = ServiceClient::new(Some(&endpoint)).unwrap();
    let mut requests = Vec::new();
    for _ in 0..MAX_IN_FLIGHT {
        let mut future = Box::pin(client.call_async("echo", b"wait", None, None));
        assert!(
            future
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
                .is_pending()
        );
        requests.push(future);
    }
    assert!(matches!(
        client.call_async("echo", b"extra", None, None).await,
        Err(BusError::Busy { .. })
    ));
    drop(requests);
    tokio::time::timeout(Duration::from_secs(2), async {
        while client.slots.available_permits() != MAX_IN_FLIGHT {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn malformed_reply_only_fails_the_matching_request() {
    let (server, endpoint) = server();
    let client = ServiceClient::new(Some(&endpoint)).unwrap();
    let worker = thread::spawn(move || {
        let mut first = server.recv_multipart(0).unwrap();
        let second = server.recv_multipart(0).unwrap();
        first.push(b"unexpected".to_vec());
        server.send_multipart(first, 0).unwrap();
        server.send_multipart(second, 0).unwrap();
        server
    });
    let timeout = Some(Duration::from_secs(3));
    let (first, second) = tokio::join!(
        client.call_async("echo", b"first", None, timeout),
        client.call_async("echo", b"second", None, timeout)
    );
    worker.join().unwrap();
    assert!(matches!(first, Err(BusError::Protocol(_))));
    assert_eq!(second.unwrap(), b"second");
}

#[test]
fn dropping_a_node_closes_its_clients_but_not_a_shared_context() {
    let context = crate::Context::new();
    let (server, endpoint) = server();
    let mut node = crate::Node::with_context_options(
        &context,
        "client-drop",
        crate::NodeOptions {
            service_frontend: Some(endpoint.clone()),
            ..crate::NodeOptions::tcp()
        },
    );
    let c = node.create_client_raw("echo").unwrap();
    let other = ServiceClient::with_context_hwm(context.zmq(), Some(&endpoint), HighWaterMark::RPC)
        .unwrap();
    drop(node);
    assert!(matches!(c.call(b"after", None), Err(BusError::Closed)));
    assert!(!c.wait_for_service(None));
    assert_eq!(other.high_water_mark().unwrap(), HighWaterMark::RPC);
    drop(server);
}
