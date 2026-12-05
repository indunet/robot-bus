use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use rclrs::{Context as RosContext, CreateBasicExecutor, SpinOptions};

use crate::drop_stats::RouteHealth;
use crate::lazy_subscribe::DemandTracker;
use crate::mapper::{ActionMapper, BusQos, Direction, RosQos, ServiceMapper, TopicMapper};
use crate::observe::{self, ConsoleRoute};
use robot_bus::discovery::DiscoverOpts;
use robot_bus::errors::{BusError, Result};
use robot_bus::runtime::{MultiThreadedExecutor, Node, NodeOptions, QosProfile};
use robot_bus::{Context, console_topics};

use super::bridge::Ros2Bridge;
use super::specs::{ActionRouteSpec, LazyRos2ToBus, RouteSpec, ServiceRouteSpec};
use super::wire::{subscribe_demand, wire_action_route, wire_route, wire_service_route};

/// Which ROS context the bridge runs in.
pub enum RosContextPolicy {
    /// The bridge creates its own context from the environment (default).
    Owned,
    /// Reuse a context the application already created (several nodes, one `rclrs`
    /// context, one shutdown).
    Shared(RosContext),
}

/// Fluent builder: `Ros2Bridge::new(...).from_ros(...).to_bus(...).mapper(...).add()`.
pub struct Ros2BridgeBuilder {
    name: String,
    bus_options: NodeOptions,
    bus_context: Option<Context>,
    discover: Option<DiscoverOpts>,
    ros_context: RosContextPolicy,
    pub(crate) routes: Vec<RouteSpec>,
    pub(crate) services: Vec<ServiceRouteSpec>,
    pub(crate) actions: Vec<ActionRouteSpec>,
}

impl Ros2Bridge {
    pub fn new(name: impl Into<String>) -> Ros2BridgeBuilder {
        Ros2BridgeBuilder {
            name: name.into(),
            bus_options: NodeOptions::tcp(),
            bus_context: None,
            discover: None,
            ros_context: RosContextPolicy::Owned,
            routes: Vec::new(),
            services: Vec::new(),
            actions: Vec::new(),
        }
    }
}

impl Ros2BridgeBuilder {
    pub fn bus_tcp(mut self, host: impl Into<String>) -> Self {
        self.bus_options = NodeOptions::tcp_at(host);
        self.discover = None;
        self
    }

    pub fn bus_ipc(mut self) -> Self {
        self.bus_options = NodeOptions::ipc();
        self.discover = None;
        self
    }

    pub fn bus_ipc_at(mut self, dir: impl AsRef<str>) -> Self {
        self.bus_options = NodeOptions::ipc_at(dir);
        self.discover = None;
        self
    }

    /// Override bus [`NodeOptions`] (tests / custom binds). Prefer `bus_tcp` /
    /// `bus_discover` for normal use. The last transport call wins.
    pub fn bus_options(mut self, options: NodeOptions) -> Self {
        self.bus_options = options;
        self.discover = None;
        self
    }

    /// Share a Robot Bus context with a broker in the same process.
    ///
    /// Pair this with `bus_options(NodeOptions::inproc())` for the default
    /// inproc prefix, or `NodeOptions::inproc_at(prefix)` for a custom prefix.
    pub fn bus_context(mut self, context: &Context) -> Self {
        self.bus_context = Some(context.clone());
        self
    }

    /// Choose the ROS context ([`RosContextPolicy::Owned`] by default).
    pub fn ros_context(mut self, policy: RosContextPolicy) -> Self {
        self.ros_context = policy;
        self
    }

    /// Discover a broker via its HTTP API and connect over TCP.
    ///
    /// Discovery (a network call) runs in [`build`](Self::build), not here, so this
    /// builder step cannot fail. Use [`DiscoverOpts`] for the timeout / broker id.
    pub fn bus_discover(mut self, opts: DiscoverOpts) -> Self {
        self.discover = Some(opts);
        self
    }

