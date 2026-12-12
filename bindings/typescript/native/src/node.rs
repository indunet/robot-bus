//! Context and Node napi bindings.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use napi::bindgen_prelude::*;
use napi::threadsafe_function::{ErrorStrategy, ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi_derive::napi;
use robot_bus::discovery::DiscoverOpts as RustDiscoverOpts;
use robot_bus::runtime::{
    ActionGoalContext, ActionGoalHandler, Context as RustContext, Node as RustNode,
    NodeOptions as RustNodeOptions, Parameter, QosProfile, ServiceHandler, TimerCallback,
};

use crate::handles::{
    ActionServerHandle, JsCallbackGroup, JsCallbackGroupType, ServiceHandle, ShutdownHandle,
    SubscriptionHandle, TimerHandle,
};
use crate::message::TopicPublisher;
use crate::rpc::{ActionClient, ServiceClient};
use crate::util::{bus_err, node_options, parameter_to_js, parameter_value_from_js};

#[napi(object)]
#[derive(Default)]
pub struct DiscoverNodeOptions {
    pub transport: Option<String>,
    pub api_url: Option<String>,
    pub broker_id: Option<String>,
    pub timeout_secs: Option<f64>,
}

type ConnTsfn = ThreadsafeFunction<(String, String, String), ErrorStrategy::Fatal>;
type MsgTsfn = ThreadsafeFunction<(), ErrorStrategy::Fatal>;
type VoidTsfn = ThreadsafeFunction<(), ErrorStrategy::Fatal>;
type ServiceTsfn = ThreadsafeFunction<Vec<u8>, ErrorStrategy::CalleeHandled>;
type ActionCall = (Vec<u8>, ActionGoalContext, std::sync::mpsc::Sender<Vec<u8>>);
type ActionTsfn = ThreadsafeFunction<ActionCall, ErrorStrategy::Fatal>;
type ActionReturn = Either<Buffer, Promise<Buffer>>;

#[napi]
pub struct JsActionGoalContext {
    inner: ActionGoalContext,
}

#[napi]
impl JsActionGoalContext {
    #[napi]
    pub fn goal_id(&self) -> String {
        self.inner.goal_id().to_string()
    }

    #[napi]
    pub fn cancel_requested(&self) -> bool {
        self.inner.cancel_requested()
    }

    #[napi]
    pub fn publish_feedback(&self, body: Buffer) {
        self.inner.publish_feedback(&body);
    }
}

#[derive(Default)]
struct JsTopicQueue {
    pending: VecDeque<Vec<u8>>,
    scheduled: bool,
    callback: Weak<MsgTsfn>,
}

fn schedule_topic_callback(inbox: &Mutex<JsTopicQueue>, callback: &MsgTsfn) {
    if callback.call((), ThreadsafeFunctionCallMode::NonBlocking) != Status::Ok {
        let mut queue = inbox.lock().unwrap();
        queue.pending.clear();
        queue.scheduled = false;
    }
}

fn topic_qos(depth: Option<i32>, transient_local: Option<bool>) -> Option<QosProfile> {
    let qos = depth.filter(|d| *d > 0).map(QosProfile::keep_last);
    if transient_local == Some(true) {
        Some(qos.unwrap_or_default().transient_local())
    } else {
        qos
    }
}

/// Shared ZeroMQ runtime context (required for same-process inproc).
#[napi]
pub struct Context {
    pub(crate) inner: RustContext,
}

#[napi]
impl Context {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self {
            inner: RustContext::new(),
        }
    }
}

#[napi]
pub struct Node {
    pub(crate) inner: RustNode,
}

#[napi]
impl Node {
    #[napi(constructor)]
    pub fn new(
        name: String,
        host: Option<String>,
        transport: Option<String>,
        ws_url: Option<String>,
        message_xsub: Option<String>,
        message_xpub: Option<String>,
        service_frontend: Option<String>,
        service_backend: Option<String>,
        action_backend: Option<String>,
        action_frontend: Option<String>,
    ) -> Result<Self> {
        let host = host.unwrap_or_else(|| "localhost".into());
        let transport = transport.unwrap_or_else(|| "auto".into());
        Ok(Self {
            inner: RustNode::with_options(
                name,
                node_options(
                    &host,
                    &transport,
                    ws_url,
                    message_xsub,
                    message_xpub,
                    service_frontend,
                    service_backend,
                    action_backend,
                    action_frontend,
                )?,
            ),
        })
    }

