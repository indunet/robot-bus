//! Transport behind a [`Node`](super::Node): ZMQ executor or WebSocket RPC.
//!
//! [`Node`](super::Node) delegates every transport operation here. Adding another
//! transport means a new [`NodeBackend`] impl and one arm in the `forward` macro.

mod ws;
mod zmq;

use std::time::Duration;

use crate::errors::Result;
use crate::runtime::callback_group::CallbackGroup;
use crate::runtime::executor::ShutdownHandle;
use crate::runtime::executors::ExecutorHandle;
use crate::runtime::node::NodeOptions;
use crate::runtime::qos::QosProfile;
use crate::runtime::queues::ActionMessageCallback;
use crate::runtime::registrations::{
    ActionGoalHandler, ActionGoalLiveHandler, MessageCallback, ServiceHandler,
};
use crate::runtime::timers::{SubscriptionHandle, TimerCallback, TimerHandle};
use crate::zmq_helpers::HighWaterMark;

use super::NodeCore;
use super::action_clients::{NodeActionClientRaw, NodeActionServer};
use super::publishers::{TopicPublisherBackend, TopicPublisherRaw};
use super::service_clients::{NodeService, NodeServiceClientRaw};

pub(in crate::runtime::node) trait NodeBackend {
    /// When true, `create_*` waits for the broker session even if ZMQ endpoints
    /// are already filled. WebSocket always waits; ZMQ waits only while discovery
    /// still has to fill endpoints.
    fn must_wait_for_session(&self, options: &NodeOptions) -> bool;

    fn ensure_session(&self, core: &mut NodeCore) -> Result<()> {
        core.ensure_connected(|opts| self.must_wait_for_session(opts))
    }

    fn console_url_fallback(&self, options: &NodeOptions) -> Option<String>;

    fn executor_handle(&self) -> Option<&ExecutorHandle>;

    fn attach_executor(&mut self, handle: ExecutorHandle) -> Result<()>;

    fn shutdown_handle(&mut self, core: &mut NodeCore) -> Result<ShutdownHandle>;
    fn shutdown_transport(&mut self, core: &mut NodeCore) -> Result<()>;
    fn spin_once(&mut self, core: &mut NodeCore, timeout: Option<Duration>) -> Result<bool>;
    fn spin_some(&mut self, core: &mut NodeCore, timeout: Option<Duration>) -> Result<()>;
    fn spin(&mut self, core: &mut NodeCore) -> Result<()>;
    fn start(&mut self, core: &mut NodeCore) -> Result<()>;
    fn stop(&mut self, core: &mut NodeCore) -> Result<()>;
    fn wait(&mut self, core: &mut NodeCore) -> Result<()>;

    fn wait_for_message(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        timeout: Option<Duration>,
    ) -> Result<Option<Vec<u8>>>;

    fn stream_hwm(&mut self, core: &mut NodeCore) -> Result<HighWaterMark>;
    fn set_stream_hwm(&mut self, core: &mut NodeCore, hwm: HighWaterMark) -> Result<()>;
    fn rpc_hwm(&mut self, core: &mut NodeCore) -> Result<HighWaterMark>;
    fn set_rpc_hwm(&mut self, core: &mut NodeCore, hwm: HighWaterMark) -> Result<()>;
    fn action_hwm(&mut self, core: &mut NodeCore) -> Result<HighWaterMark>;
    fn set_action_hwm(&mut self, core: &mut NodeCore, hwm: HighWaterMark) -> Result<()>;
    fn client_rpc_hwm(&self) -> HighWaterMark;
    fn client_action_hwm(&self) -> HighWaterMark;
    fn publisher_hwm(&self) -> Result<Option<HighWaterMark>>;
    fn set_publisher_hwm(&self, hwm: HighWaterMark) -> Result<()>;

    fn open_retained_publisher(
        &mut self,
        core: &mut NodeCore,
        topic: String,
        qos: QosProfile,
    ) -> Result<TopicPublisherRaw>;
    fn open_publisher(
        &mut self,
        core: &mut NodeCore,
        hwm: Option<HighWaterMark>,
    ) -> Result<TopicPublisherBackend>;

    fn subscribe(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        qos: Option<QosProfile>,
        callback: MessageCallback,
        group: CallbackGroup,
    ) -> Result<SubscriptionHandle>;
    fn destroy_subscription(
        &mut self,
        core: &mut NodeCore,
        handle: SubscriptionHandle,
    ) -> Result<()>;
    fn create_timer(
        &mut self,
        core: &mut NodeCore,
        period: Duration,
        callback: TimerCallback,
        group: CallbackGroup,
    ) -> Result<TimerHandle>;
    fn cancel_timer(&mut self, core: &mut NodeCore, handle: TimerHandle) -> Result<()>;

