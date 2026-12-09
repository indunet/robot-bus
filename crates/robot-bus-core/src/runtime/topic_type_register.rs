//! Best-effort registration of topic → type on the broker control plane.

use prost::Message;

use crate::console_topics;
use crate::robot_bus_interfaces::msg::v1::TopicTypeRegister;
use crate::runtime::console_ready;
use crate::service_bus::ServiceClient;
use crate::transports;
use crate::zmq::Context as ZmqContext;
use crate::zmq_helpers::HighWaterMark;

fn resolve_service_frontend(explicit: Option<&str>, host: &str, transport: &str) -> Option<String> {
    if let Some(ep) = explicit {
        let t = ep.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if transport == "ws" {
        return transports::service_frontend_endpoint("127.0.0.1", "tcp").ok();
    }
    transports::service_frontend_endpoint(host, transport).ok()
}

/// Register a topic type through the broker's reliable control-plane service.
///
/// `zmq` is the node's context, so `inproc://` reaches an embedded broker.
pub fn register_topic_type(
    zmq: &ZmqContext,
    service_frontend: Option<&str>,
    host: &str,
    transport: &str,
    topic: &str,
    type_name: &str,
) {
    let payload = TopicTypeRegister {
        topic: topic.to_string(),
        type_name: type_name.to_string(),
    }
    .encode_to_vec();

    let Some(endpoint) = resolve_service_frontend(service_frontend, host, transport) else {
        return;
    };
    match ServiceClient::with_context_hwm(zmq, Some(&endpoint), HighWaterMark::RPC).and_then(
        |client| {
            client.call(
                console_topics::TOPIC_TYPE_REGISTER,
                &payload,
                None,
                Some(std::time::Duration::from_secs(2)),
            )
        },
    ) {
        Ok(body) => console_ready::log_type_register(topic, type_name, &body),
        Err(err) => {
            log::warn!("topic type register {topic} -> {type_name} failed ({endpoint}): {err}");
        }
    }
}
