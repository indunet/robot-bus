use std::sync::{Arc, Mutex, MutexGuard};

use crate::errors::{BusError, Result};
use crate::message_bus::{Publisher as BusPublisher, Subscriber as BusSubscriber};
use crate::runtime::callback_group::CallbackGroup;
use crate::runtime::executor::{Executor, ShutdownHandle};
use crate::runtime::executors::{ExecutorHandle, SingleThreadedExecutor};
use crate::runtime::node::NodeOptions;
use crate::runtime::qos::QosProfile;
use crate::runtime::queues::ActionMessageCallback;
use crate::runtime::registrations::{
    ActionGoalHandler, ActionGoalLiveHandler, MessageCallback, ServiceHandler,
};
use crate::runtime::retained_topic::RetainedPublisher;
use crate::runtime::timers::{SubscriptionHandle, TimerCallback, TimerHandle};
use crate::service_bus::ServiceClient as BusServiceClient;
use crate::zmq_helpers::HighWaterMark;

use super::super::NodeCore;
use super::super::action_clients::{ActionClientInner, NodeActionClientRaw, NodeActionServer};
use super::super::publishers::{TopicPublisherBackend, TopicPublisherRaw};
use super::super::service_clients::{NodeService, NodeServiceClientRaw, ServiceClientInner};
use super::NodeBackend;

pub(in crate::runtime::node) struct ZmqBackend {
    executor: Option<ExecutorHandle>,
    /// Keeps a lazily created [`SingleThreadedExecutor`] alive for the simple path.
    owned_executor: Option<SingleThreadedExecutor>,
    publisher: Option<Arc<BusPublisher>>,
    subscriber_connected: bool,
}

impl ZmqBackend {
    pub(super) fn new() -> Self {
        Self {
            executor: None,
            owned_executor: None,
            publisher: None,
            subscriber_connected: false,
        }
    }

    #[cfg(test)]
    pub(super) fn has_owned_executor(&self) -> bool {
        self.owned_executor.is_some()
    }

    fn ensure_executor(&mut self, core: &NodeCore) -> Result<&ExecutorHandle> {
        if self.executor.is_none() {
            let exec = SingleThreadedExecutor::with_context(core.context.clone());
            let handle = exec.handle().clone();
            self.executor = Some(handle);
            self.owned_executor = Some(exec);
            core.install_reconnect_hook(self.executor.clone());
        }
        Ok(self.executor.as_ref().expect("executor attached above"))
    }

    fn executor(&mut self, core: &NodeCore) -> Result<ExecutorHandle> {
        Ok(self.ensure_executor(core)?.clone())
    }

    fn lock(&mut self, core: &NodeCore) -> Result<MutexGuard<'_, Executor>> {
        self.ensure_executor(core)?;
        self.executor
            .as_ref()
            .expect("executor attached above")
            .lock()
    }

    fn ensure_bus_publisher(
        &mut self,
        core: &mut NodeCore,
        hwm: Option<HighWaterMark>,
    ) -> Result<()> {
        if let Some(pub_) = &self.publisher {
            if let Some(hwm) = hwm {
                pub_.set_high_water_mark(hwm)?;
            }
            return Ok(());
        }
        self.ensure_session(core)?;
        let resolved = match hwm {
            Some(mark) => mark,
            None => match &self.executor {
                Some(exec) => exec.lock()?.stream_hwm(),
                None => HighWaterMark::STREAM,
            },
        };
        let endpoint = core.options.message_xsub_endpoint()?;
        self.publisher = Some(Arc::new(BusPublisher::with_context_hwm(
            core.context.zmq(),
            Some(&endpoint),
            resolved,
        )?));
        Ok(())
    }

    fn ensure_subscriber(&mut self, core: &mut NodeCore) -> Result<()> {
        self.ensure_session(core)?;
        if !self.subscriber_connected {
            let endpoint = core.options.message_xpub_endpoint()?;
            self.executor(core)?
                .lock()?
                .connect_subscriber(Some(&endpoint))?;
            self.subscriber_connected = true;
        }
        Ok(())
    }

    fn finish_action_server(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
        register: impl FnOnce(&mut Executor, CallbackGroup, &str, Option<HighWaterMark>) -> Result<u64>,
    ) -> Result<NodeActionServer> {
        self.ensure_session(core)?;
        let endpoint = core.options.action_backend_endpoint()?;
        let group = core.callback_group(callback_group);
        let id = {
            let mut exec = self.lock(core)?;
            register(&mut exec, group, &endpoint, hwm)?
        };
        let topology = core.start_topology_guard("action_server", action_name);
        core.topology_actions.insert(id, topology);
        Ok(NodeActionServer {
            id,
            action_name: action_name.to_string(),
        })
    }
}