    fn create_service(
        &mut self,
        core: &mut NodeCore,
        service_name: &str,
        handler: ServiceHandler,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
    ) -> Result<NodeService>;
    fn destroy_service(&mut self, core: &mut NodeCore, handle: &NodeService) -> Result<()>;
    fn open_service_client(
        &mut self,
        core: &mut NodeCore,
        service_name: &str,
        hwm: HighWaterMark,
    ) -> Result<NodeServiceClientRaw>;

    fn create_action_server(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        handler: ActionGoalHandler,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
    ) -> Result<NodeActionServer>;
    fn create_action_server_live(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        handler: ActionGoalLiveHandler,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
    ) -> Result<NodeActionServer>;
    fn destroy_action_server(
        &mut self,
        core: &mut NodeCore,
        handle: &NodeActionServer,
    ) -> Result<()>;
    fn open_action_client(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        hwm: HighWaterMark,
    ) -> Result<NodeActionClientRaw>;
    fn connect_action_client(&mut self, core: &mut NodeCore) -> Result<()>;
    fn send_goal(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        body: &[u8],
        callback: ActionMessageCallback,
        goal_id: Option<&str>,
    ) -> Result<String>;
    fn cancel_goal(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        goal_id: &str,
        body: &[u8],
    ) -> Result<()>;
}

/// Active transport. Constructed once from [`NodeOptions::is_ws`](NodeOptions::is_ws).
pub(super) enum NodeTransport {
    Zmq(zmq::ZmqBackend),
    Ws(ws::WsBackend),
}

impl NodeTransport {
    pub(super) fn start(
        options: &NodeOptions,
        session: &super::super::session::BrokerSession,
    ) -> Self {
        if options.is_ws() {
            Self::Ws(ws::WsBackend::start(options, session))
        } else {
            Self::Zmq(zmq::ZmqBackend::new())
        }
    }

    #[cfg(test)]
    pub(super) fn has_owned_executor(&self) -> bool {
        match self {
            Self::Zmq(inner) => inner.has_owned_executor(),
            Self::Ws(_) => false,
        }
    }
}

macro_rules! forward {
    ($self:ident, $method:ident ( $($arg:expr),* $(,)? )) => {
        match $self {
            NodeTransport::Zmq(inner) => inner.$method($($arg),*),
            NodeTransport::Ws(inner) => inner.$method($($arg),*),
        }
    };
}

impl NodeBackend for NodeTransport {
    fn must_wait_for_session(&self, options: &NodeOptions) -> bool {
        forward!(self, must_wait_for_session(options))
    }

    fn console_url_fallback(&self, options: &NodeOptions) -> Option<String> {
        forward!(self, console_url_fallback(options))
    }

    fn executor_handle(&self) -> Option<&ExecutorHandle> {
        forward!(self, executor_handle())
    }

    fn attach_executor(&mut self, handle: ExecutorHandle) -> Result<()> {
        forward!(self, attach_executor(handle))
    }

    fn shutdown_handle(&mut self, core: &mut NodeCore) -> Result<ShutdownHandle> {
        forward!(self, shutdown_handle(core))
    }

    fn shutdown_transport(&mut self, core: &mut NodeCore) -> Result<()> {
        forward!(self, shutdown_transport(core))
    }

    fn spin_once(&mut self, core: &mut NodeCore, timeout: Option<Duration>) -> Result<bool> {
        forward!(self, spin_once(core, timeout))
    }

    fn spin_some(&mut self, core: &mut NodeCore, timeout: Option<Duration>) -> Result<()> {
        forward!(self, spin_some(core, timeout))
    }

    fn spin(&mut self, core: &mut NodeCore) -> Result<()> {
        forward!(self, spin(core))
    }

    fn start(&mut self, core: &mut NodeCore) -> Result<()> {
        forward!(self, start(core))
    }

    fn stop(&mut self, core: &mut NodeCore) -> Result<()> {
        forward!(self, stop(core))
    }

    fn wait(&mut self, core: &mut NodeCore) -> Result<()> {
        forward!(self, wait(core))
    }

    fn wait_for_message(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        timeout: Option<Duration>,
    ) -> Result<Option<Vec<u8>>> {
        forward!(self, wait_for_message(core, topic, timeout))
    }

    fn stream_hwm(&mut self, core: &mut NodeCore) -> Result<HighWaterMark> {
        forward!(self, stream_hwm(core))
    }

    fn set_stream_hwm(&mut self, core: &mut NodeCore, hwm: HighWaterMark) -> Result<()> {
        forward!(self, set_stream_hwm(core, hwm))
    }

