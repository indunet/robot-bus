//! ROS 2 bridge integration tests.
//!
//! Diagnostics link the bridge crate. The lazy-subscribe and service smoke
//! modules host an in-process broker (WebSocket + console API).

#[path = "../../../robot-bus/tests/common/mod.rs"]
mod common;

mod ros2_bridge_diagnostics;
mod ros2_bridge_lazy;
mod ros2_bridge_service_smoke;
