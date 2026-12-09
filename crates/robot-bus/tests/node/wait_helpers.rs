//! wait_for_message / wait_for_service / wait_for_action_server helpers.
//!
//! Readiness goes through the broker graph plane, which starts even when the
//! console HTTP server is off.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::common::{MessageProxy, ephemeral_robot_bus_config, lock_brokers};
use prost::Message;
use robot_bus::ServiceClient;
use robot_bus::console_topics::TOPIC_TYPE_REGISTER;
use robot_bus::message_bus::Publisher;
use robot_bus::robot_bus_interfaces::msg::v1::{TopicTypeRegister, TopicTypeRegisterResult};
use robot_bus::{Node, NodeOptions};
use robot_bus::{RobotBusBroker, RobotBusConfig};

fn broker_config() -> RobotBusConfig {
    ephemeral_robot_bus_config()
}

fn node_options_from_broker(broker: &RobotBusBroker) -> NodeOptions {
    NodeOptions {
        message_xsub: Some(broker.message.xsub_bind.clone()),
        message_xpub: Some(broker.message.xpub_bind.clone()),
        service_frontend: Some(broker.service.frontend_bind.clone()),
        service_backend: Some(broker.service.backend_bind.clone()),
        action_frontend: Some(broker.action.frontend_bind.clone()),
        action_backend: Some(broker.action.backend_bind.clone()),
        ..NodeOptions::default()
    }
}

fn register_type(client: &ServiceClient, topic: &str, type_name: &str) -> TopicTypeRegisterResult {
    let body = TopicTypeRegister {
        topic: topic.to_string(),
        type_name: type_name.to_string(),
    }
    .encode_to_vec();
    let raw = client
        .call(
            TOPIC_TYPE_REGISTER,
            &body,
            None,
            Some(Duration::from_secs(2)),
        )
        .expect("type register");
    TopicTypeRegisterResult::decode(raw.as_slice()).expect("decode result")
}

#[test]
fn wait_for_message_returns_payload() {
    let proxy = MessageProxy::spawn();
    let pub_ = Publisher::new(Some(&proxy.xsub_endpoint)).expect("publisher");
    thread::sleep(Duration::from_millis(50));

    let options = NodeOptions {
        message_xsub: Some(proxy.xsub_endpoint.clone()),
        message_xpub: Some(proxy.xpub_endpoint.clone()),
        ..NodeOptions::default()
    };
    let mut node = Node::with_options("wait-msg", options);

    let topic = "/wait/demo";
    let pub_thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        pub_.publish(topic, b"ping").expect("publish");
    });

    let got = node
        .wait_for_message(topic, Some(Duration::from_secs(2)))
        .expect("wait_for_message");
    assert_eq!(got.as_deref(), Some(&b"ping"[..]));
    pub_thread.join().unwrap();
}

#[test]
fn wait_for_message_times_out() {
    let proxy = MessageProxy::spawn();
    let options = NodeOptions {
        message_xsub: Some(proxy.xsub_endpoint.clone()),
        message_xpub: Some(proxy.xpub_endpoint.clone()),
        ..NodeOptions::default()
    };
    let mut node = Node::with_options("wait-msg-timeout", options);
    let got = node
        .wait_for_message("/missing", Some(Duration::from_millis(100)))
        .expect("wait_for_message");
    assert!(got.is_none());
}

#[test]
fn wait_for_service_ready_without_console() {
    let _lock = lock_brokers();
    let broker = RobotBusBroker::start(broker_config()).expect("broker");
    let server_opts = node_options_from_broker(&broker);
    let client_opts = server_opts.clone();

    let mut server = Node::with_options("svc-server", server_opts);
    server
        .create_service_raw("/wait/echo", Arc::new(|body| body.to_vec()), None)
        .expect("create_service");
    server.start().expect("start server");

    let mut client_node = Node::with_options("svc-client", client_opts);
    let client = client_node
        .create_client_raw("/wait/echo")
        .expect("create_client");
    assert!(
        client.wait_for_service(Some(Duration::from_secs(3))),
        "service should become ready"
    );
    assert!(client.service_is_ready());

    let missing = client_node
        .create_client_raw("/wait/missing")
        .expect("create_client missing");
    assert!(!missing.wait_for_service(Some(Duration::from_millis(200))));

    server.shutdown().ok();
    broker.stop().expect("stop");
}

#[test]
fn wait_for_action_server_ready_without_console() {
    let _lock = lock_brokers();
    let broker = RobotBusBroker::start(broker_config()).expect("broker");
    let server_opts = node_options_from_broker(&broker);
    let client_opts = server_opts.clone();

    let mut server = Node::with_options("act-server", server_opts);
    server
        .create_action_server_raw(
            "/wait/act",
            Arc::new(|_goal| vec![("RESULT".into(), b"ok".to_vec())]),
            None,
        )
        .expect("create_action_server");
    server.start().expect("start server");

    let mut client_node = Node::with_options("act-client", client_opts);
    let client = client_node
        .create_action_client_raw("/wait/act")
        .expect("create_action_client");
    assert!(
        client.wait_for_action_server(Some(Duration::from_secs(3))),
        "action server should become ready"
    );
    assert!(client.action_server_is_ready());

    server.shutdown().ok();
    broker.stop().expect("stop");
}

#[test]
fn topic_type_conflict_is_returned_without_console() {
    let _lock = lock_brokers();
    let broker = RobotBusBroker::start(broker_config()).expect("broker");
    let client = ServiceClient::new(Some(&broker.service.frontend_bind)).expect("client");
    thread::sleep(Duration::from_millis(100));

    let first = register_type(&client, "/conflict/type", "pkg/First");
    assert_eq!(first.outcome, "created");

    let second = register_type(&client, "/conflict/type", "pkg/Second");
    assert_eq!(second.outcome, "conflict");
    assert_eq!(second.kept, "pkg/First");

    broker.stop().expect("stop");
}
