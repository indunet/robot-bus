//! Generic ROS↔bus wiring driven by [`TypedServiceMapper`] / [`TypedActionMapper`].

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::mpsc;
use std::task::{Context, Poll};
use std::thread;
use std::time::Duration;

use rclrs::{BeginAcceptedGoal, GoalClient, IntoActionClientOptions, IntoActionServerOptions};
use rosidl_runtime_rs::{Action as ActionIdl, Service as ServiceIdl};

use crate::block::{block_on_until, current_thread_waker};
use crate::client_pool::ClientPool;
use crate::deadline::Deadline;
use crate::drop_stats::RouteHealth;
use crate::mapper::{
    ActionWireContext, Direction, RosProfileBase, RosQos, ServiceWireContext, TopicWireContext,
    TypedActionMapper, TypedServiceMapper, TypedTopicMapper, decode_proto, encode_proto,
    ros_qos_profile, ros_topic_options,
};
use robot_bus::ActionKind;
use robot_bus::action_bus::ActionMessage;
use robot_bus::errors::{BusError, Result, rpc_error_body};
use robot_bus::runtime::{
    ActionGoalHandler, MessageCallback, QosProfile, RawActionFeedbackCallback, ServiceHandler,
    TopicPublisherRaw,
};
use robot_bus::runtime::{CallbackGroup, WorkerPool};

/// Typed ROS→bus subscription: `create_subscription<Ros>` then convert + publish.
pub fn create_typed_ros2_to_bus_sub<M>(
    mapper: &M,
    ros_node: &rclrs::Node,
    bus_pub: TopicPublisherRaw,
    ros_topic: &str,
    qos: RosQos,
    route_health: Arc<RouteHealth>,
) -> Result<Box<dyn Any + Send + Sync>>
where
    M: TypedTopicMapper,
{
    use prost::Message as _;

    let mapper = mapper.clone();
    let topic = ros_topic.to_string();
    let opts = ros_topic_options(ros_topic, qos);
    let topic_cb = topic.clone();
    let sub = ros_node
        .create_subscription(opts, move |msg: M::Ros| {
            route_health.record_rx();
            let payload = match mapper.ros_to_bus(msg) {
                Ok(bus) => bus.encode_to_vec(),
                Err(e) => {
                    route_health.record_convert_fail();
                    if route_health.should_log_warn() {
                        log::warn!("ros→bus {topic_cb} convert: {e}");
                    }
                    return;
                }
            };
            if let Err(e) = bus_pub.publish(&payload) {
                route_health.record_publish_fail();
                if route_health.should_log_warn() {
                    log::warn!("ros→bus {topic_cb} publish: {e}");
                }
            } else {
                route_health.record_tx();
            }
        })
        .map_err(|e| BusError::Protocol(format!("ros typed subscription {topic}: {e}")))?;
    Ok(Box::new(sub))
}