    #[napi(factory)]
    pub fn tcp(name: String, host: Option<String>) -> Self {
        let host = host.unwrap_or_else(|| "localhost".into());
        Self {
            inner: RustNode::with_options(name, RustNodeOptions::tcp_at(&host)),
        }
    }

    #[napi(factory)]
    pub fn ipc(name: String, path: Option<String>) -> Self {
        let options = match path.as_deref() {
            Some(dir) => RustNodeOptions::ipc_at(dir),
            None => RustNodeOptions::ipc(),
        };
        Self {
            inner: RustNode::with_options(name, options),
        }
    }

    #[napi(factory)]
    pub fn inproc(name: String, prefix: Option<String>) -> Self {
        let options = match prefix.as_deref() {
            Some(p) => RustNodeOptions::inproc_at(p),
            None => RustNodeOptions::inproc(),
        };
        Self {
            inner: RustNode::with_options(name, options),
        }
    }

    /// Same-process inproc sharing `context` with an embedded broker.
    #[napi(factory)]
    pub fn inproc_with_context(context: &Context, name: String, prefix: Option<String>) -> Self {
        match prefix.as_deref() {
            Some(p) => Self {
                inner: RustNode::inproc_at_with_context(&context.inner, name, p),
            },
            None => Self {
                inner: RustNode::inproc_with_context(&context.inner, name),
            },
        }
    }

    #[napi(factory)]
    pub fn with_context(
        context: &Context,
        name: String,
        host: Option<String>,
        transport: Option<String>,
        ws_url: Option<String>,
        message_xsub: Option<String>,
        message_xpub: Option<String>,
        service_frontend: Option<String>,
        service_backend: Option<String>,
        action_backend: Option<String>,
        action_frontend: Option<String>,
    ) -> Result<Self> {
        let host = host.unwrap_or_else(|| "localhost".into());
        let transport = transport.unwrap_or_else(|| "auto".into());
        Ok(Self {
            inner: RustNode::with_context_options(
                &context.inner,
                name,
                node_options(
                    &host,
                    &transport,
                    ws_url,
                    message_xsub,
                    message_xpub,
                    service_frontend,
                    service_backend,
                    action_backend,
                    action_frontend,
                )?,
            ),
        })
    }

    #[napi(factory)]
    pub fn ws(name: String) -> Self {
        Self {
            inner: RustNode::ws(name),
        }
    }

    #[napi(factory)]
    pub fn ws_at(name: String, url: String) -> Self {
        Self {
            inner: RustNode::ws_at(name, url),
        }
    }

    /// Discover a broker via HTTP `GET /api/v1/discover`, then connect with `transport`.
    #[napi(factory)]
    pub fn discover(name: String, options: Option<DiscoverNodeOptions>) -> Result<Self> {
        let o = options.unwrap_or_default();
        let transport = o.transport.unwrap_or_else(|| "auto".into());
        let base = match transport.as_str() {
            "auto" => RustNodeOptions::auto(),
            "tcp" => RustNodeOptions::tcp(),
            "ipc" | "inproc" | "ws" => RustNodeOptions::for_discovery(transport.as_str()),
            other => {
                return Err(Error::from_reason(format!("unknown transport {other:?}")));
            }
        };
        let mut opts = RustDiscoverOpts {
            broker_id: o.broker_id.filter(|s| !s.is_empty()),
            ..Default::default()
        };
        if let Some(url) = o.api_url {
            if !url.is_empty() {
                opts.api_url = url;
            }
        }
        if let Some(timeout) = o.timeout_secs {
            if timeout > 0.0 {
                opts.timeout = Duration::from_secs_f64(timeout);
            }
        }
        let applied = base.discover(opts).map_err(bus_err)?;
        Ok(Self {
            inner: RustNode::with_options(name, applied),
        })
    }

    #[napi(getter)]
    pub fn name(&self) -> String {
        self.inner.name().to_string()
    }