    pub(crate) fn push_route(
        mut self,
        ros_topic: String,
        bus_topic: String,
        mapper: Arc<dyn TopicMapper>,
        type_name: String,
        direction: Direction,
        lazy: bool,
        idle_after: Option<Duration>,
        ros_qos: RosQos,
        bus_qos: BusQos,
    ) -> Self {
        self.routes.push(RouteSpec {
            ros_topic,
            bus_topic,
            mapper,
            type_name,
            direction,
            lazy,
            idle_after,
            ros_qos,
            bus_qos,
        });
        self
    }

    pub(crate) fn push_service(
        mut self,
        ros_service: String,
        bus_service: String,
        mapper: Arc<dyn ServiceMapper>,
        direction: Direction,
        timeout: Duration,
        concurrency: usize,
        ros_qos: RosQos,
        bus_qos: BusQos,
    ) -> Self {
        self.services.push(ServiceRouteSpec {
            ros_service,
            bus_service,
            mapper,
            direction,
            timeout,
            concurrency: concurrency.max(1),
            ros_qos,
            bus_qos,
        });
        self
    }

    pub(crate) fn push_action(
        mut self,
        ros_action: String,
        bus_action: String,
        mapper: Arc<dyn ActionMapper>,
        direction: Direction,
        accept_timeout: Duration,
        result_timeout: Option<Duration>,
        concurrency: usize,
        ros_qos: RosQos,
        bus_qos: BusQos,
    ) -> Self {
        self.actions.push(ActionRouteSpec {
            ros_action,
            bus_action,
            mapper,
            direction,
            accept_timeout,
            result_timeout,
            concurrency: concurrency.max(1),
            ros_qos,
            bus_qos,
        });
        self
    }