/// Typed bus→ROS: `create_publisher<Ros>` plus a bus raw subscription.
pub fn attach_typed_bus_to_ros<M>(mapper: &M, ctx: TopicWireContext<'_>) -> Result<()>
where
    M: TypedTopicMapper,
{
    let mapper = mapper.clone();
    let topic = ctx.ros_topic.to_string();
    let opts = ros_topic_options(ctx.ros_topic, ctx.ros_qos);
    let ros_pub = ctx
        .ros_node
        .create_publisher::<M::Ros>(opts)
        .map_err(|e| BusError::Protocol(format!("ros typed publisher {topic}: {e}")))?;
    let ros_pub_cb = ros_pub.clone();
    ctx.ros_entities.push(Box::new(ros_pub));
    let route_health = Arc::clone(&ctx.route_health);
    let cb: MessageCallback = Arc::new(move |payload| {
        use prost::Message as _;
        route_health.record_rx();
        let bus = match M::Bus::decode(payload) {
            Ok(b) => b,
            Err(e) => {
                route_health.record_decode_fail();
                if route_health.should_log_warn() {
                    log::warn!("bus→ros {topic} decode: {e}");
                }
                return;
            }
        };
        match mapper.bus_to_ros(bus) {
            Ok(ros_msg) => {
                if let Err(e) = ros_pub_cb.publish(ros_msg) {
                    route_health.record_publish_fail();
                    if route_health.should_log_warn() {
                        log::warn!("bus→ros {topic} publish: {e}");
                    }
                } else {
                    route_health.record_tx();
                }
            }
            Err(e) => {
                route_health.record_convert_fail();
                if route_health.should_log_warn() {
                    log::warn!("bus→ros {topic} convert: {e}");
                }
            }
        }
    });
    ctx.bus_node.create_subscription_raw_with_qos(
        ctx.bus_topic,
        QosProfile::keep_last(ctx.bus_qos.hwm()),
        cb,
        None,
    )?;
    Ok(())
}

/// Wait until the ROS service is reachable. The common case (already up) returns on the
/// first check; otherwise back off 2ms -> 100ms instead of hammering the graph.
fn wait_service_ready(client_ready: impl Fn() -> bool, deadline: Deadline) -> Result<()> {
    let mut pause = Duration::from_millis(2);
    loop {
        if client_ready() {
            return Ok(());
        }
        let remaining = deadline
            .remaining()
            .map_err(|_| BusError::Timeout("timed out waiting for ROS service".into()))?;
        thread::sleep(pause.min(remaining));
        pause = (pause * 2).min(Duration::from_millis(100));
    }
}

fn call_ros_service<S: ServiceIdl>(
    client: &rclrs::Client<S>,
    ros_req: S::Request,
    timeout: Duration,
) -> Result<S::Response>
where
    S::Request: Send + 'static,
    S::Response: Send + 'static,
{
    let deadline = Deadline::new(timeout);
    wait_service_ready(|| client.service_is_ready().unwrap_or(false), deadline)?;
    let (tx, rx) = mpsc::sync_channel(1);
    let _promise = client
        .call_then(ros_req, move |resp: S::Response| {
            let _ = tx.send(resp);
        })
        .map_err(|e| BusError::Protocol(format!("ros service call: {e}")))?;
    rx.recv_timeout(deadline.remaining()?)
        .map_err(|_| BusError::Timeout("timed out waiting for ROS service response".into()))
}

/// Wire a service route using only [`TypedServiceMapper`] convert methods.
pub fn wire_typed_service<M>(mapper: &M, ctx: ServiceWireContext<'_>) -> Result<()>
where
    M: TypedServiceMapper,
    <M::Ros as ServiceIdl>::Request: Send + Sync + 'static,
    <M::Ros as ServiceIdl>::Response: Send + Sync + Default + 'static,
{
    let mapper = mapper.clone();
    let health = ctx.route_health;
    let concurrency = ctx.concurrency.max(1);
    match ctx.direction {
        Direction::Ros2ToBus => {
            // One client (socket) per concurrent call; see `ClientPool`.
            let mut clients = Vec::with_capacity(concurrency);
            for _ in 0..concurrency {
                clients.push(ctx.bus_node.create_client_raw_with_qos(
                    ctx.bus_service,
                    QosProfile::keep_last(ctx.bus_qos.hwm()),
                )?);
            }
            let bus_clients = Arc::new(ClientPool::new(clients));
            let timeout = ctx.timeout;
            let ros_service = ctx.ros_service.to_string();
            let pool = WorkerPool::with_queue_capacity(concurrency, 64);
            let srv = ctx
                .ros_node
                .create_async_service::<M::Ros, _>(
                    ros_topic_options(ctx.ros_service, ctx.ros_qos),
                    move |req: <M::Ros as ServiceIdl>::Request| {
                        let ros_service = ros_service.clone();
                        health.rpc_start();
                        let deadline = Deadline::new(timeout);
                        let mapper = mapper.clone();
                        let worker_mapper = mapper.clone();
                        let clients = Arc::clone(&bus_clients);
                        let health = Arc::clone(&health);
                        let (tx, rx) = futures_channel::oneshot::channel();
                        let submitted = pool.try_submit(move || {
                            let result = (|| -> Result<<M::Ros as ServiceIdl>::Response> {
                                let body = encode_proto(&worker_mapper.ros_req_to_bus(&req)?);
                                let client = clients.acquire(deadline)?;
                                let response = client.call(&body, Some(deadline.remaining()?))?;
                                drop(client);
                                worker_mapper
                                    .bus_resp_to_ros(&decode_proto(&response, "service response")?)
                            })();
                            let _ = tx.send(result);
                        });
                        async move {
                            let result = match submitted {
                                Ok(()) => rx.await.unwrap_or_else(|_| {
                                    Err(BusError::Protocol("bridge service worker stopped".into()))
                                }),
                                Err(e) => {
                                    Err(BusError::Protocol(format!("bridge service queue: {e}")))
                                }
                            };
                            health.rpc_finish_with(result.as_ref().err(), false);
                            match result {
                                Ok(response) => response,
                                Err(e) => {
                                    let reply =
                                        mapper.error_response(&format!("bus call failed: {e}"));
                                    if health.should_log_warn() {
                                        match &reply {
                                            Some(_) => log::warn!(
                                                "service {ros_service}: bus call failed: {e}; \
                                                 replied with the mapper's error_response"
                                            ),
                                            None => log::error!(
                                                "service {ros_service}: bus call failed: {e}; \
                                                 no reply sent, the ROS client will time out \
                                                 (implement error_response on the mapper to reply \
                                                 instead)"
                                            ),
                                        }
                                    }
                                    match reply {
                                        Some(response) => response,
                                        None => {
                                            // rclrs sends a response only when this future completes.
                                            // Its basic executor drops pending tasks once there is
                                            // no waker left. pending() does not retain a waker.
                                            std::future::pending().await
                                        }
                                    }
                                }
                            }
                        }
                    },
                )
                .map_err(|e| BusError::Protocol(format!("ros create_async_service: {e}")))?;
            ctx.ros_entities.push(Box::new(srv));
        }
        Direction::BusToRos2 => {
            let client = ctx
                .ros_node
                .create_client::<M::Ros>(ros_topic_options(ctx.ros_service, ctx.ros_qos))
                .map_err(|e| BusError::Protocol(format!("ros create_client: {e}")))?;
            ctx.ros_entities.push(Box::new(Arc::clone(&client)));
            let timeout = ctx.timeout;
            let handler: ServiceHandler = Arc::new(move |body| {
                health.rpc_start();
                let result = (|| {
                    let req = mapper.bus_req_to_ros(&decode_proto(body, "service request")?)?;
                    let response = call_ros_service(&client, req, timeout)?;
                    mapper.ros_resp_to_bus(&response).map(|m| encode_proto(&m))
                })();
                health.rpc_finish(result.as_ref().err());
                result.unwrap_or_else(|e| rpc_error_body(&e))
            });
            // A reentrant group lets up to `concurrency` calls run at once on the RPC node.
            let callback_group = if concurrency > 1 {
                CallbackGroup::reentrant()
            } else {
                CallbackGroup::mutually_exclusive()
            };
            ctx.bus_node.create_service_raw_with_qos(
                ctx.bus_service,
                QosProfile::keep_last(ctx.bus_qos.hwm()),
                handler,
                Some(&callback_group),
            )?;
        }
    }
    Ok(())
}

/// Wire an action route using only [`TypedActionMapper`] convert methods.
pub fn wire_typed_action<M>(mapper: &M, ctx: ActionWireContext<'_>) -> Result<()>
where
    M: TypedActionMapper,
    <M::Ros as ActionIdl>::Goal: Clone + Send + Sync + 'static,
    <M::Ros as ActionIdl>::Feedback: Clone + Send + Sync + 'static,
    <M::Ros as ActionIdl>::Result: Default + Clone + Send + Sync + 'static,
{
    let mapper = mapper.clone();
    let health = ctx.route_health;
    let concurrency = ctx.concurrency.max(1);
    match ctx.direction {
        Direction::Ros2ToBus => {
            let mut clients = Vec::with_capacity(concurrency);
            for _ in 0..concurrency {
                clients.push(ctx.bus_node.create_action_client_raw_with_qos(
                    ctx.bus_action,
                    QosProfile::keep_last(ctx.bus_qos.hwm()),
                )?);
            }
            let bus_clients = Arc::new(ClientPool::new(clients));
            // Goals wait for their bus result on this bounded pool instead of one new OS
            // thread per goal.
            let result_pool = WorkerPool::with_queue_capacity(concurrency, 64);
            let accept_timeout = ctx.accept_timeout;
            let result_timeout = ctx.result_timeout;
            let type_name = mapper.type_name().to_string();
            let srv_qos = ros_qos_profile(RosProfileBase::Services, ctx.ros_qos);
            let fb_qos = ros_qos_profile(RosProfileBase::Topics, ctx.ros_qos);
            let srv = ctx
                .ros_node
                .create_action_server::<M::Ros, _>(
                    IntoActionServerOptions::goal_service_qos(ctx.ros_action, srv_qos)
                        .result_service_qos(srv_qos)
                        .cancel_service_qos(srv_qos)
                        .feedback_topic_qos(fb_qos),
                    move |requested| {
                        let bus_clients = Arc::clone(&bus_clients);
                        let result_pool = result_pool.clone();
                        let mapper = mapper.clone();
                        let health = Arc::clone(&health);
                        health.rpc_start();
                        let accept = Deadline::new(accept_timeout);
                        async move {
                            let goal = (**requested.goal()).clone();
                            let accepted = requested.accept();
                            let executing = match accepted.begin() {
                                BeginAcceptedGoal::Execute(e) => e,
                                BeginAcceptedGoal::Cancel(c) => {
                                    health.rpc_finish(Some(&BusError::Cancelled {
                                        name: "ROS goal".into(),
                                    }));
                                    return c.cancelled_with(Default::default());
                                }
                            };
                            let bus_goal =
                                match mapper.ros_goal_to_bus(&goal).map(|g| encode_proto(&g)) {
                                    Ok(b) => b,
                                    Err(e) => {
                                        log::warn!("ros→bus encode goal failed: {e}");
                                        health.rpc_finish(Some(&e));
                                        return executing.aborted_with(Default::default());
                                    }
                                };
                            let fb_pub = executing.feedback_publisher();
                            let fb_mapper = mapper.clone();
                            let feedback_cb: RawActionFeedbackCallback =
                                Arc::new(move |msg: &ActionMessage| {
                                    if msg.kind != ActionKind::Feedback {
                                        return;
                                    }
                                    match decode_proto(&msg.body, "action feedback")
                                        .and_then(|fb| fb_mapper.bus_feedback_to_ros(&fb))
                                    {
                                        Ok(fb) => {
                                            let _ = fb_pub.publish(fb);
                                        }
                                        Err(e) => log::warn!("ros→bus decode feedback failed: {e}"),
                                    }
                                });
                            let sent = (|| -> Result<_> {
                                let client = bus_clients.acquire(accept)?;
                                // `send_goal`'s timeout is the execution budget: it cancels the
                                // bus goal. `None` leaves a long task running. `wait_result`
                                // below has no second clock; the client thread reports the timeout.
                                client.send_goal(&bus_goal, None, result_timeout, Some(feedback_cb))
                            })();
                            let bus_handle = match sent {
                                Ok(h) => h,
                                Err(e) => {
                                    log::warn!("ros→bus send_goal failed: {e}");
                                    health.rpc_finish(Some(&e));
                                    return executing.aborted_with(Default::default());
                                }
                            };
                            let wait_handle = bus_handle.clone();
                            // rclrs uses its own executor; no Tokio runtime is required.
                            let (tx, wait_fut) = futures_channel::oneshot::channel();
                            if let Err(e) = result_pool.try_submit(move || {
                                let _ = tx.send(wait_handle.wait_result());
                            }) {
                                let err = BusError::Protocol(format!("bridge action queue: {e}"));
                                health.rpc_finish(Some(&err));
                                let _ = bus_handle.cancel();
                                return executing.aborted_with(Default::default());
                            }
                            match executing.unless_cancel_requested(wait_fut).await {
                                Ok(Ok(Ok(result_msg))) => {
                                    match decode_proto(&result_msg.body, "action result")
                                        .and_then(|r| mapper.bus_result_to_ros(&r))
                                    {
                                        Ok(result) => {
                                            health.rpc_finish(None);
                                            executing.succeeded_with(result)
                                        }
                                        Err(e) => {
                                            log::warn!("ros→bus decode result failed: {e}");
                                            health.rpc_finish(Some(&e));
                                            executing.aborted_with(Default::default())
                                        }
                                    }
                                }
                                Ok(Ok(Err(e))) => {
                                    log::warn!("ros→bus action goal failed: {e}");
                                    health.rpc_finish(Some(&e));
                                    if matches!(e, BusError::Cancelled { .. }) {
                                        executing
                                            .begin_cancelling()
                                            .cancelled_with(Default::default())
                                    } else {
                                        executing.aborted_with(Default::default())
                                    }
                                }
                                Ok(Err(e)) => {
                                    log::warn!("ros→bus action join failed: {e}");
                                    health.rpc_finish(Some(&BusError::Protocol(e.to_string())));
                                    executing.aborted_with(Default::default())
                                }
                                Err(()) => {
                                    health.rpc_finish(Some(&BusError::Cancelled {
                                        name: "ROS goal".into(),
                                    }));
                                    let _ = bus_handle.cancel();
                                    executing
                                        .begin_cancelling()
                                        .cancelled_with(Default::default())
                                }
                            }
                        }
                    },
                )
                .map_err(|e| {
                    BusError::Protocol(format!("ros create_action_server {type_name}: {e}"))
                })?;
            ctx.ros_entities.push(Box::new(srv));
        }
        Direction::BusToRos2 => {
            let type_name = mapper.type_name().to_string();
            let srv_qos = ros_qos_profile(RosProfileBase::Services, ctx.ros_qos);
            let fb_qos = ros_qos_profile(RosProfileBase::Topics, ctx.ros_qos);
            let ros_client = ctx
                .ros_node
                .create_action_client::<M::Ros>(
                    IntoActionClientOptions::goal_service_qos(ctx.ros_action, srv_qos)
                        .result_service_qos(srv_qos)
                        .cancel_service_qos(srv_qos)
                        .feedback_topic_qos(fb_qos),
                )
                .map_err(|e| {
                    BusError::Protocol(format!("ros create_action_client {type_name}: {e}"))
                })?;
            ctx.ros_entities.push(Box::new(Arc::clone(&ros_client)));
            let accept_timeout = ctx.accept_timeout;
            let result_timeout = ctx.result_timeout;
            let commands = Arc::clone(ctx.ros_node.commands());
            let handler: ActionGoalHandler = Arc::new(move |body, ctx| {
                health.rpc_start();
                let result = decode_proto(body, "action goal")
                    .and_then(|goal| mapper.bus_goal_to_ros(&goal))
                    .and_then(|goal| {
                        call_ros_action_mapped_live(
                            &ros_client,
                            &commands,
                            &mapper,
                            goal,
                            accept_timeout,
                            result_timeout,
                            ctx,
                        )
                    });
                health.rpc_finish(result.as_ref().err());
                result.unwrap_or_else(|e| rpc_error_body(&e))
            });
            let _ = ctx.bus_node.create_action_server_raw_with_qos(
                ctx.bus_action,
                QosProfile::keep_last(ctx.bus_qos.hwm()),
                handler,
                None,
            )?;
        }
    }
    Ok(())
}

/// How often a bridged action goal re-checks the bus-side cancel flag and ROS feedback.
/// Results and goal acceptance are wake-driven; only these two sources have no waker.
const ACTION_POLL: Duration = Duration::from_millis(20);

fn wait_ros_action_server<A: ActionIdl>(
    client: &rclrs::ActionClient<A>,
    deadline: Deadline,
    ctx: &robot_bus::runtime::ActionGoalContext,
) -> Result<()> {
    loop {
        if ctx.cancel_requested() {
            return Err(BusError::Cancelled {
                name: "ROS action".into(),
            });
        }
        match client.server_is_available() {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(e) => {
                return Err(BusError::Protocol(format!(
                    "ros action server availability: {e}"
                )));
            }
        }
        let remaining = deadline
            .remaining()
            .map_err(|_| BusError::Timeout("timed out waiting for ROS action server".into()))?;
        thread::park_timeout(remaining.min(ACTION_POLL));
    }
}

fn call_ros_action_mapped_live<M: TypedActionMapper>(
    client: &rclrs::ActionClient<M::Ros>,
    commands: &rclrs::ExecutorCommands,
    mapper: &M,
    ros_goal: <M::Ros as ActionIdl>::Goal,
    accept_timeout: Duration,
    result_timeout: Option<Duration>,
    ctx: &robot_bus::runtime::ActionGoalContext,
) -> Result<Vec<u8>>
where
    <M::Ros as ActionIdl>::Goal: Clone + Send + Sync + 'static,
    <M::Ros as ActionIdl>::Feedback: Clone + Send + Sync + 'static,
    <M::Ros as ActionIdl>::Result: Clone + Send + Sync + 'static,
{
    // One deadline for "server is up" and "goal was accepted". The result wait
    // starts its own clock afterwards, and that clock is optional.
    let accept = Deadline::new(accept_timeout);
    wait_ros_action_server(client, accept, ctx)?;
    accept.remaining()?;
    let mut requested = client
        .try_request_goal(ros_goal)
        .map_err(|e| BusError::Protocol(format!("ros action request_goal: {e}")))?;
    let goal_client =
        match block_on_until(&mut requested, accept, "ROS action goal acceptance", || {
            ctx.cancel_requested()
        }) {
            Ok(Some(gc)) => gc,
            Err(error) => {
                // Dropping RequestedGoalClient would discard a late acceptance.
                // The existing executor can finish cleanup without blocking this worker.
                drop(commands.run(async move {
                    if let Some(goal) = requested.await
                        && let Err(err) = goal.cancellation.try_cancel()
                    {
                        log::warn!("cancel late ROS action goal: {err}");
                    }
                }));
                return Err(error);
            }
            Ok(None) => {
                return Err(BusError::ActionRejected(
                    "ROS action server rejected goal".into(),
                ));
            }
        };
    let GoalClient {
        mut feedback,
        result,
        cancellation,
        ..
    } = goal_client;
    let mut result_fut = result;
    let mut cancel_fut = None;
    let mut cancel_sent = false;
    let result_deadline = result_timeout.map(Deadline::new);
    let waker = current_thread_waker();
    let mut cx = Context::from_waker(&waker);
    loop {
        if ctx.cancel_requested() && !cancel_sent {
            cancel_fut = Some(
                cancellation
                    .try_cancel()
                    .map_err(|e| BusError::Protocol(format!("cancel ROS action: {e}")))?,
            );
            cancel_sent = true;
        }
        if let Some(fut) = cancel_fut.as_mut() {
            if Pin::new(fut).poll(&mut cx).is_ready() {
                cancel_fut = None;
            }
        }
        while let Ok(fb) = feedback.try_recv() {
            let bus_fb = encode_proto(&mapper.ros_feedback_to_bus(&fb)?);
            ctx.publish_feedback(&bus_fb);
        }
        match Pin::new(&mut result_fut).poll(&mut cx) {
            Poll::Ready((status, res)) => {
                check_action_status(status)?;
                return mapper.ros_result_to_bus(&res).map(|m| encode_proto(&m));
            }
            Poll::Pending => {
                let slice = match result_deadline {
                    None => ACTION_POLL,
                    Some(deadline) => match deadline.remaining() {
                        Ok(remaining) => remaining.min(ACTION_POLL),
                        Err(_) => {
                            if !cancel_sent {
                                if let Err(err) = cancellation.try_cancel() {
                                    log::warn!("cancel timed out ROS action: {err}");
                                }
                            }
                            return Err(BusError::Timeout(
                                "timed out waiting for ROS action result".into(),
                            ));
                        }
                    },
                };
                thread::park_timeout(slice);
            }
        }
    }
}

fn check_action_status(status: rclrs::GoalStatusCode) -> Result<()> {
    use rclrs::GoalStatusCode;
    match status {
        GoalStatusCode::Succeeded => Ok(()),
        GoalStatusCode::Cancelled => Err(BusError::Cancelled {
            name: "ROS action".into(),
        }),
        GoalStatusCode::Aborted => Err(BusError::ActionAborted("ROS action".into())),
        other => Err(BusError::Protocol(format!(
            "unexpected ROS action status: {other:?}"
        ))),
    }
}
