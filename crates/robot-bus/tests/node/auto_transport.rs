//! Default `auto` transport: a node reaches the broker over inproc, ipc or tcp,
//! whichever is the fastest one that provably works.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::common::{ephemeral_robot_bus_config, lock_brokers};
#[cfg(feature = "console-api")]
use robot_bus::ConsoleBrokerConfig;
use robot_bus::transports::ipc_supported;
use robot_bus::{Context, Node, NodeOptions, RobotBusBroker, RobotBusConfig};

fn broker_config(local_transports: bool) -> RobotBusConfig {
    let mut config = ephemeral_robot_bus_config();
    config.message.bind_all_transports = local_transports;
    config.service.bind_all_transports = local_transports;
    config.action.bind_all_transports = local_transports;
    #[cfg(feature = "console-api")]
    {
        config.console = ConsoleBrokerConfig {
            enabled: false,
            ..ConsoleBrokerConfig::default()
        };
    }
    config
}

fn auto_options(broker: &RobotBusBroker) -> NodeOptions {
    NodeOptions {
        console_url: Some(broker.api_url()),
        ..NodeOptions::auto()
    }
}

fn connect(ctx: Option<&Context>, name: &str, opts: NodeOptions) -> Node {
    let node = match ctx {
        Some(ctx) => Node::with_context_options(ctx, name, opts),
        None => Node::with_options(name, opts),
    };
    assert!(
        node.wait_for_broker(Some(Duration::from_secs(5))),
        "{name}: state={}",
        node.connection_state()
    );
    node
}

/// Topic, service and the transport the node settled on.
fn check_round_trip(ctx: Option<&Context>, broker: &RobotBusBroker, wanted: &str) {
    // The broker keeps a stopped worker registered for a while, so never reuse names.
    static ROUND: AtomicUsize = AtomicUsize::new(0);
    let round = ROUND.fetch_add(1, Ordering::SeqCst);
    let service_name = format!("/auto/{round}/echo");
    let topic = format!("/auto/{round}/topic");
    let mut server = connect(ctx, "auto-server", auto_options(broker));
    let mut client = connect(ctx, "auto-client", auto_options(broker));
    assert_eq!(server.options().transport, wanted);
    assert_eq!(client.options().transport, wanted);

    server
        .create_service_raw(
            &service_name,
            Arc::new(|body| [b"echo:", body].concat()),
            None,
        )
        .expect("service");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_cb = Arc::clone(&hits);
    server
        .create_subscription_raw(
            &topic,
            Arc::new(move |payload| {
                assert_eq!(payload, b"ping");
                hits_cb.fetch_add(1, Ordering::SeqCst);
            }),
            None,
        )
        .expect("subscription");
    server.start().expect("start");
    thread::sleep(Duration::from_millis(200));

    let service = client
        .create_client_raw(service_name.as_str())
        .expect("client");
    let reply = service
        .call(b"hi", Some(Duration::from_secs(5)))
        .expect("call");
    assert_eq!(reply, b"echo:hi");

    let publisher = client
        .create_publisher_raw(topic.as_str())
        .expect("publisher");
    let deadline = Instant::now() + Duration::from_secs(5);
    while hits.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "no message over {wanted}");
        publisher.publish(b"ping").expect("publish");
        thread::sleep(Duration::from_millis(20));
    }

    server.shutdown().expect("shutdown");
    server.stop().expect("stop");
    server.wait().expect("wait");
}

#[test]
fn auto_picks_inproc_for_a_broker_in_the_same_context() {
    let _guard = lock_brokers();
    let ctx = Context::new();
    let broker = RobotBusBroker::start_with_context(&ctx, broker_config(true)).unwrap();
    check_round_trip(Some(&ctx), &broker, "inproc");
    broker.stop().unwrap();
}

#[test]
fn auto_picks_ipc_for_a_broker_in_another_context() {
    if !ipc_supported() {
        return;
    }
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(broker_config(true)).unwrap();
    check_round_trip(None, &broker, "ipc");
    // A different Context cannot see the broker's inproc endpoints.
    check_round_trip(Some(&Context::new()), &broker, "ipc");
    broker.stop().unwrap();
}

#[test]
fn auto_picks_tcp_when_the_broker_has_no_local_transports() {
    let _guard = lock_brokers();
    let ctx = Context::new();
    let broker = RobotBusBroker::start_with_context(&ctx, broker_config(false)).unwrap();
    check_round_trip(Some(&ctx), &broker, "tcp");
    broker.stop().unwrap();
}

#[test]
fn auto_falls_back_to_tcp_when_an_ipc_socket_is_missing() {
    if !ipc_supported() {
        return;
    }
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(broker_config(true)).unwrap();
    let dir = broker.discover.ipc_dir.clone().expect("ipc dir");
    // One missing socket disqualifies the whole IPC set, not just that channel.
    std::fs::remove_file(std::path::Path::new(&dir).join("message_bus_xsub.ipc")).unwrap();
    check_round_trip(None, &broker, "tcp");
    broker.stop().unwrap();
}

#[test]
fn explicit_transports_are_not_overridden() {
    let _guard = lock_brokers();
    let ctx = Context::new();
    let broker = RobotBusBroker::start_with_context(&ctx, broker_config(true)).unwrap();
    let tcp = NodeOptions {
        console_url: Some(broker.api_url()),
        ..NodeOptions::tcp()
    };
    let node = connect(Some(&ctx), "explicit-tcp", tcp);
    assert_eq!(node.options().transport, "tcp");
    assert!(node.options().message_xsub.unwrap().starts_with("tcp://"));
    broker.stop().unwrap();
}

#[test]
fn connection_event_names_the_chosen_transport() {
    let _guard = lock_brokers();
    let ctx = Context::new();
    let broker = RobotBusBroker::start_with_context(&ctx, broker_config(true)).unwrap();
    let node = Node::with_context_options(&ctx, "auto-events", auto_options(&broker));
    let reasons = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&reasons);
    node.add_on_connection_event(move |_, _, reason| seen.lock().unwrap().push(reason.into()));
    assert!(node.wait_for_broker(Some(Duration::from_secs(5))));
    assert!(
        reasons
            .lock()
            .unwrap()
            .iter()
            .any(|reason| reason.contains("transport=inproc")),
        "reasons={:?}",
        reasons.lock().unwrap()
    );
    broker.stop().unwrap();
}
