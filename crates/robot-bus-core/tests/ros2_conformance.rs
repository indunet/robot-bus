//! Cross-language conformance scenarios (`tests/ros2_bridge_conformance`), Rust runner for
//! the suites that need no ROS. The route-validation suite runs in `robot-bus-ros2`.

// The bridge normally imports these same SDK modules through the facade.
extern crate robot_bus_core as robot_bus;

use robot_bus_core::errors::{BusError, rpc_error_body};
use serde_yaml::Value;

fn load(suite: &str) -> Vec<Value> {
    let path = format!(
        "{}/../../tests/ros2_bridge_conformance/scenarios/{suite}.yaml",
        env!("CARGO_MANIFEST_DIR")
    );
    let doc: Value = serde_yaml::from_str(&std::fs::read_to_string(&path).expect(&path))
        .unwrap_or_else(|e| panic!("{path}: {e}"));
    assert_eq!(doc["suite"].as_str(), Some(suite));
    doc["cases"].as_sequence().expect("cases").clone()
}

/// The error the bridge reports for a `status` string from the scenario files.
fn error_for(status: &str, message: &str) -> BusError {
    let message = message.to_owned();
    match status {
        "timeout" => BusError::Timeout(message),
        "cancelled" => BusError::Cancelled { name: message },
        "rejected" => BusError::ActionRejected(message),
        "aborted" => BusError::ActionAborted(message),
        // `failed` and every unknown status travel as RPC_FAILED.
        _ => BusError::Protocol(message),
    }
}

#[test]
fn rpc_error_body_matches_scenarios() {
    for case in load("rpc_error_body") {
        let name = case["name"].as_str().unwrap();
        let expected = case["body"].as_str().unwrap().replace("\\0", "\0");
        let got = rpc_error_body(&error_for(
            case["status"].as_str().unwrap(),
            case["message"].as_str().unwrap(),
        ));
        assert_eq!(String::from_utf8(got).unwrap(), expected, "case {name}");
    }
}

#[allow(dead_code)]
#[path = "../../robot-bus-ros2/src/constants.rs"]
mod constants;
#[allow(dead_code)]
#[path = "../../robot-bus-ros2/src/lazy_subscribe.rs"]
mod lazy_subscribe;

#[test]
fn demand_matches_scenarios() {
    use std::{collections::HashMap, time::Instant};
    for case in load("demand") {
        let mut tracker = lazy_subscribe::DemandTracker::default();
        let now = Instant::now();
        tracker.apply_snapshot(
            HashMap::from([("/old".into(), 2)]),
            90,
            now,
            "A".into(),
            vec![],
        );
        tracker.apply_snapshot(
            HashMap::new(),
            case["revision"].as_u64().unwrap(),
            now,
            case["instance"].as_str().unwrap().into(),
            vec![case["filter"].as_str().unwrap().into()],
        );
        tracker.apply_count("/old".into(), 3, 89, now, "A".into());
        assert_eq!(
            u64::from(tracker.subscribers(case["topic"].as_str().unwrap())),
            case["expected"].as_u64().unwrap(),
            "case {:?}",
            case["name"]
        );
    }
}
