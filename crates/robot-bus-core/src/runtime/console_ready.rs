//! Readiness via the broker graph plane (`/robot_bus/graph/lookup` and
//! `/robot_bus/graph/availability`). This does not use the console HTTP API.

use std::thread;
use std::time::{Duration, Instant};

use prost::Message;

use crate::console_topics;
use crate::message_bus::Subscriber;
use crate::robot_bus_interfaces::msg::v1::{GraphAvailability, GraphLookup, GraphLookupResult};
use crate::service_bus::ServiceClient;
use crate::zmq::Context as ZmqContext;
use crate::zmq_helpers::HighWaterMark;

/// Default API base kept for callers that still name the broker HTTP port.
pub const DEFAULT_CONSOLE_URL: &str = "http://127.0.0.1:15560";

const LOOKUP_TIMEOUT: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadyKind {
    Service,
    Action,
}

impl ReadyKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Action => "action",
        }
    }
}

fn names_match(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let a = a.strip_prefix('/').unwrap_or(a);
    let b = b.strip_prefix('/').unwrap_or(b);
    a == b
}

fn lookup_payload(kind: ReadyKind, name: &str) -> Vec<u8> {
    GraphLookup {
        kind: kind.as_str().to_string(),
        name: name.to_string(),
    }
    .encode_to_vec()
}

fn decode_workers(body: &[u8]) -> Option<u64> {
    GraphLookupResult::decode(body).ok().map(|msg| msg.workers)
}

fn availability_ready(body: &[u8], kind: ReadyKind, name: &str) -> bool {
    let Ok(msg) = GraphAvailability::decode(body) else {
        return false;
    };
    msg.kind == kind.as_str() && names_match(&msg.name, name) && msg.workers > 0
}

pub fn lookup_with_client(client: &ServiceClient, kind: ReadyKind, name: &str) -> bool {
    match client.call(
        console_topics::GRAPH_LOOKUP,
        &lookup_payload(kind, name),
        None,
        Some(LOOKUP_TIMEOUT),
    ) {
        Ok(body) => decode_workers(&body).unwrap_or(0) > 0,
        Err(_) => false,
    }
}

/// Query once, subscribe to availability, and query again so a worker that
/// appears between the two calls is not missed.
pub fn wait_with_client(
    client: &ServiceClient,
    zmq: &ZmqContext,
    message_xpub: Option<&str>,
    kind: ReadyKind,
    name: &str,
    timeout: Option<Duration>,
) -> bool {
    if client.is_closed() {
        return false;
    }
    if lookup_with_client(client, kind, name) {
        return true;
    }
    let deadline = timeout.map(|d| Instant::now() + d);
    let sub = message_xpub.and_then(|xpub| {
        let sub = Subscriber::with_context_hwm(zmq, Some(xpub), HighWaterMark::STREAM).ok()?;
        sub.subscribe(console_topics::GRAPH_AVAILABILITY).ok()?;
        Some(sub)
    });
    if lookup_with_client(client, kind, name) {
        return true;
    }
    loop {
        if client.is_closed() {
            return false;
        }
        let now = Instant::now();
        if let Some(deadline) = deadline {
            if now >= deadline {
                return false;
            }
        }
        let slice = Duration::from_millis(200);
        let wait = match deadline {
            Some(deadline) => slice.min(deadline.saturating_duration_since(now)),
            None => slice,
        };
        if let Some(sub) = &sub {
            match sub.receive(Some(wait)) {
                Ok((_, body)) if availability_ready(&body, kind, name) => return true,
                Ok(_) => continue,
                Err(crate::errors::BusError::Timeout(_)) => {}
                Err(_) => thread::sleep(wait),
            }
        } else {
            thread::sleep(wait);
        }
        if lookup_with_client(client, kind, name) {
            return true;
        }
    }
}

pub fn lookup_with_ws(
    ws: &crate::runtime::ws_runtime::WsClientContext,
    kind: ReadyKind,
    name: &str,
) -> bool {
    match ws.call_service(
        console_topics::GRAPH_LOOKUP,
        &lookup_payload(kind, name),
        None,
        Some(LOOKUP_TIMEOUT),
    ) {
        Ok(body) => decode_workers(&body).unwrap_or(0) > 0,
        Err(_) => false,
    }
}

pub fn wait_with_ws(
    ws: &crate::runtime::ws_runtime::WsClientContext,
    kind: ReadyKind,
    name: &str,
    timeout: Option<Duration>,
) -> bool {
    if lookup_with_ws(ws, kind, name) {
        return true;
    }
    let watch = ws.watch_topic(console_topics::GRAPH_AVAILABILITY).ok();
    if lookup_with_ws(ws, kind, name) {
        return true;
    }
    let deadline = timeout.map(|d| Instant::now() + d);
    loop {
        let now = Instant::now();
        let wait = match deadline {
            Some(deadline) => {
                if now >= deadline {
                    return false;
                }
                Duration::from_millis(200).min(deadline.saturating_duration_since(now))
            }
            None => Duration::from_millis(200),
        };
        if let Some(watch) = &watch {
            match watch.recv_timeout(wait) {
                Ok(body) if availability_ready(&body, kind, name) => return true,
                Ok(_) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => thread::sleep(wait),
            }
        } else {
            thread::sleep(wait);
        }
        if lookup_with_ws(ws, kind, name) {
            return true;
        }
    }
}

pub fn log_type_register(topic: &str, type_name: &str, body: &[u8]) {
    let Ok(msg) = crate::robot_bus_interfaces::msg::v1::TopicTypeRegisterResult::decode(body)
    else {
        return;
    };
    match msg.outcome.as_str() {
        "conflict" => log::warn!(
            "topic type conflict on {topic}: keeping {}, ignoring {type_name}",
            msg.kept
        ),
        "replaced" => {
            log::info!(
                "topic {topic} type replaced: {} -> {type_name}",
                msg.previous
            );
        }
        _ => {}
    }
}

/// Unused by readiness; kept so existing imports of the module still compile.
#[allow(dead_code)]
pub fn resolve_api_base(url: Option<&str>) -> String {
    let raw = url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_CONSOLE_URL);
    crate::discovery::normalize_api_base(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_strips_slash() {
        assert!(names_match("/echo", "echo"));
        assert!(names_match("echo", "/echo"));
        assert!(!names_match("a", "b"));
    }

    #[test]
    fn availability_filters_kind_and_name() {
        let body = GraphAvailability {
            kind: "service".into(),
            name: "/echo".into(),
            workers: 1,
        }
        .encode_to_vec();
        assert!(availability_ready(&body, ReadyKind::Service, "echo"));
        assert!(!availability_ready(&body, ReadyKind::Action, "echo"));
        assert!(!availability_ready(&body, ReadyKind::Service, "/other"));
    }
}
