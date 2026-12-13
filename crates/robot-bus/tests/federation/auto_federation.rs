use crate::common::{ephemeral_robot_bus_config, lock_brokers};
use crate::ipc_federation::{assert_bidirectional, ipc_broker_config};
use robot_bus::transports::ipc_supported;
use robot_bus::{Context, RobotBusBroker};

#[test]
fn auto_joins_over_inproc_with_shared_context() {
    let _guard = lock_brokers();
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let mut config_a = ipc_broker_config("a", dir_a.path().to_str().unwrap());
    config_a.discovery.advertise_host = Some("192.0.2.1".into());
    let mut config_b = ipc_broker_config("b", dir_b.path().to_str().unwrap());

    let context = Context::new();
    let a = RobotBusBroker::start_with_context(&context, config_a).unwrap();
    // Make IPC unavailable for this test without disturbing the bound inproc endpoint.
    #[cfg(unix)]
    if ipc_supported() {
        std::fs::remove_file(dir_a.path().join("action_bus_backend.ipc")).unwrap();
    }
    config_b.auto_peers.push(a.api_url());
    let b = RobotBusBroker::start_with_context(&context, config_b).unwrap();
    assert_eq!(a.discover.inproc_prefix.as_deref(), Some("robot_bus"));
    assert_ne!(a.discover.inproc_prefix, b.discover.inproc_prefix);
    assert_bidirectional(&a, &b);
    b.stop().unwrap();
    a.stop().unwrap();
}

#[test]
fn auto_joins_over_ipc_with_different_contexts() {
    if !ipc_supported() {
        return;
    }
    let _guard = lock_brokers();
    let dir = tempfile::tempdir().unwrap();
    let mut config_a = ipc_broker_config("a", dir.path().to_str().unwrap());
    // The API is local, but the advertised TCP data endpoints are unreachable.
    config_a.discovery.advertise_host = Some("192.0.2.1".into());
    let a = RobotBusBroker::start(config_a).unwrap();
    let mut config_b = ephemeral_robot_bus_config();
    config_b.auto_peers.push(a.api_url());
    let b = RobotBusBroker::start(config_b).unwrap();
    assert_bidirectional(&a, &b);
    b.stop().unwrap();
    a.stop().unwrap();
}

#[test]
fn auto_joins_over_tcp_when_peer_has_no_local_aliases() {
    let _guard = lock_brokers();
    let a = RobotBusBroker::start(ephemeral_robot_bus_config()).unwrap();
    let mut config_b = ephemeral_robot_bus_config();
    config_b.auto_peers.push(a.api_url());
    let b = RobotBusBroker::start(config_b).unwrap();
    assert_bidirectional(&a, &b);
    b.stop().unwrap();
    a.stop().unwrap();
}

#[test]
fn readiness_follows_remote_workers_in_both_join_directions() {
    use robot_bus::{Node, NodeOptions};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn node(name: &str, broker: &RobotBusBroker) -> Node {
        Node::with_options(
            name,
            NodeOptions {
                message_xsub: Some(broker.message.xsub_bind.clone()),
                message_xpub: Some(broker.message.xpub_bind.clone()),
                service_frontend: Some(broker.service.frontend_bind.clone()),
                service_backend: Some(broker.service.backend_bind.clone()),
                action_frontend: Some(broker.action.frontend_bind.clone()),
                action_backend: Some(broker.action.backend_bind.clone()),
                ..NodeOptions::tcp()
            },
        )
    }

    let _guard = lock_brokers();
    let hub = RobotBusBroker::start(ephemeral_robot_bus_config()).unwrap();
    let mut config = ephemeral_robot_bus_config();
    config.auto_peers.push(hub.api_url());
    let leaf = RobotBusBroker::start(config).unwrap();
    for (provider, consumer, name) in [(&hub, &leaf, "/hub"), (&leaf, &hub, "/leaf")] {
        let mut server = node("provider", provider);
        server
            .create_service_raw(name, Arc::new(|b| b.to_vec()), None)
            .unwrap();
        server
            .create_action_server_raw(name, Arc::new(|b, _| b.to_vec()), None)
            .unwrap();
        server.start().unwrap();
        let mut client = node("consumer", consumer);
        let svc = client.create_client_raw(name).unwrap();
        let act = client.create_action_client_raw(name).unwrap();
        let timeout = Duration::from_secs(6);
        assert!(
            svc.wait_for_service(Some(timeout)),
            "{name} service never ready"
        );
        assert!(
            act.wait_for_action_server(Some(timeout)),
            "{name} action never ready"
        );
        server.shutdown().unwrap();
        let deadline = Instant::now() + timeout;
        while svc.service_is_ready() || act.action_server_is_ready() {
            assert!(
                Instant::now() < deadline,
                "{name} still ready after shutdown"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    leaf.stop().unwrap();
    hub.stop().unwrap();
}

#[test]
fn rejects_comma_in_embedded_broker_id() {
    let mut config = ephemeral_robot_bus_config();
    config.message.broker_id = "rack,a".into();
    let err = RobotBusBroker::start(config)
        .err()
        .expect("invalid broker id");
    assert!(err.to_string().contains("comma"), "{err}");
}