    #[napi(getter)]
    pub fn connection_state(&self) -> String {
        self.inner.connection_state().as_str().to_string()
    }

    /// Seconds; omit / negative waits until connected or shutdown.
    #[napi]
    pub fn wait_for_broker(&self, timeout_secs: Option<f64>) -> bool {
        let timeout = match timeout_secs {
            None => None,
            Some(s) if s < 0.0 => None,
            Some(s) => Some(Duration::from_secs_f64(s)),
        };
        self.inner.wait_for_broker(timeout)
    }

    #[napi]
    pub fn add_on_connection_event(&self, callback: JsFunction) -> Result<()> {
        let tsfn: ConnTsfn = callback.create_threadsafe_function(0, |ctx| {
            let (old, next, reason) = ctx.value;
            Ok(vec![
                ctx.env.create_string_from_std(old)?.into_unknown(),
                ctx.env.create_string_from_std(next)?.into_unknown(),
                ctx.env.create_string_from_std(reason)?.into_unknown(),
            ])
        })?;
        let tsfn = Arc::new(tsfn);
        self.inner
            .add_on_connection_event(move |old, next, reason| {
                let _ = tsfn.call(
                    (
                        old.as_str().to_string(),
                        next.as_str().to_string(),
                        reason.to_string(),
                    ),
                    ThreadsafeFunctionCallMode::NonBlocking,
                );
            });
        Ok(())
    }

    #[napi]
    pub fn declare_parameter(&mut self, env: Env, name: String, value: Unknown) -> Result<Unknown> {
        let param = self
            .inner
            .declare_parameter(name, parameter_value_from_js(value)?)
            .map_err(bus_err)?;
        parameter_to_js(&env, param)
    }

    #[napi]
    pub fn get_parameter(&self, env: Env, name: String) -> Result<Unknown> {
        let param = self.inner.get_parameter(&name).map_err(bus_err)?;
        parameter_to_js(&env, param)
    }

    #[napi]
    pub fn set_parameter(&mut self, name: String, value: Unknown) -> Result<()> {
        self.inner
            .set_parameter(Parameter::new(name, parameter_value_from_js(value)?))
            .map_err(bus_err)
    }

    #[napi]
    pub fn has_parameter(&self, name: String) -> bool {
        self.inner.has_parameter(&name)
    }

    #[napi]
    pub fn undeclare_parameter(&mut self, name: String) -> Result<()> {
        self.inner.undeclare_parameter(&name).map_err(bus_err)
    }

    /// ROS 2–style list: `{ names: string[], prefixes: string[] }`.
    #[napi]
    pub fn list_parameters(
        &self,
        env: Env,
        prefixes: Option<Vec<String>>,
        depth: Option<u32>,
    ) -> Result<Unknown> {
        let owned = prefixes.unwrap_or_default();
        let refs: Vec<&str> = owned.iter().map(|s| s.as_str()).collect();
        let result = self
            .inner
            .list_parameters(&refs, u64::from(depth.unwrap_or(0)));
        let mut obj = env.create_object()?;
        let mut names = env.create_array_with_length(result.names.len())?;
        for (i, name) in result.names.iter().enumerate() {
            names.set_element(i as u32, env.create_string(name)?)?;
        }
        let mut prefixes_arr = env.create_array_with_length(result.prefixes.len())?;
        for (i, prefix) in result.prefixes.iter().enumerate() {
            prefixes_arr.set_element(i as u32, env.create_string(prefix)?)?;
        }
        obj.set_named_property("names", names)?;
        obj.set_named_property("prefixes", prefixes_arr)?;
        Ok(obj.into_unknown())
    }

    #[napi]
    pub fn list_all_parameters(&self, env: Env) -> Result<Vec<Unknown>> {
        let mut out = Vec::new();
        for param in self.inner.list_all_parameters() {
            out.push(parameter_to_js(&env, param)?);
        }
        Ok(out)
    }

    #[napi]
    pub fn load_parameters_from_yaml_str(&mut self, yaml: String) -> Result<()> {
        self.inner
            .load_parameters_from_yaml_str(&yaml)
            .map_err(bus_err)
    }

