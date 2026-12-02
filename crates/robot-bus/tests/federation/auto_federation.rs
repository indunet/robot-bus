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