    fn rpc_hwm(&mut self, core: &mut NodeCore) -> Result<HighWaterMark> {
        forward!(self, rpc_hwm(core))
    }

    fn set_rpc_hwm(&mut self, core: &mut NodeCore, hwm: HighWaterMark) -> Result<()> {
        forward!(self, set_rpc_hwm(core, hwm))
    }

    fn action_hwm(&mut self, core: &mut NodeCore) -> Result<HighWaterMark> {
        forward!(self, action_hwm(core))
    }

    fn set_action_hwm(&mut self, core: &mut NodeCore, hwm: HighWaterMark) -> Result<()> {
        forward!(self, set_action_hwm(core, hwm))
    }

    fn client_rpc_hwm(&self) -> HighWaterMark {
        forward!(self, client_rpc_hwm())
    }

    fn client_action_hwm(&self) -> HighWaterMark {
        forward!(self, client_action_hwm())
    }

    fn publisher_hwm(&self) -> Result<Option<HighWaterMark>> {
        forward!(self, publisher_hwm())
    }

    fn set_publisher_hwm(&self, hwm: HighWaterMark) -> Result<()> {
        forward!(self, set_publisher_hwm(hwm))
    }

    fn open_retained_publisher(
        &mut self,
        core: &mut NodeCore,
        topic: String,
        qos: QosProfile,
    ) -> Result<TopicPublisherRaw> {
        forward!(self, open_retained_publisher(core, topic, qos))
    }

    fn open_publisher(
        &mut self,
        core: &mut NodeCore,
        hwm: Option<HighWaterMark>,
    ) -> Result<TopicPublisherBackend> {
        forward!(self, open_publisher(core, hwm))
    }

    fn subscribe(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        qos: Option<QosProfile>,
        callback: MessageCallback,
        group: CallbackGroup,
    ) -> Result<SubscriptionHandle> {
        forward!(self, subscribe(core, topic, qos, callback, group))
    }

    fn destroy_subscription(
        &mut self,
        core: &mut NodeCore,
        handle: SubscriptionHandle,
    ) -> Result<()> {
        forward!(self, destroy_subscription(core, handle))
    }

    fn create_timer(
        &mut self,
        core: &mut NodeCore,
        period: Duration,
        callback: TimerCallback,
        group: CallbackGroup,
    ) -> Result<TimerHandle> {
        forward!(self, create_timer(core, period, callback, group))
    }

    fn cancel_timer(&mut self, core: &mut NodeCore, handle: TimerHandle) -> Result<()> {
        forward!(self, cancel_timer(core, handle))
    }

    fn create_service(
        &mut self,
        core: &mut NodeCore,
        service_name: &str,
        handler: ServiceHandler,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
    ) -> Result<NodeService> {
        forward!(
            self,
            create_service(core, service_name, handler, callback_group, hwm)
        )
    }

    fn destroy_service(&mut self, core: &mut NodeCore, handle: &NodeService) -> Result<()> {
        forward!(self, destroy_service(core, handle))
    }

    fn open_service_client(
        &mut self,
        core: &mut NodeCore,
        service_name: &str,
        hwm: HighWaterMark,
    ) -> Result<NodeServiceClientRaw> {
        forward!(self, open_service_client(core, service_name, hwm))
    }

    fn create_action_server(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        handler: ActionGoalHandler,
        callback_group: Option<&CallbackGroup>,
        hwm: Option<HighWaterMark>,
    ) -> Result<NodeActionServer> {
        forward!(
            self,
            create_action_server(core, action_name, handler, callback_group, hwm)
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
        forward!(
            self,
            create_action_server_live(core, action_name, handler, callback_group, hwm)
        )
    }

    fn destroy_action_server(
        &mut self,
        core: &mut NodeCore,
        handle: &NodeActionServer,
    ) -> Result<()> {
        forward!(self, destroy_action_server(core, handle))
    }

    fn open_action_client(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        hwm: HighWaterMark,
    ) -> Result<NodeActionClientRaw> {
        forward!(self, open_action_client(core, action_name, hwm))
    }

    fn connect_action_client(&mut self, core: &mut NodeCore) -> Result<()> {
        forward!(self, connect_action_client(core))
    }

    fn send_goal(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        body: &[u8],
        callback: ActionMessageCallback,
        goal_id: Option<&str>,
    ) -> Result<String> {
        forward!(self, send_goal(core, action_name, body, callback, goal_id))
    }

    fn cancel_goal(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
        goal_id: &str,
        body: &[u8],
    ) -> Result<()> {
        forward!(self, cancel_goal(core, action_name, goal_id, body))
    }
}
