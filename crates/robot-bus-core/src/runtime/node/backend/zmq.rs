use std::sync::{Arc, Mutex, MutexGuard};

use crate::errors::{BusError, Result};
use crate::message_bus::{Publisher as BusPublisher, Subscriber as BusSubscriber};
use crate::runtime::callback_group::CallbackGroup;
use crate::runtime::executor::Executor;
use crate::runtime::executors::{ExecutorHandle, SingleThreadedExecutor};
use crate::runtime::qos::QosProfile;
use crate::runtime::queues::ActionMessageCallback;
use crate::runtime::registrations::{ActionGoalHandler, MessageCallback, ServiceHandler};
use crate::runtime::retained_topic::RetainedPublisher;
use crate::runtime::timers::SubscriptionHandle;
use crate::service_bus::ServiceIo;
use crate::zmq_helpers::HighWaterMark;

use super::super::NodeCore;
use super::super::action_clients::{ActionClientInner, NodeActionClientRaw, NodeActionServer};
use super::super::publishers::{TopicPublisherBackend, TopicPublisherRaw};
use super::super::service_clients::{NodeService, NodeServiceClientRaw, ServiceClientInner};

pub(in crate::runtime::node) struct ZmqBackend {
    executor: Option<ExecutorHandle>,
    /// Keeps a lazily created [`SingleThreadedExecutor`] alive for the simple path.
    owned_executor: Option<SingleThreadedExecutor>,
    publisher: Option<Arc<BusPublisher>>,
    subscriber_connected: bool,
    service_io: Option<ServiceIo>,
}

impl ZmqBackend {
    pub(super) fn new() -> Self {
        Self {
            executor: None,
            owned_executor: None,
            publisher: None,
            subscriber_connected: false,
            service_io: None,
        }
    }

    #[cfg(test)]
    pub(super) fn has_owned_executor(&self) -> bool {
        self.owned_executor.is_some()
    }

    pub(in crate::runtime::node) fn executor(&mut self, core: &NodeCore) -> &ExecutorHandle {
        if self.executor.is_none() {
            let exec = SingleThreadedExecutor::with_context(core.context.clone());
            let handle = exec.handle().clone();
            self.executor = Some(handle);
            self.owned_executor = Some(exec);
            core.install_reconnect_hook(self.executor.clone());
        }
        self.executor.as_ref().expect("executor attached above")
    }

