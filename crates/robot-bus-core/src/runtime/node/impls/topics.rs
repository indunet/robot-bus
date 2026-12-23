use std::marker::PhantomData;
use std::sync::Arc;
use std::time::Duration;

use crate::errors::{BusError, Result};
use crate::runtime::callback_group::CallbackGroup;
use crate::runtime::qos::QosProfile;
use crate::runtime::registrations::MessageCallback;
use crate::runtime::retained_topic::is_internal_topic;
use crate::runtime::timers::{SubscriptionHandle, TimerCallback, TimerHandle};
use crate::typed::WireMessage;
use crate::zmq_helpers::HighWaterMark;

use super::super::Node;
use super::super::NodeTransport;
use super::super::publishers::{TopicPublisher, TopicPublisherRaw};

impl Node {
    /// Create a typed topic publisher (ROS 2 `create_publisher`).
    ///
    /// Uses the node's stream HWM default on first PUB connect. Prefer
    /// [`create_publisher_with_qos`](Self::create_publisher_with_qos) to set KeepLast depth.
    ///
    /// Multiple publishers on the same node share one bus PUB socket.
    /// Best-effort registers `topic → M::wire_type_name()` with the broker console.
    pub fn create_publisher<M: WireMessage>(
        &mut self,
        topic: impl Into<String>,
    ) -> Result<TopicPublisher<M>> {
        let topic = topic.into();
        let pub_ = TopicPublisher {
            inner: self.create_publisher_raw(topic.clone())?,
            _marker: PhantomData,
        };
        self.note_topic_type::<M>(&topic);
        Ok(pub_)
    }

    /// Create a typed topic publisher with topic QoS (KeepLast depth → HWM).
    ///
    /// Topic reliability is always best-effort.
    pub fn create_publisher_with_qos<M: WireMessage>(
        &mut self,
        topic: impl Into<String>,
        qos: QosProfile,
    ) -> Result<TopicPublisher<M>> {
        let topic = topic.into();
        let pub_ = TopicPublisher {
            inner: self.create_publisher_raw_with_qos(topic.clone(), qos)?,
            _marker: PhantomData,
        };
        self.note_topic_type::<M>(&topic);
        Ok(pub_)
    }

    /// Create a raw-bytes topic publisher (inherits node stream HWM).
    pub fn create_publisher_raw(&mut self, topic: impl Into<String>) -> Result<TopicPublisherRaw> {
        self.create_publisher_raw_with_hwm(topic, None)
    }

    /// Create a raw-bytes topic publisher with topic QoS.
    pub fn create_publisher_raw_with_qos(
        &mut self,
        topic: impl Into<String>,
        qos: QosProfile,
    ) -> Result<TopicPublisherRaw> {
        if qos.is_transient_local() {
            let NodeTransport::Zmq(zmq) = &mut self.backend else {
                return Err(BusError::Protocol(
                    "transient_local requires a native topic publisher".into(),
                ));
            };
            return zmq.open_retained_publisher(&mut self.core, topic.into(), qos);
        }
        self.create_publisher_raw_with_hwm(topic, Some(qos.to_hwm()))
    }

    /// Like [`create_publisher_raw`](Self::create_publisher_raw), optionally setting HWM
    /// on first socket connect. Prefer [`create_publisher_raw_with_qos`] for topic depth.
    pub fn create_publisher_raw_with_hwm(
        &mut self,
        topic: impl Into<String>,
        hwm: Option<HighWaterMark>,
    ) -> Result<TopicPublisherRaw> {
        let topic = topic.into();
        if is_internal_topic(&topic) {
            return Err(BusError::Protocol("reserved topic name".into()));
        }
        self.core.ensure_connected()?;
        let topology = Some(self.core.start_topology_guard("publisher", &topic));
        let backend = match &mut self.backend {
            NodeTransport::Zmq(zmq) => zmq.open_publisher(&mut self.core, hwm)?,
            NodeTransport::Ws(ws) => ws.open_publisher(&mut self.core)?,
        };
        Ok(TopicPublisherRaw {
            backend,
            topic,
            _topology: topology,
        })
    }

    /// Like [`create_publisher`](Self::create_publisher), setting HWM on first socket connect.
    /// Prefer [`create_publisher_with_qos`](Self::create_publisher_with_qos) for topic depth.
    pub fn create_publisher_with_hwm<M: WireMessage>(
        &mut self,
        topic: impl Into<String>,
        hwm: HighWaterMark,
    ) -> Result<TopicPublisher<M>> {
        let topic = topic.into();
        let pub_ = TopicPublisher {
            inner: self.create_publisher_raw_with_hwm(topic.clone(), Some(hwm))?,
            _marker: PhantomData,
        };
        self.note_topic_type::<M>(&topic);
        Ok(pub_)
    }