    #[napi]
    pub fn load_parameters_from_yaml_file(&mut self, path: String) -> Result<()> {
        self.inner
            .load_parameters_from_yaml_file(&path)
            .map_err(bus_err)
    }

    #[napi]
    pub fn create_callback_group(&self, kind: JsCallbackGroupType) -> JsCallbackGroup {
        JsCallbackGroup {
            inner: self.inner.create_callback_group(kind.into()),
        }
    }

    #[napi]
    pub fn create_publisher(
        &mut self,
        topic: String,
        qos_depth: Option<i32>,
        transient_local: Option<bool>,
    ) -> Result<TopicPublisher> {
        let inner = match topic_qos(qos_depth, transient_local) {
            Some(qos) => self.inner.create_publisher_raw_with_qos(&topic, qos),
            None => self.inner.create_publisher_raw(&topic),
        }
        .map_err(bus_err)?;
        Ok(TopicPublisher { inner })
    }

    /// Register a subscription callback `(payload: Buffer) => void`.
    #[napi]
    pub fn create_subscription(
        &mut self,
        topic: String,
        callback: JsFunction,
        callback_group: Option<&JsCallbackGroup>,
        qos_depth: Option<i32>,
        transient_local: Option<bool>,
    ) -> Result<SubscriptionHandle> {
        let depth = if self.inner.options().is_ws() {
            robot_bus::runtime::ws_subscribe_queue_capacity(qos_depth.unwrap_or(0))
        } else {
            qos_depth
                .filter(|d| *d > 0)
                .unwrap_or(QosProfile::DEFAULT.depth()) as usize
        };
        let inbox = Arc::new(Mutex::new(JsTopicQueue::default()));
        let drain_inbox = Arc::clone(&inbox);
        let tsfn: MsgTsfn = callback.create_threadsafe_function(0, move |ctx| {
            let (payload, next) = {
                let mut queue = drain_inbox.lock().unwrap();
                let payload = queue.pending.pop_front().expect("scheduled topic payload");
                queue.scheduled = !queue.pending.is_empty();
                let next = queue.scheduled.then(|| queue.callback.upgrade()).flatten();
                (payload, next)
            };
            if let Some(next) = next {
                schedule_topic_callback(&drain_inbox, &next);
            }
            Ok(vec![
                ctx.env.create_buffer_with_data(payload)?.into_unknown(),
            ])
        })?;
        let tsfn = Arc::new(tsfn);
        inbox.lock().unwrap().callback = Arc::downgrade(&tsfn);
        let cb: robot_bus::runtime::MessageCallback = Arc::new(move |payload| {
            let schedule = {
                let mut queue = inbox.lock().unwrap();
                if queue.pending.len() == depth {
                    queue.pending.pop_front();
                }
                queue.pending.push_back(payload.to_vec());
                let schedule = !queue.scheduled;
                queue.scheduled = true;
                schedule
            };
            if schedule {
                schedule_topic_callback(&inbox, &tsfn);
            }
        });
        let group = callback_group.map(|g| &g.inner);
        let handle = match topic_qos(qos_depth, transient_local) {
            Some(qos) => self
                .inner
                .create_subscription_raw_with_qos(&topic, qos, cb, group),
            None => self.inner.create_subscription_raw(&topic, cb, group),
        }
        .map_err(bus_err)?;
        Ok(SubscriptionHandle {
            inner: Some(handle),
        })
    }

    #[napi]
    pub fn destroy_subscription(&mut self, handle: &mut SubscriptionHandle) -> Result<()> {
        let Some(h) = handle.inner.take() else {
            return Ok(());
        };
        self.inner.destroy_subscription(h).map_err(bus_err)
    }

    /// Periodic timer; `callback()` takes no arguments. `period` is seconds.
    #[napi]
    pub fn create_timer(
        &mut self,
        period: f64,
        callback: JsFunction,
        callback_group: Option<&JsCallbackGroup>,
    ) -> Result<TimerHandle> {
        let tsfn: VoidTsfn =
            callback.create_threadsafe_function(0, |_ctx| Ok(Vec::<Unknown>::new()))?;
        let tsfn = Arc::new(tsfn);
        let cb: TimerCallback = Arc::new(move || {
            let _ = tsfn.call((), ThreadsafeFunctionCallMode::NonBlocking);
        });
        let group = callback_group.map(|g| &g.inner);
        let handle = self
            .inner
            .create_timer(Duration::from_secs_f64(period), cb, group)
            .map_err(bus_err)?;
        Ok(TimerHandle { inner: handle })
    }

