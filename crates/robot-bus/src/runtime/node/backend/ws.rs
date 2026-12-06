#[cfg(feature = "ws")]
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(feature = "ws")]
use std::time::Instant;

use crate::errors::{BusError, Result};
use crate::runtime::callback_group::CallbackGroup;
use crate::runtime::executor::ShutdownHandle;
use crate::runtime::executors::ExecutorHandle;
use crate::runtime::node::NodeOptions;
use crate::runtime::qos::QosProfile;
use crate::runtime::queues::ActionMessageCallback;
use crate::runtime::registrations::{
    ActionGoalHandler, ActionGoalLiveHandler, MessageCallback, ServiceHandler,
};
#[cfg(feature = "ws")]
use crate::runtime::retained_topic::is_internal_topic;
use crate::runtime::session::BrokerSession;
use crate::runtime::timers::{SubscriptionHandle, TimerCallback, TimerHandle};
#[cfg(feature = "ws")]
use crate::runtime::ws_runtime::WsRuntime;
use crate::zmq_helpers::HighWaterMark;

use super::super::NodeCore;
#[cfg(feature = "ws")]
use super::super::action_clients::ActionClientInner;
use super::super::action_clients::{NodeActionClientRaw, NodeActionServer};
use super::super::options::ws_mode_unsupported;
use super::super::publishers::{TopicPublisherBackend, TopicPublisherRaw};
#[cfg(feature = "ws")]
use super::super::service_clients::ServiceClientInner;
use super::super::service_clients::{NodeService, NodeServiceClientRaw};
use super::NodeBackend;

pub(in crate::runtime::node) struct WsBackend {
    #[cfg(feature = "ws")]
    runtime: Option<WsRuntime>,
}

impl WsBackend {
    pub(super) fn start(options: &NodeOptions, session: &BrokerSession) -> Self {
        #[cfg(feature = "ws")]
        {
            Self {
                runtime: start_runtime(options, session),
            }
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = (options, session);
            Self {}
        }
    }

    #[cfg(feature = "ws")]
    fn runtime<'a>(&'a mut self, core: &NodeCore) -> Result<&'a WsRuntime> {
        if self.runtime.is_none() {
            let url = core.options.resolved_ws_url()?;
            self.runtime = Some(WsRuntime::new(url, Some(core.session.handle()))?);
        }
        Ok(self.runtime.as_ref().expect("ws runtime just created"))
    }
}

#[cfg(feature = "ws")]
fn start_runtime(options: &NodeOptions, session: &BrokerSession) -> Option<WsRuntime> {
    let url = options.resolved_ws_url().ok()?;
    match WsRuntime::new(url, Some(session.handle())) {
        Ok(rt) => Some(rt),
        Err(err) => {
            log::error!("failed to start ws runtime: {err}");
            None
        }
    }
}

fn hwm_unavailable(op: &str) -> BusError {
    BusError::Protocol(format!("{op} is not available in WebSocket RPC node mode"))
}

#[cfg(not(feature = "ws"))]
fn no_zmq_executor() -> BusError {
    BusError::Protocol(
        "WebSocket RPC node does not use a ZMQ executor; use spin() on the node directly".into(),
    )
}

impl NodeBackend for WsBackend {
    fn must_wait_for_session(&self, _options: &NodeOptions) -> bool {
        true
    }

    fn console_url_fallback(&self, options: &NodeOptions) -> Option<String> {
        #[cfg(feature = "ws")]
        {
            return options.ws_url.clone().filter(|s| !s.trim().is_empty());
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = options;
            None
        }
    }

    fn executor_handle(&self) -> Option<&ExecutorHandle> {
        None
    }

    fn attach_executor(&mut self, _handle: ExecutorHandle) -> Result<()> {
        Err(BusError::Protocol(
            "WebSocket RPC node cannot attach to a ZMQ executor".into(),
        ))
    }