    fn note_topic_type<M: WireMessage>(&self, topic: &str) {
        if let Some(name) = M::wire_type_name() {
            self.remember_topic_type(topic, &name);
        }
    }

    /// Current shared publisher HWM, if any publisher was created.
    pub fn publisher_hwm(&self) -> Result<Option<HighWaterMark>> {
        match &self.backend {
            NodeTransport::Zmq(zmq) => zmq.publisher_hwm(),
            NodeTransport::Ws(_) => Ok(None),
        }
    }

    /// Update shared publisher HWM (error if no publisher created yet).
    pub fn set_publisher_hwm(&self, hwm: HighWaterMark) -> Result<()> {
        match &self.backend {
            NodeTransport::Zmq(zmq) => zmq.set_publisher_hwm(hwm),
            NodeTransport::Ws(_) => Err(BusError::Protocol(
                "create_publisher() before set_publisher_hwm()".into(),
            )),
        }
    }

    pub fn stream_hwm(&mut self) -> Result<HighWaterMark> {
        match &mut self.backend {
            NodeTransport::Zmq(zmq) => Ok(zmq.lock(&self.core)?.stream_hwm()),
            NodeTransport::Ws(_) => Ok(HighWaterMark::STREAM),
        }
    }

    pub fn set_stream_hwm(&mut self, hwm: HighWaterMark) -> Result<()> {
        match &mut self.backend {
            NodeTransport::Zmq(zmq) => zmq.lock(&self.core)?.set_stream_hwm(hwm),
            NodeTransport::Ws(_) => Err(BusError::Protocol(
                "set_stream_hwm is not available in WebSocket RPC node mode".into(),
            )),
        }
    }

    pub fn rpc_hwm(&mut self) -> Result<HighWaterMark> {
        match &mut self.backend {
            NodeTransport::Zmq(zmq) => Ok(zmq.lock(&self.core)?.rpc_hwm()),
            NodeTransport::Ws(_) => Ok(HighWaterMark::RPC),
        }
    }

    pub fn set_rpc_hwm(&mut self, hwm: HighWaterMark) -> Result<()> {
        match &mut self.backend {
            NodeTransport::Zmq(zmq) => zmq.lock(&self.core)?.set_rpc_hwm(hwm),
            NodeTransport::Ws(_) => Err(BusError::Protocol(
                "set_rpc_hwm is not available in WebSocket RPC node mode".into(),
            )),
        }
    }

    pub fn action_hwm(&mut self) -> Result<HighWaterMark> {
        match &mut self.backend {
            NodeTransport::Zmq(zmq) => Ok(zmq.lock(&self.core)?.action_hwm()),
            NodeTransport::Ws(_) => Ok(HighWaterMark::ACTION),
        }
    }

    pub fn set_action_hwm(&mut self, hwm: HighWaterMark) -> Result<()> {
        match &mut self.backend {
            NodeTransport::Zmq(zmq) => zmq.lock(&self.core)?.set_action_hwm(hwm),
            NodeTransport::Ws(_) => Err(BusError::Protocol(
                "set_action_hwm is not available in WebSocket RPC node mode".into(),
            )),
        }
    }

    /// Subscribe with a protobuf-typed callback (ROS 2 `create_subscription`).
    ///
    /// Native subscriptions default to 8 pending samples per subscription. Use
    /// [`create_subscription_with_qos`](Self::create_subscription_with_qos) to
    /// choose a different subscription history depth.
    ///
    /// Decode failures are skipped (logged). `callback_group: None` uses the
    /// node's default mutually exclusive group.
    /// Best-effort registers `topic → M::wire_type_name()` with the broker console.
    pub fn create_subscription<M, F>(
        &mut self,
        topic: &str,
        callback: F,
        callback_group: Option<&CallbackGroup>,
    ) -> Result<SubscriptionHandle>
    where
        M: WireMessage,
        F: Fn(M) + Send + Sync + 'static,
    {
        let group = self.core.callback_group(callback_group);
        let topic_name = topic.to_string();
        let cb: MessageCallback = Arc::new(move |payload| match M::from_wire(payload) {
            Ok(msg) => callback(msg),
            Err(err) => log::warn!("typed subscription decode failed on {topic_name}: {err}"),
        });
        let handle = self.create_subscription_raw(topic, cb, Some(&group))?;
        self.note_topic_type::<M>(topic);
        Ok(handle)
    }

