use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::errors::{BusError, Result};
use crate::runtime::callback_group::CallbackGroup;
use crate::runtime::node::NodeOptions;
use crate::runtime::qos::QosProfile;
use crate::runtime::registrations::MessageCallback;
use crate::runtime::retained_topic::is_internal_topic;
use crate::runtime::session::BrokerSession;
use crate::runtime::timers::SubscriptionHandle;
use crate::runtime::ws_runtime::WsRuntime;

use super::super::NodeCore;
use super::super::action_clients::{ActionClientInner, NodeActionClientRaw};
use super::super::publishers::TopicPublisherBackend;
use super::super::service_clients::{NodeServiceClientRaw, ServiceClientInner};

pub(in crate::runtime::node) struct WsBackend {
    runtime: Option<WsRuntime>,
}

impl WsBackend {
    pub(super) fn start(options: &NodeOptions, session: &BrokerSession) -> Self {
        Self {
            runtime: start_runtime(options, session),
        }
    }

    pub(in crate::runtime::node) fn runtime(&mut self, core: &NodeCore) -> Result<&WsRuntime> {
        if self.runtime.is_none() {
            let url = core.options.resolved_ws_url()?;
            self.runtime = Some(WsRuntime::new(url, Some(core.session.handle()))?);
        }
        Ok(self.runtime.as_ref().expect("ws runtime just created"))
    }
}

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

impl WsBackend {
    pub(in crate::runtime::node) fn shutdown(&self) {
        if let Some(ws) = &self.runtime {
            ws.shutdown();
        }
    }

    pub(in crate::runtime::node) fn open_publisher(
        &mut self,
        core: &mut NodeCore,
    ) -> Result<TopicPublisherBackend> {
        let ctx = self.runtime(core)?.client_context();
        Ok(TopicPublisherBackend::Ws(ctx))
    }

    pub(in crate::runtime::node) fn subscribe(
        &mut self,
        core: &mut NodeCore,
        topic: &str,
        qos: Option<QosProfile>,
        callback: MessageCallback,
        group: CallbackGroup,
    ) -> Result<SubscriptionHandle> {
        if qos.is_some_and(QosProfile::is_transient_local) {
            return Err(BusError::Protocol(
                "transient_local requires a native topic subscription".into(),
            ));
        }
        self.runtime(core)?.subscribe(topic, callback, group, qos)
    }

    pub(in crate::runtime::node) fn open_service_client(
        &mut self,
        core: &mut NodeCore,
        service_name: &str,
    ) -> Result<NodeServiceClientRaw> {
        core.ensure_connected()?;
        let topology = Some(core.start_topology_guard("service_client", service_name));
        let ctx = self.runtime(core)?.client_context();
        Ok(NodeServiceClientRaw {
            inner: ServiceClientInner::Ws(ctx),
            service_name: service_name.to_string(),
            message_xpub: None,
            _topology: topology,
        })
    }

    pub(in crate::runtime::node) fn open_action_client(
        &mut self,
        core: &mut NodeCore,
        action_name: &str,
    ) -> Result<NodeActionClientRaw> {
        core.ensure_connected()?;
        let topology = Some(core.start_topology_guard("action_client", action_name));
        let ctx = self.runtime(core)?.client_context();
        Ok(NodeActionClientRaw {
            inner: ActionClientInner::Ws(ctx),
            action_name: action_name.to_string(),
            service_frontend: None,
            message_xpub: None,
            _topology: topology,
        })
    }

    pub(in crate::runtime::node) fn wait_for_message(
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
        core.ensure_connected()?;
        if is_internal_topic(topic) {
            return Err(BusError::Protocol("reserved topic name".into()));
        }
        let topology = core.start_topology_guard("subscriber", topic);
        let runtime = self.runtime(core)?;
        let handle = runtime.subscribe(topic, cb, group, None)?;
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
                runtime.spin_once(Some(slice))?;
            } else {
                runtime.spin_once(Some(Duration::from_millis(50)))?;
            }
        }
        core.topology_subscriptions.remove(&handle.id());
        let _ = runtime.destroy_subscription(handle);
        let payload = slot
            .lock()
            .map_err(|_| BusError::Protocol("wait_for_message mutex poisoned".into()))?
            .take();
        Ok(payload)
    }
}
