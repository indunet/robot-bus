use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::drop_stats::DropStatsSnapshot;
use crate::lazy_subscribe::{
    DemandTracker, LAZY_UNSUBSCRIBE_DELAY, LazyHold, hold_lazy_subscription,
    should_enable_ros_subscription,
};
use crate::observe::{self, ConsoleRoute, SNAPSHOT_INTERVAL};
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
    pub(super) demand: DemandTracker,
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
        let now = Instant::now();
        if let Some(started) = self.first_spin_at {
            self.demand.note_started(started);
        }
        self.demand.tick(now);
        self.apply_lazy_routes(now);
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

    fn publish_observe(&mut self) {
        let now = Instant::now();
        if self
            .last_snapshot_at
            .is_some_and(|t| now.duration_since(t) < SNAPSHOT_INTERVAL)
        {
            return;
        }
        self.last_snapshot_at = Some(now);
        let payload = observe::encode_snapshot(
            &self.bridge_id,
            &self.bridge_name,
            &self.console_routes,
            |r| self.route_enabled(r),
        );
        if let Err(err) = self.bridges_pub.publish(&payload) {
            log::warn!("ros2_bridge snapshot publish: {err}");
        }
        for route in &self.console_routes {
            if !route.watch_idle {
                continue;
            }
            let enabled = self.route_enabled(route);
            if route.health.take_idle_event(enabled) {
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
        let now = Instant::now();
        while let Ok(event) = self.demand_rx.try_recv() {
            match event {
                DemandEvent::Count {
                    instance,
                    topic,
                    subscribers,
                    revision,
                } => self
                    .demand
                    .apply_count(topic, subscribers, revision, now, instance),
                DemandEvent::Snapshot {
                    counts,
                    revision,
                    instance,
                    filters,
                } => self
                    .demand
                    .apply_snapshot(counts, revision, now, instance, filters),
            }
        }
    }

    fn apply_lazy_routes(&mut self, now: Instant) {
        let console_live = self.demand.console_live();
        let topics: Vec<String> = self.lazy_routes.keys().cloned().collect();
        let mut holds = Vec::with_capacity(topics.len());
        for topic in topics {
            let n = self.demand.subscribers(&topic);
            let want = should_enable_ros_subscription(true, console_live, n);
            let Some(route) = self.lazy_routes.get(&topic) else {
                continue;
            };
            let hold = hold_lazy_subscription(
                want,
                route.sub.is_some(),
                route.zero_since,
                now,
                LAZY_UNSUBSCRIBE_DELAY,
            );
            holds.push((topic, hold));
        }
        let ros_node = self.ros_node.clone();
        for (topic, hold) in holds {
            match hold {
                LazyHold::Off => {
                    if let Some(route) = self.lazy_routes.get_mut(&topic) {
                        route.zero_since = None;
                        route.sub = None;
                    }
                }
                LazyHold::On { zero_since } => {
                    let needs_create = self
                        .lazy_routes
                        .get(&topic)
                        .is_some_and(|route| route.sub.is_none());
                    let bus_pub = if needs_create {
                        self.bus_pubs.get(&topic).cloned()
                    } else {
                        None
                    };
                    let Some(route) = self.lazy_routes.get_mut(&topic) else {
                        continue;
                    };
                    route.zero_since = zero_since;
                    if route.sub.is_some() {
                        continue;
                    }
                    let Some(bus_pub) = bus_pub else {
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
                        Ok(sub) => {
                            route.create_failed = false;
                            route.sub = Some(sub);
                        }
                        Err(err) => {
                            if !route.create_failed {
                                log::warn!("lazy ros2 subscribe {topic}: {err}");
                                route.create_failed = true;
                            }
                        }
                    }
                }
            }
        }
    }
}