    /// Subscribe with topic QoS (KeepLast depth).
    ///
    /// Depth bounds pending callbacks for this subscription. On WebSocket it
    /// also sizes the server-to-client queue. Topic delivery is best-effort.
    pub fn create_subscription_with_qos<M, F>(
        &mut self,
        topic: &str,
        qos: QosProfile,
        callback: F,
        callback_group: Option<&CallbackGroup>,
    ) -> Result<SubscriptionHandle>
    where
        M: WireMessage,
        F: Fn(M) + Send + Sync + 'static,
    {
        let group = self.core.callback_group(callback_group);
        let topic_name = topic.to_string();
        let cb: MessageCallback = Arc::new(move |payload| match M::from_wire(payload) {
            Ok(msg) => callback(msg),
            Err(err) => log::warn!("typed subscription decode failed on {topic_name}: {err}"),
        });
        let handle = self.create_subscription_raw_with_qos(topic, qos, cb, Some(&group))?;
        self.note_topic_type::<M>(topic);
        Ok(handle)
    }

    /// Subscribe with a raw-bytes callback (does not change stream HWM).
    pub fn create_subscription_raw(
        &mut self,
        topic: &str,
        callback: MessageCallback,
        callback_group: Option<&CallbackGroup>,
    ) -> Result<SubscriptionHandle> {
        self.create_subscription_raw_inner(topic, None, callback, callback_group)
    }

    /// Subscribe with a raw-bytes callback and topic QoS (KeepLast depth).
    ///
    /// Depth bounds this subscription's pending queue.
    pub fn create_subscription_raw_with_qos(
        &mut self,
        topic: &str,
        qos: QosProfile,
        callback: MessageCallback,
        callback_group: Option<&CallbackGroup>,
    ) -> Result<SubscriptionHandle> {
        self.create_subscription_raw_inner(topic, Some(qos), callback, callback_group)
    }

    fn create_subscription_raw_inner(
        &mut self,
        topic: &str,
        qos: Option<QosProfile>,
        callback: MessageCallback,
        callback_group: Option<&CallbackGroup>,
    ) -> Result<SubscriptionHandle> {
        let group = self.core.callback_group(callback_group);
        self.core.ensure_connected()?;
        crate::message_bus::validate_subscription_filter(topic)?;
        if is_internal_topic(topic) {
            return Err(BusError::Protocol("reserved topic name".into()));
        }
        let topology = self.core.start_topology_guard("subscriber", topic);
        let handle = match &mut self.backend {
            NodeTransport::Zmq(zmq) => {
                zmq.subscribe(&mut self.core, topic, qos, callback, group)?
            }
            NodeTransport::Ws(ws) => ws.subscribe(&mut self.core, topic, qos, callback, group)?,
        };
        self.core
            .topology_subscriptions
            .insert(handle.id(), topology);
        Ok(handle)
    }

    /// Destroy a subscription created by [`create_subscription`](Self::create_subscription)
    /// / raw variants. Same `start()` constraint as [`cancel_timer`](Self::cancel_timer).
    pub fn destroy_subscription(&mut self, handle: SubscriptionHandle) -> Result<()> {
        self.core.topology_subscriptions.remove(&handle.id());
        match &mut self.backend {
            NodeTransport::Zmq(zmq) => zmq.lock(&self.core)?.destroy_subscription(handle),
            NodeTransport::Ws(ws) => ws.runtime(&self.core)?.destroy_subscription(handle),
        }
    }

    /// Periodic timer (ROS 2 `create_timer`).
    ///
    /// `callback_group: None` → default mutually exclusive group.
    pub fn create_timer(
        &mut self,
        period: Duration,
        callback: TimerCallback,
        callback_group: Option<&CallbackGroup>,
    ) -> Result<TimerHandle> {
        let group = self.core.callback_group(callback_group);
        match &mut self.backend {
            NodeTransport::Zmq(zmq) => zmq.lock(&self.core)?.create_timer(period, callback, group),
            NodeTransport::Ws(ws) => ws
                .runtime(&self.core)?
                .create_timer(period, callback, group),
        }
    }

    /// Alias for [`create_timer`](Self::create_timer) (ROS 2 `create_wall_timer`).
    pub fn create_wall_timer(
        &mut self,
        period: Duration,
        callback: TimerCallback,
        callback_group: Option<&CallbackGroup>,
    ) -> Result<TimerHandle> {
        self.create_timer(period, callback, callback_group)
    }

    pub fn cancel_timer(&mut self, handle: TimerHandle) -> Result<()> {
        match &mut self.backend {
            NodeTransport::Zmq(zmq) => zmq.lock(&self.core)?.cancel_timer(handle),
            NodeTransport::Ws(ws) => ws.runtime(&self.core)?.cancel_timer(handle),
        }
    }
}