    /// Alias for [`create_timer`](Self::create_timer) (ROS 2 `create_wall_timer`).
    #[napi]
    pub fn create_wall_timer(
        &mut self,
        period: f64,
        callback: JsFunction,
        callback_group: Option<&JsCallbackGroup>,
    ) -> Result<TimerHandle> {
        self.create_timer(period, callback, callback_group)
    }

    #[napi]
    pub fn cancel_timer(&mut self, handle: &TimerHandle) -> Result<()> {
        self.inner.cancel_timer(handle.inner).map_err(bus_err)
    }

    /// Register a service server. `handler(body: Buffer) => Buffer`.
    #[napi]
    pub fn create_service(
        &mut self,
        service_name: String,
        handler: JsFunction,
        callback_group: Option<&JsCallbackGroup>,
        qos_depth: Option<i32>,
    ) -> Result<ServiceHandle> {
        let tsfn: ServiceTsfn =
            handler.create_threadsafe_function(0, |ctx| Ok(vec![Buffer::from(ctx.value)]))?;
        let tsfn = Arc::new(tsfn);
        let cb: ServiceHandler = Arc::new(move |body| {
            let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(1);
            let _ = tsfn.call_with_return_value(
                Ok(body.to_vec()),
                ThreadsafeFunctionCallMode::Blocking,
                move |ret: Buffer| {
                    let _ = tx.send(ret.to_vec());
                    Ok(())
                },
            );
            rx.recv_timeout(Duration::from_secs(30)).unwrap_or_default()
        });
        let group = callback_group.map(|g| &g.inner);
        use robot_bus::runtime::QosProfile;
        let handle = match qos_depth.filter(|d| *d > 0) {
            Some(depth) => self.inner.create_service_raw_with_qos(
                &service_name,
                QosProfile::keep_last(depth),
                cb,
                group,
            ),
            None => self.inner.create_service_raw(&service_name, cb, group),
        }
        .map_err(bus_err)?;
        Ok(ServiceHandle {
            inner: Some(handle),
        })
    }

    #[napi]
    pub fn destroy_service(&mut self, handle: &mut ServiceHandle) -> Result<()> {
        let Some(h) = handle.inner.take() else {
            return Ok(());
        };
        self.inner.destroy_service(&h).map_err(bus_err)
    }

    #[napi]
    pub fn create_client(
        &mut self,
        service_name: String,
        qos_depth: Option<i32>,
    ) -> Result<ServiceClient> {
        use robot_bus::runtime::QosProfile;
        let inner = match qos_depth.filter(|d| *d > 0) {
            Some(depth) => self
                .inner
                .create_client_raw_with_qos(&service_name, QosProfile::keep_last(depth)),
            None => self.inner.create_client_raw(&service_name),
        }
        .map_err(bus_err)?;
        Ok(ServiceClient { inner })
    }