    /// Validate the configured routes and start the bridge.
    ///
    /// All configuration checks (empty bridge, duplicate or conflicting routes) happen
    /// here rather than in `.add()`, so a bad route list is reported once, together.
    pub fn build(self) -> Result<Ros2Bridge> {
        self.validate()?;

        let context = match &self.ros_context {
            RosContextPolicy::Owned => RosContext::default_from_env().map_err(|e| {
                BusError::Protocol(format!(
                    "rclrs Context::default_from_env failed ({e}); source ROS 2 first"
                ))
            })?,
            RosContextPolicy::Shared(context) => context.clone(),
        };
        let mut ros_executor = context.create_basic_executor();
        let ros_node = ros_executor
            .create_node(self.name.as_str())
            .map_err(|e| BusError::Protocol(format!("rclrs create_node: {e}")))?;

        let bus_options = match self.discover.clone() {
            Some(opts) => NodeOptions::tcp().discover(opts)?,
            None => self.bus_options.clone(),
        };
        let bus_name = format!("{}_bus", self.name);
        let mut bus_node = match &self.bus_context {
            Some(context) => Node::with_context_options(context, bus_name, bus_options.clone()),
            None => Node::with_options(bus_name, bus_options.clone()),
        };
        // Bus→ROS handlers run here, up to `concurrency` at a time per route.
        let rpc_threads = self
            .services
            .iter()
            .filter(|s| s.direction == Direction::BusToRos2)
            .map(|s| s.concurrency)
            .chain(
                self.actions
                    .iter()
                    .filter(|a| a.direction == Direction::BusToRos2)
                    .map(|a| a.concurrency),
            )
            .sum::<usize>()
            .max(4);
        let rpc_executor = match self.bus_context {
            Some(context) => MultiThreadedExecutor::with_context(context, rpc_threads),
            None => MultiThreadedExecutor::new(rpc_threads),
        };
        let mut rpc_node =
            rpc_executor.create_node_with_options(format!("{}_rpc", self.name), bus_options)?;

        let mut ros_subs = Vec::new();
        let mut bus_pubs = HashMap::new();
        let mut lazy_routes: HashMap<String, LazyRos2ToBus> = HashMap::new();
        let mut eager_bus_topics = HashSet::new();
        let mut ros_entities: Vec<Box<dyn Any + Send + Sync>> = Vec::new();
        let mut console_routes: Vec<ConsoleRoute> = Vec::new();

        for route in &self.routes {
            let health = Arc::new(RouteHealth::new());
            wire_route(
                &ros_node,
                &mut bus_node,
                &mut bus_pubs,
                &mut lazy_routes,
                &mut eager_bus_topics,
                route,
                &mut ros_subs,
                &mut ros_entities,
                Arc::clone(&health),
            )?;
            console_routes.push(ConsoleRoute::topic(
                route.ros_topic.clone(),
                route.bus_topic.clone(),
                route.direction,
                route.type_name.clone(),
                route.ros_qos,
                route.bus_qos,
                route.lazy,
                route.idle_after,
                health,
            ));
        }

        for svc in &self.services {
            let health = Arc::new(RouteHealth::new());
            wire_service_route(
                &ros_node,
                &mut rpc_node,
                svc,
                &mut ros_entities,
                Arc::clone(&health),
            )?;
            console_routes.push(ConsoleRoute::rpc(
                "service",
                svc.ros_service.clone(),
                svc.bus_service.clone(),
                svc.direction,
                svc.mapper.type_name(),
                svc.ros_qos,
                svc.bus_qos,
                health,
            ));
        }

        for act in &self.actions {
            let health = Arc::new(RouteHealth::new());
            wire_action_route(
                &ros_node,
                &mut rpc_node,
                act,
                &mut ros_entities,
                Arc::clone(&health),
            )?;
            console_routes.push(ConsoleRoute::rpc(
                "action",
                act.ros_action.clone(),
                act.bus_action.clone(),
                act.direction,
                act.mapper.type_name(),
                act.ros_qos,
                act.bus_qos,
                health,
            ));
        }

        observe::log_route_table(&self.name, &console_routes);

        let bridges_pub = bus_node
            .create_publisher_raw_with_qos(console_topics::BRIDGES, QosProfile::keep_last(8))?;
        let events_pub = bus_node
            .create_publisher_raw_with_qos(console_topics::EVENTS, QosProfile::keep_last(8))?;
        let bridge_id = uuid::Uuid::new_v4().to_string();
        let bridge_name = self.name.clone();

        let (demand_tx, demand_rx) = mpsc::channel();
        let mut demand_subs = Vec::new();
        if !lazy_routes.is_empty() {
            demand_subs.extend(subscribe_demand(&mut bus_node, demand_tx)?);
        }

        let ros_commands = Arc::clone(ros_executor.commands());
        let executor_error = Arc::new(Mutex::new(None));
        let thread_error = Arc::clone(&executor_error);
        let ros_spin = thread::Builder::new()
            .name("ros2_bridge_spin".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ros_executor.spin(SpinOptions::default())
                }));
                let message = match outcome {
                    Ok(errors) => format!("ROS executor stopped: {errors:?}"),
                    Err(_) => "ROS executor panicked".to_string(),
                };
                *thread_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
            })
            .map_err(|e| BusError::Protocol(format!("spawn ros2 spin thread: {e}")))?;

        Ok(Ros2Bridge {
            bus_node,
            _rpc_node: rpc_node,
            rpc_executor,
            executor_error,
            ros_node,
            bus_pubs,
            lazy_routes,
            demand_rx,
            demand: DemandTracker::default(),
            first_spin_at: None,
            _demand_subs: demand_subs,
            eager_bus_topics,
            _ros_subs: ros_subs,
            _ros_entities: ros_entities,
            ros_commands,
            _ros_spin: Some(ros_spin),
            bridge_id,
            bridge_name,
            console_routes,
            bridges_pub,
            events_pub,
            last_snapshot_at: None,
            event_seq: 0,
            stop: Arc::new(AtomicBool::new(false)),
        })
    }
}
