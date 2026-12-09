//! Cross-language conformance scenarios (`tests/ros2_bridge_conformance`), Rust runner for
//! the suites that need no ROS. The route-validation suite runs in `robot-bus-ros2`.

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
