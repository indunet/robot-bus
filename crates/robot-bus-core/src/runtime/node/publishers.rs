use std::marker::PhantomData;
use std::sync::Arc;

use crate::typed::WireMessage;

use crate::errors::{BusError, Result};
use crate::message_bus::Publisher as BusPublisher;
use crate::runtime::retained_topic::RetainedPublisher;
use crate::runtime::topology_register::TopologyEndpointGuard;
#[cfg(feature = "ws")]
use crate::runtime::ws_runtime::WsClientContext;
use crate::zmq_helpers::HighWaterMark;

/// Raw (opaque bytes) publisher from [`Node::create_publisher_raw`].
///
/// ZMQ mode shares one underlying bus PUB socket per node; WebSocket RPC mode issues
/// unary `Publish` RPCs. Each handle remembers its topic.
///
/// Topology registration is shared across clones and unregistered when the last
/// handle drops.
#[derive(Clone)]
pub struct TopicPublisherRaw {
    pub(super) backend: TopicPublisherBackend,
    pub(super) topic: String,
    /// Best-effort console topology registration (kept alive while handles exist).
    pub(super) _topology: Option<Arc<TopologyEndpointGuard>>,
}

#[derive(Clone)]
pub(super) enum TopicPublisherBackend {
    Zmq(Arc<BusPublisher>),
    Retained(Arc<RetainedPublisher>),
    #[cfg(feature = "ws")]
    Ws(WsClientContext),
}

impl TopicPublisherRaw {
    pub fn topic(&self) -> &str {
        &self.topic
    }

    pub fn publish(&self, payload: &[u8]) -> Result<()> {
        match &self.backend {
            TopicPublisherBackend::Zmq(inner) => inner.publish(&self.topic, payload),
            TopicPublisherBackend::Retained(inner) => inner.publish(payload),
            #[cfg(feature = "ws")]
            TopicPublisherBackend::Ws(ctx) => ctx.publish(&self.topic, payload),
        }
    }

    /// Publish an owned payload. Native streaming topics can hand large
    /// buffers to ZeroMQ without a copy; other backends use the borrowed path.
    pub fn publish_owned(&self, payload: Vec<u8>) -> Result<()> {
        match &self.backend {
            TopicPublisherBackend::Zmq(inner) => inner.publish_owned(&self.topic, payload),
            _ => self.publish(&payload),
        }
    }

    pub fn high_water_mark(&self) -> Result<HighWaterMark> {
        match &self.backend {
            TopicPublisherBackend::Zmq(inner) => inner.high_water_mark(),
            TopicPublisherBackend::Retained(inner) => inner.high_water_mark(),
            #[cfg(feature = "ws")]
            TopicPublisherBackend::Ws(_) => Ok(HighWaterMark::STREAM),
        }
    }

    pub fn set_high_water_mark(&self, hwm: HighWaterMark) -> Result<()> {
        match &self.backend {
            TopicPublisherBackend::Zmq(inner) => inner.set_high_water_mark(hwm),
            TopicPublisherBackend::Retained(inner) => inner.set_high_water_mark(hwm),
            #[cfg(feature = "ws")]
            TopicPublisherBackend::Ws(_) => Err(BusError::Protocol(
                "set_high_water_mark is not available for WebSocket RPC publishers".into(),
            )),
        }
    }

    /// Milliseconds; `0` fails immediately when the send HWM is full (drop newest).
    pub fn set_send_timeout_ms(&self, ms: i32) -> Result<()> {
        match &self.backend {
            TopicPublisherBackend::Zmq(inner) => inner.set_send_timeout_ms(ms),
            TopicPublisherBackend::Retained(inner) => inner.set_send_timeout_ms(ms),
            #[cfg(feature = "ws")]
            TopicPublisherBackend::Ws(_) => Ok(()),
        }
    }
}

/// Typed topic publisher returned by [`Node::create_publisher`] (ROS 2 style).
#[derive(Clone)]
pub struct TopicPublisher<M: WireMessage> {
    pub(super) inner: TopicPublisherRaw,
    pub(super) _marker: PhantomData<M>,
}

impl<M: WireMessage> TopicPublisher<M> {
    pub fn topic(&self) -> &str {
        self.inner.topic()
    }

    /// Serialize and publish a borrowed message. Native `inproc` publishers
    /// can hand large serialized buffers directly to ZeroMQ.
    pub fn publish(&self, msg: &M) -> Result<()> {
        let payload = msg.to_wire();
        match &self.inner.backend {
            TopicPublisherBackend::Zmq(inner) if inner.endpoint().starts_with("inproc://") => {
                // The transport applies the size threshold. Only the encoded
                // buffer is transferred; the caller still owns `msg`.
                inner.publish_owned(&self.inner.topic, payload)
            }
            _ => self.inner.publish(&payload),
        }
    }

    pub fn high_water_mark(&self) -> Result<HighWaterMark> {
        self.inner.high_water_mark()
    }

    pub fn set_high_water_mark(&self, hwm: HighWaterMark) -> Result<()> {
        self.inner.set_high_water_mark(hwm)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::typed::WireError;
    use crate::zmq::{Context, SocketType};

    struct TestMessage {
        bytes: Vec<u8>,
        encoded_address: AtomicUsize,
    }

    impl WireMessage for TestMessage {
        fn to_wire(&self) -> Vec<u8> {
            let bytes = self.bytes.clone();
            self.encoded_address
                .store(bytes.as_ptr() as usize, Ordering::Relaxed);
            bytes
        }

        fn from_wire(bytes: &[u8]) -> std::result::Result<Self, WireError> {
            Ok(Self {
                bytes: bytes.to_vec(),
                encoded_address: AtomicUsize::new(0),
            })
        }
    }

    #[test]
    fn typed_inproc_transfers_the_encoded_buffer_at_the_size_threshold() {
        let ctx = Context::new();
        let endpoint = "inproc://typed-publisher-buffer-test";
        let subscriber = ctx.socket(SocketType::SUB).unwrap();
        subscriber.set_subscribe(b"/test").unwrap();
        subscriber.set_rcvtimeo(100).unwrap();
        subscriber.bind(endpoint).unwrap();
        let bus =
            BusPublisher::with_context_hwm(&ctx, Some(endpoint), HighWaterMark::STREAM).unwrap();
        let connected = (0..20).any(|_| {
            bus.publish("/test", b"ready").unwrap();
            subscriber.recv_topic(0).is_ok()
        });
        assert!(connected, "subscription was not propagated");
        let publisher = TopicPublisher {
            inner: TopicPublisherRaw {
                backend: TopicPublisherBackend::Zmq(Arc::new(bus)),
                topic: "/test".into(),
                _topology: None,
            },
            _marker: PhantomData,
        };

        for (size, transferred) in [(64 * 1024 - 1, false), (64 * 1024, true)] {
            let mut msg = TestMessage {
                bytes: vec![42; size],
                encoded_address: AtomicUsize::new(0),
            };
            publisher.publish(&msg).unwrap();
            msg.bytes[0] = 9;

            let received = loop {
                let (_, received) = subscriber.recv_topic(0).unwrap().unwrap();
                if received.as_bytes() != b"ready" {
                    break received;
                }
            };
            let bytes = received.as_bytes();
            assert_eq!(bytes.len(), size);
            assert!(bytes.iter().all(|&byte| byte == 42));
            let same_address =
                bytes.as_ptr() as usize == msg.encoded_address.load(Ordering::Relaxed);
            assert_eq!(same_address, transferred);
        }
    }
}
