//! The same API assertions run for headless and embedded-console builds.
//!
//! This lives in the broker crate because the assertions depend on which broker
//! features are compiled in (`console`, `demo-tank`, `ws`); the `robot-bus` facade
//! always enables all of them.
#![cfg(feature = "console-api")]

use robot_bus_broker::broker::action_bus::ActionBusConfig;
use robot_bus_broker::broker::message_bus::BusConfig;
use robot_bus_broker::broker::service_bus::ServiceBusConfig;
use robot_bus_broker::{ConsoleBrokerConfig, DiscoveryConfig, RobotBusConfig};

mod common {
    use super::*;

    pub fn lock_brokers() {}

    pub fn ephemeral_robot_bus_config() -> RobotBusConfig {
        RobotBusConfig {
            message: BusConfig {
                xsub_bind: "tcp://127.0.0.1:0".into(),
                xpub_bind: "tcp://127.0.0.1:0".into(),
                bind_all_transports: false,
                ..BusConfig::default()
            },
            service: ServiceBusConfig {
                frontend_bind: "tcp://127.0.0.1:0".into(),
                backend_bind: "tcp://127.0.0.1:0".into(),
                bind_all_transports: false,
                ..ServiceBusConfig::default()
            },
            action: ActionBusConfig {
                frontend_bind: "tcp://127.0.0.1:0".into(),
                backend_bind: "tcp://127.0.0.1:0".into(),
                bind_all_transports: false,
                ..ActionBusConfig::default()
            },
            #[cfg(feature = "ws")]
            ws: robot_bus_broker::WsConfig {
                listen: "127.0.0.1:0".parse().expect("ws listen"),
                cors_origins: Vec::new(),
            },
            auto_peers: Vec::new(),
            discovery: DiscoveryConfig {
                enabled: false,
                ..DiscoveryConfig::default()
            },
            console: ConsoleBrokerConfig {
                enabled: false,
                tank_enabled: false,
                docs_enabled: true,
                listen: "127.0.0.1:0".parse().expect("console listen"),
                cors_origins: vec![],
            },
        }
    }
}
#[test]
fn monitoring_works_without_assets_and_demo_flag_matches_build() {
    common::lock_brokers();
    let mut config = common::ephemeral_robot_bus_config();
    config.console.enabled = true;
    // Even an explicitly enabled runtime flag cannot resurrect omitted code.
    config.console.tank_enabled = true;
    let broker = robot_bus_broker::RobotBusBroker::start(config).unwrap();
    let base = format!("http://{}", broker.console_listen().unwrap());
    let status: serde_json::Value = ureq::get(&format!("{base}/api/v1/status"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert!(status.is_object());
    let flags: serde_json::Value = ureq::get(&format!("{base}/api/v1/console"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(flags["tankEnabled"], cfg!(feature = "demo-tank"));
    let discovery: serde_json::Value = ureq::get(&format!("{base}/api/v1/discover"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(discovery["brokerId"], broker.discover.broker_id);
    assert!(discovery["messageXpubPort"].as_u64().unwrap() > 0);
    assert!(discovery.get("consoleUrl").is_none());
    let root = ureq::get(&base).call();
    #[cfg(feature = "console")]
    assert!(root.unwrap().into_string().unwrap().contains("<html"));
    #[cfg(not(feature = "console"))]
    assert!(matches!(root, Err(ureq::Error::Status(404, _))));
    #[cfg(not(feature = "demo-tank"))]
    assert!(matches!(
        ureq::post(&format!("{base}/api/v1/tank/session")).call(),
        Err(ureq::Error::Status(403, _))
    ));
    broker.stop().unwrap();
}

#[cfg(not(feature = "ws"))]
#[test]
fn monitoring_only_accepts_api_listen_and_cors_flags() {
    let args = [
        "--api-listen",
        "127.0.0.1:0",
        "--cors-origin",
        "http://localhost:3020",
    ]
    .map(str::to_string);
    let config = robot_bus_broker::broker::parse_robot_bus_config(&args)
        .unwrap()
        .unwrap();
    assert_eq!(config.console.listen.to_string(), "127.0.0.1:0");
    assert_eq!(config.console.cors_origins, ["http://localhost:3020"]);
}
