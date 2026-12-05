use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::drop_stats::DropStatsSnapshot;
use crate::lazy_subscribe::{CONSOLE_DETECT_TIMEOUT, should_enable_ros_subscription};
use crate::observe::{self, ConsoleRoute, IDLE_GRACE, SNAPSHOT_INTERVAL};
use robot_bus::errors::{BusError, Result};
use robot_bus::runtime::{Node, TopicPublisherRaw};

use super::specs::DemandEvent;
use super::wire::create_ros2_to_bus_sub;

/// Longest single wait inside [`Ros2Bridge::spin_once`] before housekeeping runs again.
const SPIN_SLICE: Duration = Duration::from_millis(10);

/// In-process dual-stack bridge (ROS 2 + robot-bus).
pub struct Ros2Bridge {
    pub(super) bus_node: Node,
    pub(super) _rpc_node: Node,
    pub(super) rpc_executor: robot_bus::runtime::MultiThreadedExecutor,
    pub(super) executor_error: Arc<Mutex<Option<String>>>,
    pub(super) ros_node: rclrs::Node,
    pub(super) bus_pubs: HashMap<String, TopicPublisherRaw>,
    pub(super) lazy_routes: HashMap<String, super::specs::LazyRos2ToBus>,
    pub(super) demand_rx: Receiver<DemandEvent>,
    pub(super) subscriber_counts: HashMap<String, u32>,
    /// `None` until a console snapshot arrives or [`CONSOLE_DETECT_TIMEOUT`] elapses.
    pub(super) console_live: Option<bool>,
    pub(super) first_spin_at: Option<Instant>,
    pub(super) _demand_subs: Vec<robot_bus::runtime::SubscriptionHandle>,
    pub(super) eager_bus_topics: HashSet<String>,
    pub(super) _ros_subs: Vec<Box<dyn Any + Send + Sync>>,
    /// Keeps typed ROS services / clients / action entities alive for the bridge lifetime.
    pub(super) _ros_entities: Vec<Box<dyn Any + Send + Sync>>,
    pub(super) ros_commands: Arc<rclrs::ExecutorCommands>,
    pub(super) _ros_spin: Option<JoinHandle<()>>,
    pub(super) bridge_id: String,
    pub(super) bridge_name: String,
    pub(super) console_routes: Vec<ConsoleRoute>,
    pub(super) bridges_pub: TopicPublisherRaw,
    pub(super) events_pub: TopicPublisherRaw,
    pub(super) last_snapshot_at: Option<Instant>,
    pub(super) event_seq: u64,
    pub(super) stop: Arc<AtomicBool>,
}

impl Drop for Ros2Bridge {
    fn drop(&mut self) {
        let _ = self.rpc_executor.stop();
        self.ros_commands.halt_spinning();
        if let Some(h) = self._ros_spin.take() {
            let _ = h.join();
        }
    }
}

impl Ros2Bridge {
    /// Whether this bridge currently holds a ROS subscription for `bus_topic`.
    ///
    /// Eager ROS2→bus routes are `true` immediately after [`super::Ros2BridgeBuilder::build`].
    /// Lazy routes follow bus subscriber demand (or the no-console fallback).
    pub fn has_ros_subscription(&self, bus_topic: &str) -> bool {
        if let Some(route) = self.lazy_routes.get(bus_topic) {
            route.sub.is_some()
        } else {
            self.eager_bus_topics.contains(bus_topic)
        }
    }

    /// Cumulative topic samples dropped on convert / decode / publish.
    pub fn drop_stats(&self) -> DropStatsSnapshot {
        DropStatsSnapshot::sum(
            self.console_routes
                .iter()
                .filter(|r| r.kind == "topic")
                .map(|r| r.health.as_ref()),
        )
    }

    /// Handle that makes [`Self::spin`] / [`Self::run`] return when set to `true`.
    pub fn stop_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Spin until an error occurs or [`Self::stop_handle`] is set.
    pub fn spin(&mut self) -> Result<()> {
        while !self.stop.load(Ordering::Acquire) {
            self.spin_once_inner(None)?;
        }
        Ok(())
    }

    /// Spin until SIGINT / SIGTERM, an error, or [`Self::stop_handle`]; resources are
    /// released when the bridge is dropped.
    pub fn run(&mut self) -> Result<()> {
        robot_bus::shutdown::install(Arc::clone(&self.stop));
        self.spin()
    }

    /// Wait up to `timeout` for bridge work (or the deadline), then return.
    /// Bus→ROS RPCs are dispatched in the background after the first spin.
    /// Internal housekeeping (lazy routes, console snapshots, idle events) runs on
    /// every [`SPIN_SLICE`] so it stays timely however large `timeout` is.
    pub fn spin_once(&mut self, timeout: Duration) -> Result<()> {
        self.spin_once_inner(Some(timeout))
    }