    fn shutdown_handle(&mut self, core: &mut NodeCore) -> Result<ShutdownHandle> {
        #[cfg(feature = "ws")]
        {
            return Ok(self.runtime(core)?.shutdown_handle());
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = core;
            Err(no_zmq_executor())
        }
    }

    fn shutdown_transport(&mut self, _core: &mut NodeCore) -> Result<()> {
        #[cfg(feature = "ws")]
        if let Some(ws) = self.runtime.as_ref() {
            ws.shutdown();
        }
        Ok(())
    }

    fn spin_once(&mut self, core: &mut NodeCore, timeout: Option<Duration>) -> Result<bool> {
        #[cfg(feature = "ws")]
        {
            return self.runtime(core)?.spin_once(timeout);
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = (core, timeout);
            Err(no_zmq_executor())
        }
    }

    fn spin_some(&mut self, core: &mut NodeCore, timeout: Option<Duration>) -> Result<()> {
        #[cfg(feature = "ws")]
        {
            return self.runtime(core)?.spin_some(timeout);
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = (core, timeout);
            Err(no_zmq_executor())
        }
    }

    fn spin(&mut self, core: &mut NodeCore) -> Result<()> {
        #[cfg(feature = "ws")]
        {
            return self.runtime(core)?.spin();
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = core;
            Err(no_zmq_executor())
        }
    }

    fn start(&mut self, _core: &mut NodeCore) -> Result<()> {
        Err(ws_mode_unsupported("start (use spin / spin_once)"))
    }

    fn stop(&mut self, _core: &mut NodeCore) -> Result<()> {
        #[cfg(feature = "ws")]
        {
            if let Some(ws) = self.runtime.as_ref() {
                ws.shutdown();
            }
            return Ok(());
        }
        #[cfg(not(feature = "ws"))]
        {
            Err(no_zmq_executor())
        }
    }

    fn wait(&mut self, _core: &mut NodeCore) -> Result<()> {
        Ok(())
    }

    fn wait_for_message(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        timeout: Option<Duration>,
    ) -> Result<Option<Vec<u8>>> {
        #[cfg(feature = "ws")]
        {
            return self.wait_inline(core, topic, timeout);
        }
        #[cfg(not(feature = "ws"))]
        {
            self.ensure_session(core)?;
            let _ = core.options.message_xpub_endpoint()?;
            let _ = (topic, timeout);
            Err(no_zmq_executor())
        }
    }

    fn stream_hwm(&mut self, _core: &mut NodeCore) -> Result<HighWaterMark> {
        Ok(HighWaterMark::STREAM)
    }

    fn set_stream_hwm(&mut self, _core: &mut NodeCore, _hwm: HighWaterMark) -> Result<()> {
        Err(hwm_unavailable("set_stream_hwm"))
    }

    fn rpc_hwm(&mut self, _core: &mut NodeCore) -> Result<HighWaterMark> {
        Ok(HighWaterMark::RPC)
    }

    fn set_rpc_hwm(&mut self, _core: &mut NodeCore, _hwm: HighWaterMark) -> Result<()> {
        Err(hwm_unavailable("set_rpc_hwm"))
    }

    fn action_hwm(&mut self, _core: &mut NodeCore) -> Result<HighWaterMark> {
        Ok(HighWaterMark::ACTION)
    }

    fn set_action_hwm(&mut self, _core: &mut NodeCore, _hwm: HighWaterMark) -> Result<()> {
        Err(hwm_unavailable("set_action_hwm"))
    }

    fn client_rpc_hwm(&self) -> HighWaterMark {
        HighWaterMark::RPC
    }

    fn client_action_hwm(&self) -> HighWaterMark {
        HighWaterMark::ACTION
    }

    fn publisher_hwm(&self) -> Result<Option<HighWaterMark>> {
        Ok(None)
    }

    fn set_publisher_hwm(&self, _hwm: HighWaterMark) -> Result<()> {
        Err(BusError::Protocol(
            "create_publisher() before set_publisher_hwm()".into(),
        ))
    }