impl NodeBackend for ZmqBackend {
    fn must_wait_for_session(&self, options: &NodeOptions) -> bool {
        options.needs_endpoint_discover()
    }

    fn console_url_fallback(&self, _options: &NodeOptions) -> Option<String> {
        None
    }

    fn executor_handle(&self) -> Option<&ExecutorHandle> {
        self.executor.as_ref()
    }

    fn attach_executor(&mut self, handle: ExecutorHandle) -> Result<()> {
        if self.executor.is_some() {
            return Err(BusError::Protocol(
                "node is already added to an executor".into(),
            ));
        }
        self.executor = Some(handle);
        Ok(())
    }

    fn shutdown_handle(&mut self, core: &mut NodeCore) -> Result<ShutdownHandle> {
        self.executor(core)?.shutdown_handle()
    }

    fn shutdown_transport(&mut self, _core: &mut NodeCore) -> Result<()> {
        if let Some(exec) = &self.executor {
            return exec.shutdown();
        }
        Ok(())
    }

    fn spin_once(
        &mut self,
        core: &mut NodeCore,
        timeout: Option<std::time::Duration>,
    ) -> Result<bool> {
        self.executor(core)?.spin_once(timeout)
    }

    fn spin_some(
        &mut self,
        core: &mut NodeCore,
        timeout: Option<std::time::Duration>,
    ) -> Result<()> {
        self.executor(core)?.spin_some(timeout)
    }

    fn spin(&mut self, core: &mut NodeCore) -> Result<()> {
        self.executor(core)?.spin()
    }

    fn start(&mut self, core: &mut NodeCore) -> Result<()> {
        self.executor(core)?.start()
    }

    fn stop(&mut self, core: &mut NodeCore) -> Result<()> {
        self.executor(core)?.stop()
    }

    fn wait(&mut self, core: &mut NodeCore) -> Result<()> {
        self.executor(core)?.wait()
    }