    fn spin_once_inner(&mut self, timeout: Option<Duration>) -> Result<()> {
        let deadline = timeout.map(|t| Instant::now() + t);
        if self.first_spin_at.is_none() {
            self.check_executor()?;
            // Wait for RPC socket activity independently of the topic and
            // housekeeping loop. ROS→Bus-only bridges have no RPC workers to poll.
            match self.rpc_executor.start() {
                Ok(()) | Err(BusError::NothingRegistered) => {}
                Err(error) => return Err(error),
            }
            self.first_spin_at = Some(Instant::now());
        }
        loop {
            self.check_executor()?;
            let slice = deadline
                .map_or(SPIN_SLICE, |d| d.saturating_duration_since(Instant::now()))
                .min(SPIN_SLICE);
            let worked = match self.bus_node.spin_once(Some(slice)) {
                Ok(worked) => Ok(worked),
                // Publish-only bus node (e.g. ROS→bus routes only): nothing to poll, so
                // wait out the slice instead of returning immediately and spinning hot.
                Err(BusError::NothingRegistered) => {
                    thread::sleep(slice);
                    Ok(false)
                }
                Err(err) => Err(err),
            };
            self.check_executor()?;
            self.housekeeping();
            if matches!(worked, Ok(false)) && deadline.is_some_and(|d| Instant::now() < d) {
                continue;
            }
            return worked.map(|_| ());
        }
    }

    fn housekeeping(&mut self) {
        self.drain_demand();
        if self.console_live.is_none() {
            if let Some(started) = self.first_spin_at {
                if started.elapsed() >= CONSOLE_DETECT_TIMEOUT {
                    self.console_live = Some(false);
                    self.apply_lazy_routes();
                }
            }
        }
        self.publish_observe();
    }

    fn check_executor(&self) -> Result<()> {
        if let Some(error) = self
            .executor_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            log::error!("ros2_bridge: {error}");
            return Err(BusError::Protocol(error.clone()));
        }
        Ok(())
    }

    fn route_enabled(&self, route: &ConsoleRoute) -> bool {
        if !route.lazy {
            return true;
        }
        self.has_ros_subscription(&route.bus_name)
    }

    fn grace_elapsed(&self) -> bool {
        self.first_spin_at
            .is_some_and(|t| t.elapsed() >= IDLE_GRACE)
    }

    fn publish_observe(&mut self) {
        let now = Instant::now();
        if self
            .last_snapshot_at
            .is_some_and(|t| now.duration_since(t) < SNAPSHOT_INTERVAL)
        {
            return;
        }
        self.last_snapshot_at = Some(now);
        let grace = self.grace_elapsed();
        let payload = observe::encode_snapshot(
            &self.bridge_id,
            &self.bridge_name,
            &self.console_routes,
            |r| self.route_enabled(r),
            grace,
        );
        if let Err(err) = self.bridges_pub.publish(&payload) {
            log::warn!("ros2_bridge snapshot publish: {err}");
        }
        for route in &self.console_routes {
            if !route.watch_idle {
                continue;
            }
            let enabled = self.route_enabled(route);
            if route.health.take_idle_event(enabled, grace) {
                self.event_seq += 1;
                let msg = route.idle_message();
                log::warn!("ros2_bridge/{}: {msg}", self.bridge_name);
                let bytes = observe::encode_idle_event(&self.bridge_name, self.event_seq, route);
                if let Err(err) = self.events_pub.publish(&bytes) {
                    log::warn!("ros2_bridge idle event publish: {err}");
                }
            }
        }
    }

    fn drain_demand(&mut self) {
        let mut dirty = false;
        while let Ok(event) = self.demand_rx.try_recv() {
            self.console_live = Some(true);
            dirty = true;
            match event {
                DemandEvent::Count { topic, subscribers } => {
                    self.subscriber_counts.insert(topic, subscribers);
                }
                DemandEvent::Snapshot { counts } => {
                    for (topic, n) in counts {
                        self.subscriber_counts.insert(topic, n);
                    }
                }
            }
        }
        if dirty {
            self.apply_lazy_routes();
        }
    }

    fn apply_lazy_routes(&mut self) {
        let console_live = self.console_live;
        let counts = &self.subscriber_counts;
        let ros_node = self.ros_node.clone();
        let mut to_enable: Vec<String> = Vec::new();
        let mut to_disable: Vec<String> = Vec::new();
        for (bus_topic, route) in &self.lazy_routes {
            let n = counts.get(bus_topic).copied().unwrap_or(0);
            let want = should_enable_ros_subscription(true, console_live, n);
            match (want, route.sub.is_some()) {
                (true, false) => to_enable.push(bus_topic.clone()),
                (false, true) => to_disable.push(bus_topic.clone()),
                _ => {}
            }
        }
        for topic in to_disable {
            if let Some(route) = self.lazy_routes.get_mut(&topic) {
                route.sub = None;
            }
        }
        for topic in to_enable {
            let Some(bus_pub) = self.bus_pubs.get(&topic).cloned() else {
                continue;
            };
            let Some(route) = self.lazy_routes.get_mut(&topic) else {
                continue;
            };
            match create_ros2_to_bus_sub(
                &ros_node,
                bus_pub,
                &route.mapper,
                &route.ros_topic,
                route.ros_qos,
                Arc::clone(&route.health),
            ) {
                Ok(sub) => route.sub = Some(sub),
                Err(err) => log::warn!("lazy ros2 subscribe {topic}: {err}"),
            }
        }
    }
}