    fn open_retained_publisher(
        &mut self,
        _core: &mut NodeCore,
        _topic: String,
        _qos: QosProfile,
    ) -> Result<TopicPublisherRaw> {
        Err(BusError::Protocol(
            "transient_local requires a native topic publisher".into(),
        ))
    }

    fn open_publisher(
        &mut self,
        core: &mut NodeCore,
        hwm: Option<HighWaterMark>,
    ) -> Result<TopicPublisherBackend> {
        let _ = hwm; // shared server PUB; KeepLast is not per-client on WS publish
        #[cfg(feature = "ws")]
        {
            let ctx = self.runtime(core)?.client_context();
            return Ok(TopicPublisherBackend::Ws(ctx));
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = core.options.message_xsub_endpoint()?;
            Err(no_zmq_executor())
        }
    }

    fn subscribe(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        qos: Option<QosProfile>,
        callback: MessageCallback,
        group: CallbackGroup,
    ) -> Result<SubscriptionHandle> {
        #[cfg(feature = "ws")]
        {
            if qos.is_some_and(QosProfile::is_transient_local) {
                return Err(BusError::Protocol(
                    "transient_local requires a native topic subscription".into(),
                ));
            }
            return self.runtime(core)?.subscribe(topic, callback, group, qos);
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = (core, topic, qos, callback, group);
            Err(BusError::Protocol(
                "internal: ensure_subscriber on gRPC node".into(),
            ))
        }
    }

    fn destroy_subscription(
        &mut self,
        core: &mut NodeCore,
        handle: SubscriptionHandle,
    ) -> Result<()> {
        #[cfg(feature = "ws")]
        {
            return self.runtime(core)?.destroy_subscription(handle);
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = (core, handle);
            Err(no_zmq_executor())
        }
    }

    fn create_timer(
        &mut self,
        core: &mut NodeCore,
        period: Duration,
        callback: TimerCallback,
        group: CallbackGroup,
    ) -> Result<TimerHandle> {
        #[cfg(feature = "ws")]
        {
            return self.runtime(core)?.create_timer(period, callback, group);
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = (core, period, callback, group);
            Err(no_zmq_executor())
        }
    }

    fn cancel_timer(&mut self, core: &mut NodeCore, handle: TimerHandle) -> Result<()> {
        #[cfg(feature = "ws")]
        {
            return self.runtime(core)?.cancel_timer(handle);
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = (core, handle);
            Err(no_zmq_executor())
        }
    }

    fn create_service(
        &mut self,
        _core: &mut NodeCore,
        _service_name: &str,
        _handler: ServiceHandler,
        _callback_group: Option<&CallbackGroup>,
        _hwm: Option<HighWaterMark>,
    ) -> Result<NodeService> {
        Err(ws_mode_unsupported("create_service"))
    }

    fn destroy_service(&mut self, _core: &mut NodeCore, _handle: &NodeService) -> Result<()> {
        Err(ws_mode_unsupported("destroy_service"))
    }

    fn open_service_client(
        &mut self,
        core: &mut NodeCore,
        service_name: &str,
        hwm: HighWaterMark,
    ) -> Result<NodeServiceClientRaw> {
        let _ = hwm;
        self.ensure_session(core)?;
        let topology = Some(core.start_topology_guard("service_client", service_name));
        let console_url = core.console_url_opt(self.console_url_fallback(&core.options));
        #[cfg(feature = "ws")]
        {
            let ctx = self.runtime(core)?.client_context();
            return Ok(NodeServiceClientRaw {
                inner: ServiceClientInner::Ws(ctx),
                service_name: service_name.to_string(),
                console_url,
                _topology: topology,
            });
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = (topology, console_url);
            let _ = core.options.service_frontend_endpoint()?;
            Err(no_zmq_executor())
        }
    }

    fn create_action_server(
        &mut self,
        _core: &mut NodeCore,
        _action_name: &str,
        _handler: ActionGoalHandler,
        _callback_group: Option<&CallbackGroup>,
        _hwm: Option<HighWaterMark>,
    ) -> Result<NodeActionServer> {
        Err(ws_mode_unsupported("create_action_server"))
    }

