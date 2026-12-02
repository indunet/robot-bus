//! Build-time validation of the configured routes.
//!
//! `.add()` only records a route; everything that depends on the *whole* route list
//! (duplicates, direction conflicts) is checked here, once, and reported together.

use std::collections::{HashMap, HashSet};

use robot_bus::errors::{BusError, Result};

use super::config::Ros2BridgeBuilder;
use crate::mapper::Direction;

impl Ros2BridgeBuilder {
    pub(crate) fn validate(&self) -> Result<()> {
        let problems = self.problems();
        if problems.is_empty() {
            return Ok(());
        }
        Err(BusError::Protocol(format!(
            "invalid ros2 bridge configuration:\n  - {}",
            problems.join("\n  - ")
        )))
    }

    pub(crate) fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.routes.is_empty() && self.services.is_empty() && self.actions.is_empty() {
            problems
                .push("Ros2Bridge requires at least one topic route, service, or action".into());
        }

        // Topics. Each bus topic is fed by at most one ROS topic and used in one
        // direction only; the same goes for a ROS topic. Mixed directions would make the
        // bridge re-publish its own output forever.
        let mut seen = HashSet::new();
        let mut bus_dirs: HashMap<&str, Direction> = HashMap::new();
        let mut ros_dirs: HashMap<&str, Direction> = HashMap::new();
        let mut bus_sources: HashMap<&str, &str> = HashMap::new();
        for r in &self.routes {
            if !seen.insert((r.ros_topic.as_str(), r.bus_topic.as_str(), r.direction)) {
                problems.push(format!(
                    "topic route {} {} ↔ {} is added twice",
                    r.direction.console_label(),
                    r.ros_topic,
                    r.bus_topic
                ));
            }
            if let Some(prev) = bus_dirs.insert(r.bus_topic.as_str(), r.direction) {
                if prev != r.direction {
                    problems.push(format!(
                        "bus topic '{}' is bridged in both directions (feedback loop)",
                        r.bus_topic
                    ));
                }
            }
            if let Some(prev) = ros_dirs.insert(r.ros_topic.as_str(), r.direction) {
                if prev != r.direction {
                    problems.push(format!(
                        "ROS topic '{}' is bridged in both directions (feedback loop)",
                        r.ros_topic
                    ));
                }
            }
            if r.direction == Direction::Ros2ToBus {
                if let Some(other) = bus_sources.insert(r.bus_topic.as_str(), r.ros_topic.as_str())
                {
                    if other != r.ros_topic {
                        problems.push(format!(
                            "bus topic '{}' is fed by two ROS topics ('{}' and '{}')",
                            r.bus_topic, other, r.ros_topic
                        ));
                    }
                }
            }
            if r.lazy && r.direction != Direction::Ros2ToBus {
                problems.push(format!(
                    "topic route {}: .lazy() is only valid for ROS→bus",
                    r.bus_topic
                ));
            }
        }

        // Services / actions: whichever side the bridge *serves* must be unique,
        // because two servers cannot share one name.
        let mut served = HashSet::new();
        for s in &self.services {
            let (side, name) = match s.direction {
                Direction::Ros2ToBus => ("ROS", s.ros_service.as_str()),
                Direction::BusToRos2 => ("bus", s.bus_service.as_str()),
            };
            if !served.insert(("service", side, name)) {
                problems.push(format!("{side} service '{name}' is served by two routes"));
            }
        }
        for a in &self.actions {
            let (side, name) = match a.direction {
                Direction::Ros2ToBus => ("ROS", a.ros_action.as_str()),
                Direction::BusToRos2 => ("bus", a.bus_action.as_str()),
            };
            if !served.insert(("action", side, name)) {
                problems.push(format!("{side} action '{name}' is served by two routes"));
            }
        }
        problems
    }
}
