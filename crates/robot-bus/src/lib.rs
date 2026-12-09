//! ZeroMQ message bus: participant SDK (`Node`, executors, topic / service / action
//! clients) plus the broker, WebSocket server, embedded console, and tank demo.
//!
//! This crate is a facade: the SDK lives in `robot-bus-core` and the broker in
//! `robot-bus-broker`, and everything is re-exported here under the original paths
//! (`robot_bus::Node`, `robot_bus::RobotBusBroker`, `robot_bus::broker::...`).
//!
//! The ROS 2 bridge lives in the separate `robot-bus-ros2` crate.

pub use robot_bus_broker::*;
pub use robot_bus_core::*;