    fn create_action_server_live(
        &mut self,
        _core: &mut NodeCore,
        _action_name: &str,
        _handler: ActionGoalLiveHandler,
        _callback_group: Option<&CallbackGroup>,
        _hwm: Option<HighWaterMark>,
    ) -> Result<NodeActionServer> {
        Err(ws_mode_unsupported("create_action_server"))
    }

    fn destroy_action_server(
        &mut self,
        _core: &mut NodeCore,
        _handle: &NodeActionServer,
    ) -> Result<()> {
        Err(ws_mode_unsupported("destroy_action_server"))
    }

    fn open_action_client(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        hwm: HighWaterMark,
    ) -> Result<NodeActionClientRaw> {
        let _ = hwm;
        self.ensure_session(core)?;
        let topology = Some(core.start_topology_guard("action_client", action_name));
        let console_url = core.console_url_opt(self.console_url_fallback(&core.options));
        #[cfg(feature = "ws")]
        {
            let ctx = self.runtime(core)?.client_context();
            return Ok(NodeActionClientRaw {
                inner: ActionClientInner::Ws(ctx),
                action_name: action_name.to_string(),
                console_url,
                _topology: topology,
            });
        }
        #[cfg(not(feature = "ws"))]
        {
            let _ = (topology, console_url);
            let _ = core.options.action_frontend_endpoint()?;
            Err(no_zmq_executor())
        }
    }

    fn connect_action_client(&mut self, _core: &mut NodeCore) -> Result<()> {
        Err(ws_mode_unsupported(
            "connect_action_client (use create_action_client)",
        ))
    }

    fn send_goal(
        &mut self,
        _core: &mut NodeCore,
        _action_name: &str,
        _body: &[u8],
        _callback: ActionMessageCallback,
        _goal_id: Option<&str>,
    ) -> Result<String> {
        Err(ws_mode_unsupported("send_goal (use create_action_client)"))
    }

    fn cancel_goal(
        &mut self,
        _core: &mut NodeCore,
        _action_name: &str,
        _goal_id: &str,
        _body: &[u8],
    ) -> Result<()> {
        Err(ws_mode_unsupported(
            "cancel_goal (use create_action_client)",
        ))
    }
}

impl WsBackend {
    #[cfg(feature = "ws")]
    fn wait_inline(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        timeout: Option<Duration>,
    ) -> Result<Option<Vec<u8>>> {
        let slot: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
        let slot_cb = Arc::clone(&slot);
        let cb: MessageCallback = Arc::new(move |payload| {
            if let Ok(mut guard) = slot_cb.lock() {
                if guard.is_none() {
                    *guard = Some(payload.to_vec());
                }
            }
        });
        let group = core.default_callback_group.clone();
        self.ensure_session(core)?;
        if is_internal_topic(topic) {
            return Err(BusError::Protocol("reserved topic name".into()));
        }
        let topology = core.start_topology_guard("subscriber", topic);
        let handle = self.runtime(core)?.subscribe(topic, cb, group, None)?;
        core.topology_subscriptions.insert(handle.id(), topology);
        let deadline = timeout.map(|d| Instant::now() + d);
        loop {
            if let Ok(guard) = slot.lock() {
                if guard.is_some() {
                    break;
                }
            }
            if let Some(deadline) = deadline {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let remaining = deadline.saturating_duration_since(now);
                let slice = remaining.min(Duration::from_millis(50));
                let _ = self.spin_once(core, Some(slice))?;
            } else {
                let _ = self.spin_once(core, Some(Duration::from_millis(50)))?;
            }
        }
        core.topology_subscriptions.remove(&handle.id());
        if let Ok(rt) = self.runtime(core) {
            let _ = rt.destroy_subscription(handle);
        }
        let payload = slot
            .lock()
            .map_err(|_| BusError::Protocol("wait_for_message mutex poisoned".into()))?
            .take();
        Ok(payload)
    }
}