    /// Register a streaming handler returning a Buffer or a Promise of one.
    #[napi]
    pub fn create_action_server(
        &mut self,
        env: Env,
        action_name: String,
        handler: FunctionRef<(Buffer, JsActionGoalContext), ActionReturn>,
        callback_group: Option<&JsCallbackGroup>,
        qos_depth: Option<i32>,
    ) -> Result<ActionServerHandle> {
        // Invoke the handler on the JS thread. Catch exceptions here: napi's
        // call_with_return_value treats conversion failures as fatal errors.
        let dispatch = env.create_function_from_closure("dispatchAction", move |call| {
            let mut request: External<Option<ActionCall>> = call.get(0)?;
            let Some((payload, inner, tx)) = request.take() else {
                return Ok(());
            };
            let result = handler
                .borrow_back(call.env)
                .and_then(|handler| handler.call((payload.into(), JsActionGoalContext { inner })));
            match result {
                Ok(Either::A(body)) => {
                    let _ = tx.send(body.to_vec());
                }
                Ok(Either::B(promise)) => {
                    spawn(async move {
                        if let Ok(body) = promise.await {
                            let _ = tx.send(body.to_vec());
                        }
                    });
                }
                // Dropping the sender reports a failed goal, including invalid returns.
                Err(_) => {}
            }
            Ok(())
        })?;
        let tsfn: ActionTsfn = dispatch
            .create_threadsafe_function(0, |ctx| Ok(vec![External::new(Some(ctx.value))]))?;
        let cb: ActionGoalHandler = Arc::new(move |payload, ctx| {
            let (tx, rx) = std::sync::mpsc::channel();
            let status = tsfn.call(
                (payload.to_vec(), ctx.clone(), tx),
                ThreadsafeFunctionCallMode::NonBlocking,
            );
            if status == Status::Ok {
                if let Ok(body) = rx.recv() {
                    return body;
                }
            }
            robot_bus::errors::rpc_error_body(&robot_bus::BusError::ActionAborted(
                "JavaScript action handler failed".into(),
            ))
        });
        let group = callback_group.map(|g| &g.inner);
        use robot_bus::runtime::QosProfile;
        let handle = match qos_depth.filter(|d| *d > 0) {
            Some(depth) => self.inner.create_action_server_raw_with_qos(
                &action_name,
                QosProfile::keep_last(depth),
                cb,
                group,
            ),
            None => self.inner.create_action_server_raw(&action_name, cb, group),
        }
        .map_err(bus_err)?;
        Ok(ActionServerHandle {
            inner: Some(handle),
        })
    }

    #[napi]
    pub fn destroy_action_server(&mut self, handle: &mut ActionServerHandle) -> Result<()> {
        let Some(h) = handle.inner.take() else {
            return Ok(());
        };
        self.inner.destroy_action_server(&h).map_err(bus_err)
    }

    #[napi]
    pub fn create_action_client(
        &mut self,
        action_name: String,
        qos_depth: Option<i32>,
    ) -> Result<ActionClient> {
        use robot_bus::runtime::QosProfile;
        let inner = match qos_depth.filter(|d| *d > 0) {
            Some(depth) => self
                .inner
                .create_action_client_raw_with_qos(&action_name, QosProfile::keep_last(depth)),
            None => self.inner.create_action_client_raw(&action_name),
        }
        .map_err(bus_err)?;
        Ok(ActionClient { inner })
    }

    #[napi]
    pub fn connect_action_client(&mut self) -> Result<()> {
        self.inner.connect_action_client().map_err(bus_err)
    }

    #[napi]
    pub fn shutdown_handle(&mut self) -> Result<ShutdownHandle> {
        Ok(ShutdownHandle {
            inner: self.inner.shutdown_handle().map_err(bus_err)?,
        })
    }

    #[napi]
    pub fn shutdown(&mut self) -> Result<()> {
        self.inner.shutdown().map_err(bus_err)
    }

    #[napi]
    pub fn spin_once(&mut self, timeout: Option<f64>) -> Result<bool> {
        let timeout = timeout.map(Duration::from_secs_f64);
        self.inner.spin_once(timeout).map_err(bus_err)
    }

    /// Wait for one message on `topic`. Returns payload Buffer or `null` on timeout.
    #[napi]
    pub fn wait_for_message(
        &mut self,
        topic: String,
        timeout: Option<f64>,
    ) -> Result<Option<Buffer>> {
        let timeout = timeout.map(Duration::from_secs_f64);
        match self
            .inner
            .wait_for_message(&topic, timeout)
            .map_err(bus_err)?
        {
            Some(payload) => Ok(Some(Buffer::from(payload))),
            None => Ok(None),
        }
    }

    #[napi]
    pub fn spin(&mut self) -> Result<()> {
        self.inner.spin().map_err(bus_err)
    }

    #[napi]
    pub fn start(&mut self) -> Result<()> {
        self.inner.start().map_err(bus_err)
    }

    #[napi]
    pub fn stop(&mut self) -> Result<()> {
        self.inner.stop().map_err(bus_err)
    }

    #[napi]
    pub fn wait(&mut self) -> Result<()> {
        self.inner.wait().map_err(bus_err)
    }
}