    pub(in crate::runtime::node) fn lock(
        &mut self,
        core: &NodeCore,
    ) -> Result<MutexGuard<'_, Executor>> {
        self.executor(core).lock()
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
        if !self.subscriber_connected {
            let endpoint = core.options.message_xpub_endpoint()?;
            self.lock(core)?.connect_subscriber(Some(&endpoint))?;
            self.subscriber_connected = true;
        }
        Ok(())
    }

    pub(in crate::runtime::node) fn executor_handle(&self) -> Option<&ExecutorHandle> {
        self.executor.as_ref()
    }

    pub(super) fn attach_executor(&mut self, handle: ExecutorHandle) -> Result<()> {
        if self.executor.is_some() {
            return Err(BusError::Protocol(
                "node is already added to an executor".into(),
            ));
        }
        self.executor = Some(handle);
        Ok(())
    }

    pub(in crate::runtime::node) fn wait_for_message(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        timeout: Option<std::time::Duration>,
    ) -> Result<Option<Vec<u8>>> {
        core.ensure_connected()?;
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

    pub(in crate::runtime::node) fn client_rpc_hwm(&self) -> HighWaterMark {
        match &self.executor {
            Some(exec) => exec
                .lock()
                .map(|e| e.rpc_hwm())
                .unwrap_or(HighWaterMark::RPC),
            None => HighWaterMark::RPC,
        }
    }

    pub(in crate::runtime::node) fn client_action_hwm(&self) -> HighWaterMark {
        match &self.executor {
            Some(exec) => exec
                .lock()
                .map(|e| e.action_hwm())
                .unwrap_or(HighWaterMark::ACTION),
            None => HighWaterMark::ACTION,
        }
    }

    pub(in crate::runtime::node) fn publisher_hwm(&self) -> Result<Option<HighWaterMark>> {
        match &self.publisher {
            Some(pub_) => Ok(Some(pub_.high_water_mark()?)),
            None => Ok(None),
        }
    }

    pub(in crate::runtime::node) fn set_publisher_hwm(&self, hwm: HighWaterMark) -> Result<()> {
        let Some(pub_) = self.publisher.as_ref() else {
            return Err(BusError::Protocol(
                "create_publisher() before set_publisher_hwm()".into(),
            ));
        };
        pub_.set_high_water_mark(hwm)
    }

    pub(in crate::runtime::node) fn open_retained_publisher(
        &mut self,
        core: &mut NodeCore,
        topic: String,
        qos: QosProfile,
    ) -> Result<TopicPublisherRaw> {
        core.ensure_connected()?;
        let endpoint = core.options.message_xsub_endpoint()?;
        let backend = RetainedPublisher::new(core.context.zmq(), &endpoint, &topic, qos.to_hwm())?;
        let topology = core.start_topology_guard("publisher", &topic);
        Ok(TopicPublisherRaw {
            backend: TopicPublisherBackend::Retained(Arc::new(backend)),
            topic,
            _topology: Some(topology),
        })
    }

    pub(in crate::runtime::node) fn open_publisher(
        &mut self,
        core: &mut NodeCore,
        hwm: Option<HighWaterMark>,
    ) -> Result<TopicPublisherBackend> {
        self.ensure_bus_publisher(core, hwm)?;
        Ok(TopicPublisherBackend::Zmq(Arc::clone(
            self.publisher.as_ref().expect("publisher just ensured"),
        )))
    }

    pub(in crate::runtime::node) fn subscribe(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        qos: Option<QosProfile>,
        callback: MessageCallback,
        group: CallbackGroup,
    ) -> Result<SubscriptionHandle> {
        self.ensure_subscriber(core)?;
        self.lock(core)?
            .subscribe_with_qos(topic, callback, group, qos)
    }

    pub(in crate::runtime::node) fn create_service(
        &mut self,
        core: &mut NodeCore,
        service_name: &str,
        handler: ServiceHandler,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
    ) -> Result<NodeService> {
        core.ensure_connected()?;
        let endpoint = core.options.service_backend_endpoint()?;
        let group = core.callback_group(callback_group);
        let id = self.lock(core)?.register_service(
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

    pub(in crate::runtime::node) fn destroy_service(
        &mut self,
        core: &mut NodeCore,
        handle: &NodeService,
    ) -> Result<()> {
        core.topology_services.remove(&handle.id);
        self.lock(core)?.destroy_service(handle.id)
    }

    pub(in crate::runtime::node) fn close_service_clients(&mut self) {
        self.service_io.take();
    }

    pub(in crate::runtime::node) fn open_service_client(
        &mut self,
        core: &mut NodeCore,
        service_name: &str,
        hwm: HighWaterMark,
    ) -> Result<NodeServiceClientRaw> {
        if core.session.state() == crate::runtime::ConnectionState::Shutdown {
            return Err(BusError::Closed);
        }
        core.ensure_connected()?;
        let endpoint = core.options.service_frontend_endpoint()?;
        let topology = core.start_topology_guard("service_client", service_name);
        let context = core.context.zmq();
        if self.service_io.is_none() {
            self.service_io = Some(ServiceIo::start(context)?);
        }
        let client =
            self.service_io
                .as_ref()
                .unwrap()
                .open(context, endpoint, hwm, Some(topology))?;
        Ok(NodeServiceClientRaw {
            inner: ServiceClientInner::Zmq(client),
            service_name: service_name.to_string(),
            message_xpub: core.options.message_xpub.clone(),
            _topology: None,
        })
    }

    pub(in crate::runtime::node) fn create_action_server(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        handler: ActionGoalHandler,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
    ) -> Result<NodeActionServer> {
        core.ensure_connected()?;
        let endpoint = core.options.action_backend_endpoint()?;
        let group = core.callback_group(callback_group);
        let id = self.lock(core)?.register_action(
            action_name,
            handler,
            group,
            Some(&endpoint),
            None,
            hwm,
        )?;
        let topology = core.start_topology_guard("action_server", action_name);
        core.topology_actions.insert(id, topology);
        Ok(NodeActionServer {
            id,
            action_name: action_name.to_string(),
        })
    }

    pub(in crate::runtime::node) fn destroy_action_server(
        &mut self,
        core: &mut NodeCore,
        handle: &NodeActionServer,
    ) -> Result<()> {
        core.topology_actions.remove(&handle.id);
        self.lock(core)?.destroy_action_server(handle.id)
    }

    pub(in crate::runtime::node) fn open_action_client(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        hwm: HighWaterMark,
    ) -> Result<NodeActionClientRaw> {
        core.ensure_connected()?;
        let topology = Some(core.start_topology_guard("action_client", action_name));
        let endpoint = core.options.action_frontend_endpoint()?;
        Ok(NodeActionClientRaw {
            inner: ActionClientInner::Zmq {
                context: core.context.clone_zmq(),
                endpoint,
                hwm: Mutex::new(hwm),
            },
            action_name: action_name.to_string(),
            service_frontend: core.options.service_frontend.clone(),
            message_xpub: core.options.message_xpub.clone(),
            _topology: topology,
        })
    }

    pub(in crate::runtime::node) fn connect_action_client(
        &mut self,
        core: &mut NodeCore,
    ) -> Result<()> {
        let endpoint = core.options.action_frontend_endpoint()?;
        self.lock(core)?.connect_action_client(Some(&endpoint))
    }

    pub(in crate::runtime::node) fn send_goal(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        body: &[u8],
        callback: ActionMessageCallback,
        goal_id: Option<&str>,
    ) -> Result<String> {
        self.lock(core)?
            .send_goal(action_name, body, callback, goal_id)
    }

    pub(in crate::runtime::node) fn cancel_goal(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        goal_id: &str,
        body: &[u8],
    ) -> Result<()> {
        self.lock(core)?.cancel_goal(action_name, goal_id, body)
    }
}