    fn wait_for_message(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        timeout: Option<std::time::Duration>,
    ) -> Result<Option<Vec<u8>>> {
        self.ensure_session(core)?;
        let endpoint = core.options.message_xpub_endpoint()?;
        let sub = BusSubscriber::with_context_hwm(
            core.context.zmq(),
            Some(&endpoint),
            HighWaterMark::STREAM,
        )?;
        sub.subscribe(topic)?;
        match sub.receive(timeout) {
            Ok((_topic, payload)) => Ok(Some(payload)),
            Err(BusError::Timeout(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn stream_hwm(&mut self, core: &mut NodeCore) -> Result<HighWaterMark> {
        Ok(self.executor(core)?.lock()?.stream_hwm())
    }

    fn set_stream_hwm(&mut self, core: &mut NodeCore, hwm: HighWaterMark) -> Result<()> {
        self.executor(core)?.lock()?.set_stream_hwm(hwm)
    }

    fn rpc_hwm(&mut self, core: &mut NodeCore) -> Result<HighWaterMark> {
        Ok(self.executor(core)?.lock()?.rpc_hwm())
    }

    fn set_rpc_hwm(&mut self, core: &mut NodeCore, hwm: HighWaterMark) -> Result<()> {
        self.executor(core)?.lock()?.set_rpc_hwm(hwm)
    }

    fn action_hwm(&mut self, core: &mut NodeCore) -> Result<HighWaterMark> {
        Ok(self.executor(core)?.lock()?.action_hwm())
    }

    fn set_action_hwm(&mut self, core: &mut NodeCore, hwm: HighWaterMark) -> Result<()> {
        self.executor(core)?.lock()?.set_action_hwm(hwm)
    }

    fn client_rpc_hwm(&self) -> HighWaterMark {
        match &self.executor {
            Some(exec) => exec
                .lock()
                .map(|e| e.rpc_hwm())
                .unwrap_or(HighWaterMark::RPC),
            None => HighWaterMark::RPC,
        }
    }

    fn client_action_hwm(&self) -> HighWaterMark {
        match &self.executor {
            Some(exec) => exec
                .lock()
                .map(|e| e.action_hwm())
                .unwrap_or(HighWaterMark::ACTION),
            None => HighWaterMark::ACTION,
        }
    }

    fn publisher_hwm(&self) -> Result<Option<HighWaterMark>> {
        match &self.publisher {
            Some(pub_) => Ok(Some(pub_.high_water_mark()?)),
            None => Ok(None),
        }
    }

    fn set_publisher_hwm(&self, hwm: HighWaterMark) -> Result<()> {
        let Some(pub_) = self.publisher.as_ref() else {
            return Err(BusError::Protocol(
                "create_publisher() before set_publisher_hwm()".into(),
            ));
        };
        pub_.set_high_water_mark(hwm)
    }

    fn open_retained_publisher(
        &mut self,
        core: &mut NodeCore,
        topic: String,
        qos: QosProfile,
    ) -> Result<TopicPublisherRaw> {
        self.ensure_session(core)?;
        let endpoint = core.options.message_xsub_endpoint()?;
        let backend = RetainedPublisher::new(core.context.zmq(), &endpoint, &topic, qos.to_hwm())?;
        let topology = core.start_topology_guard("publisher", &topic);
        Ok(TopicPublisherRaw {
            backend: TopicPublisherBackend::Retained(Arc::new(backend)),
            topic,
            _topology: Some(topology),
        })
    }

    fn open_publisher(
        &mut self,
        core: &mut NodeCore,
        hwm: Option<HighWaterMark>,
    ) -> Result<TopicPublisherBackend> {
        self.ensure_bus_publisher(core, hwm)?;
        Ok(TopicPublisherBackend::Zmq(Arc::clone(
            self.publisher.as_ref().expect("publisher just ensured"),
        )))
    }

    fn subscribe(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        qos: Option<QosProfile>,
        callback: MessageCallback,
        group: CallbackGroup,
    ) -> Result<SubscriptionHandle> {
        self.ensure_subscriber(core)?;
        self.executor(core)?
            .lock()?
            .subscribe_with_qos(topic, callback, group, qos)
    }

    fn destroy_subscription(
        &mut self,
        core: &mut NodeCore,
        handle: SubscriptionHandle,
    ) -> Result<()> {
        self.executor(core)?.lock()?.destroy_subscription(handle)
    }

    fn create_timer(
        &mut self,
        core: &mut NodeCore,
        period: std::time::Duration,
        callback: TimerCallback,
        group: CallbackGroup,
    ) -> Result<TimerHandle> {
        self.executor(core)?
            .lock()?
            .create_timer(period, callback, group)
    }

    fn cancel_timer(&mut self, core: &mut NodeCore, handle: TimerHandle) -> Result<()> {
        self.executor(core)?.lock()?.cancel_timer(handle)
    }

    fn create_service(
        &mut self,
        core: &mut NodeCore,
        service_name: &str,
        handler: ServiceHandler,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
    ) -> Result<NodeService> {
        self.ensure_session(core)?;
        let endpoint = core.options.service_backend_endpoint()?;
        let group = core.callback_group(callback_group);
        let id = self.executor(core)?.lock()?.register_service(
            service_name,
            handler,
            group,
            Some(&endpoint),
            None,
            hwm,
        )?;
        let topology = core.start_topology_guard("service_server", service_name);
        core.topology_services.insert(id, topology);
        Ok(NodeService {
            id,
            service_name: service_name.to_string(),
        })
    }

    fn destroy_service(&mut self, core: &mut NodeCore, handle: &NodeService) -> Result<()> {
        core.topology_services.remove(&handle.id);
        self.executor(core)?.lock()?.destroy_service(handle.id)
    }

    fn open_service_client(
        &mut self,
        core: &mut NodeCore,
        service_name: &str,
        hwm: HighWaterMark,
    ) -> Result<NodeServiceClientRaw> {
        self.ensure_session(core)?;
        let topology = Some(core.start_topology_guard("service_client", service_name));
        let endpoint = core.options.service_frontend_endpoint()?;
        let console_url = core.console_url_opt(self.console_url_fallback(&core.options));
        Ok(NodeServiceClientRaw {
            inner: ServiceClientInner::Zmq(BusServiceClient::with_context_hwm(
                core.context.zmq(),
                Some(&endpoint),
                hwm,
            )?),
            service_name: service_name.to_string(),
            console_url,
            _topology: topology,
        })
    }

    fn create_action_server(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        handler: ActionGoalHandler,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
    ) -> Result<NodeActionServer> {
        self.finish_action_server(
            core,
            action_name,
            callback_group,
            hwm,
            |exec, group, endpoint, hwm| {
                exec.register_action(action_name, handler, group, Some(endpoint), None, hwm)
            },
        )
    }

    fn create_action_server_live(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        handler: ActionGoalLiveHandler,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
    ) -> Result<NodeActionServer> {
        self.finish_action_server(
            core,
            action_name,
            callback_group,
            hwm,
            |exec, group, endpoint, hwm| {
                exec.register_action_live(action_name, handler, group, Some(endpoint), None, hwm)
            },
        )
    }

    fn destroy_action_server(
        &mut self,
        core: &mut NodeCore,
        handle: &NodeActionServer,
    ) -> Result<()> {
        core.topology_actions.remove(&handle.id);
        self.executor(core)?
            .lock()?
            .destroy_action_server(handle.id)
    }

    fn open_action_client(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        hwm: HighWaterMark,
    ) -> Result<NodeActionClientRaw> {
        self.ensure_session(core)?;
        let topology = Some(core.start_topology_guard("action_client", action_name));
        let endpoint = core.options.action_frontend_endpoint()?;
        let console_url = core.console_url_opt(self.console_url_fallback(&core.options));
        Ok(NodeActionClientRaw {
            inner: ActionClientInner::Zmq {
                context: core.context.clone_zmq(),
                endpoint,
                hwm: Mutex::new(hwm),
            },
            action_name: action_name.to_string(),
            console_url,
            _topology: topology,
        })
    }

    fn connect_action_client(&mut self, core: &mut NodeCore) -> Result<()> {
        let endpoint = core.options.action_frontend_endpoint()?;
        self.executor(core)?
            .lock()?
            .connect_action_client(Some(&endpoint))
    }

    fn send_goal(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        body: &[u8],
        callback: ActionMessageCallback,
        goal_id: Option<&str>,
    ) -> Result<String> {
        self.executor(core)?
            .lock()?
            .send_goal(action_name, body, callback, goal_id)
    }

    fn cancel_goal(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        goal_id: &str,
        body: &[u8],
    ) -> Result<()> {
        self.executor(core)?
            .lock()?
            .cancel_goal(action_name, goal_id, body)
    }
}
