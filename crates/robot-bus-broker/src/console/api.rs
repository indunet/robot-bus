//! REST / SSE monitoring endpoints for the embedded console.

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, Path};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use serde::Serialize;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

use super::state::{ConsoleState, LogEntryDto, broker_error_total, quantize_hz};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusResponse {
    status: &'static str,
    version: String,
    uptime: u64,
    pid: u32,
    grpc_addr: String,
    web_addr: String,
    msg_bus_x_sub: String,
    msg_bus_x_pub: String,
    #[serde(rename = "svcFE")]
    svc_fe: String,
    #[serde(rename = "svcBE")]
    svc_be: String,
    #[serde(rename = "actFE")]
    act_fe: String,
    #[serde(rename = "actBE")]
    act_be: String,
    msg_per_sec: f64,
    bytes_per_sec: u64,
    svc_calls_per_sec: f64,
    act_runs_per_sec: f64,
    total_messages: u64,
    total_errors: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TopicResponse {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    type_name: Option<String>,
    msg_per_sec: f64,
    bytes_per_sec: u64,
    last_seen: u64,
    age_ms: u64,
    idle: bool,
    status: String,
    total_msgs: u64,
    subscribers: u64,
    publishers: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    conflict_types: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TopicsEnvelope {
    topics: Vec<TopicResponse>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TopologyNodeDto {
    id: String,
    kind: &'static str,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    type_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    msg_per_sec: Option<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TopologyEdgeDto {
    id: String,
    source: String,
    target: String,
    kind: &'static str,
    topic: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TopologyResponse {
    nodes: Vec<TopologyNodeDto>,
    edges: Vec<TopologyEdgeDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ServiceResponse {
    name: String,
    calls: u64,
    calls_per_sec: f64,
    errors: u64,
    timeouts: u64,
    avg_latency_ms: u64,
    last_call_at: u64,
    workers: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ServicesEnvelope {
    services: Vec<ServiceResponse>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActionResponse {
    name: String,
    runs: u64,
    runs_per_sec: f64,
    active: u64,
    workers: u64,
    errors: u64,
    avg_duration_ms: u64,
    last_run_at: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActionsEnvelope {
    actions: Vec<ActionResponse>,
}

pub async fn status(Extension(state): Extension<Arc<ConsoleState>>) -> impl IntoResponse {
    let rates = state.rates();
    let svc = state.service_rates();
    let act = state.action_rates();
    Json(StatusResponse {
        status: "ONLINE",
        version: state.version.to_string(),
        uptime: state.uptime_secs(),
        pid: state.pid,
        grpc_addr: state.endpoints.ws.clone(),
        web_addr: state.endpoints.web.clone(),
        msg_bus_x_sub: state.endpoints.msg_xsub.clone(),
        msg_bus_x_pub: state.endpoints.msg_xpub.clone(),
        svc_fe: state.endpoints.svc_fe.clone(),
        svc_be: state.endpoints.svc_be.clone(),
        act_fe: state.endpoints.act_fe.clone(),
        act_be: state.endpoints.act_be.clone(),
        msg_per_sec: quantize_hz(rates.msg_per_sec),
        bytes_per_sec: rates.bytes_per_sec.round() as u64,
        svc_calls_per_sec: quantize_hz(svc.calls_per_sec),
        act_runs_per_sec: quantize_hz(act.runs_per_sec),
        total_messages: rates.total_msgs,
        total_errors: broker_error_total(&svc, &act),
    })
}

pub async fn discover(Extension(state): Extension<Arc<ConsoleState>>) -> impl IntoResponse {
    Json(state.endpoints.discover.clone())
}

pub async fn topics(Extension(state): Extension<Arc<ConsoleState>>) -> impl IntoResponse {
    Json(TopicsEnvelope {
        topics: merge_topics(&state),
    })
}

pub async fn topic_info(
    Extension(state): Extension<Arc<ConsoleState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let name = normalize_topic_path(&name);
    match super::bus_publish::merged_topic(&state, &name) {
        Some(t) => (StatusCode::OK, Json(topic_response(t))).into_response(),
        None => (StatusCode::NOT_FOUND, "topic not found").into_response(),
    }
}

pub async fn topology(Extension(state): Extension<Arc<ConsoleState>>) -> impl IntoResponse {
    Json(build_topology(&state))
}

fn build_topology(state: &ConsoleState) -> TopologyResponse {
    let graph = super::bus_publish::topology_graph(state);
    TopologyResponse {
        nodes: graph
            .nodes
            .into_iter()
            .map(|n| TopologyNodeDto {
                id: n.id,
                kind: n.kind,
                label: n.label,
                type_name: n.type_name,
                msg_per_sec: n.msg_per_sec,
            })
            .collect(),
        edges: graph
            .edges
            .into_iter()
            .map(|e| TopologyEdgeDto {
                id: e.id,
                source: e.source,
                target: e.target,
                kind: e.kind,
                topic: e.topic,
            })
            .collect(),
    }
}

fn merge_topics(state: &ConsoleState) -> Vec<TopicResponse> {
    super::bus_publish::merged_topics(state)
        .into_iter()
        .map(topic_response)
        .collect()
}

fn topic_response(t: super::bus_publish::MergedTopic) -> TopicResponse {
    TopicResponse {
        name: t.name,
        type_name: t.type_name,
        msg_per_sec: t.msg_per_sec,
        bytes_per_sec: t.bytes_per_sec,
        last_seen: t.last_seen,
        age_ms: t.age_ms,
        idle: t.idle,
        status: t.status.to_string(),
        total_msgs: t.total_msgs,
        subscribers: t.subscribers,
        publishers: t.publishers,
        conflict_types: t.conflict_types,
    }
}

/// Axum `{*name}` may omit a leading `/`; registered topics usually include it.
fn normalize_topic_path(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        return name.to_string();
    }
    if name.starts_with('/') {
        name.to_string()
    } else {
        format!("/{name}")
    }
}

pub async fn services(Extension(state): Extension<Arc<ConsoleState>>) -> impl IntoResponse {
    let rates = state.service_rates();
    let services = rates
        .services
        .into_iter()
        .map(|s| ServiceResponse {
            name: s.name,
            calls: s.calls,
            calls_per_sec: quantize_hz(s.calls_per_sec),
            errors: s.errors,
            timeouts: s.timeouts,
            avg_latency_ms: s.avg_latency_ms,
            last_call_at: s.last_seen_unix_ms,
            workers: s.workers,
        })
        .collect();
    Json(ServicesEnvelope { services })
}

pub async fn actions(Extension(state): Extension<Arc<ConsoleState>>) -> impl IntoResponse {
    let rates = state.action_rates();
    let actions = rates
        .actions
        .into_iter()
        .map(|a| ActionResponse {
            name: a.name,
            runs: a.runs,
            runs_per_sec: quantize_hz(a.runs_per_sec),
            active: a.active,
            workers: a.workers,
            errors: a.errors,
            avg_duration_ms: a.avg_duration_ms,
            last_run_at: a.last_seen_unix_ms,
        })
        .collect();
    Json(ActionsEnvelope { actions })
}

pub async fn events(
    Extension(state): Extension<Arc<ConsoleState>>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>> {
    let history = state.events.recent();
    let rx = state.events.subscribe();

    let hist = tokio_stream::iter(
        history
            .into_iter()
            .map(|e| Ok::<Event, Infallible>(event_from_dto(&e))),
    );
    let lagged_total = AtomicU64::new(0);
    let live = BroadcastStream::new(rx).filter_map(move |res| match res {
        Ok(entry) => Some(Ok::<Event, Infallible>(event_from_dto(&entry))),
        Err(BroadcastStreamRecvError::Lagged(skipped)) => {
            let total = lagged_total.fetch_add(skipped, Ordering::Relaxed) + skipped;
            log::warn!("console event stream lagged, skipped {skipped} (total {total})");
            None
        }
    });

    let stream = hist.chain(live);
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

fn event_from_dto(e: &LogEntryDto) -> Event {
    match Event::default().event("log").id(e.id.clone()).json_data(e) {
        Ok(ev) => ev,
        Err(_) => Event::default().data("serialize error"),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConsoleUiResponse {
    /// False when broker was started with `--no-tank`.
    tank_enabled: bool,
    /// False when broker was started with `--no-docs`. Default true.
    docs_enabled: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg(feature = "demo-tank")]
struct TankStatusResponse {
    /// False when broker was started with `--no-tank` (menu hidden / acquire rejected).
    enabled: bool,
    running: bool,
    viewers: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg(feature = "demo-tank")]
struct TankSessionResponse {
    session_id: String,
    lease_ms: u64,
    viewers: usize,
}

pub async fn console_ui(Extension(state): Extension<Arc<ConsoleState>>) -> impl IntoResponse {
    Json(ConsoleUiResponse {
        tank_enabled: state.tank_enabled,
        docs_enabled: state.docs_enabled,
    })
}

#[cfg(feature = "demo-tank")]
pub async fn tank_status(Extension(state): Extension<Arc<ConsoleState>>) -> impl IntoResponse {
    let st = state.tank.status();
    Json(TankStatusResponse {
        enabled: state.tank_enabled,
        running: st.running && state.tank_enabled,
        viewers: if state.tank_enabled { st.viewers } else { 0 },
    })
}

#[cfg(feature = "demo-tank")]
pub async fn tank_session(Extension(state): Extension<Arc<ConsoleState>>) -> impl IntoResponse {
    if !state.tank_enabled {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "tank disabled",
                "enabled": false,
            })),
        )
            .into_response();
    }
    // `acquire` may block briefly while tank publishes the first pose — keep it
    // off the async worker so long-lived server streams stay responsive.
    let acquired = tokio::task::spawn_blocking({
        let tank = Arc::clone(&state.tank);
        move || tank.acquire()
    })
    .await;

    match acquired {
        Ok(Ok(session)) => {
            state.events.emit(
                "INFO",
                "tank",
                format!(
                    "session {} acquired (viewers={})",
                    &session.session_id[..8.min(session.session_id.len())],
                    session.viewers
                ),
            );
            (
                StatusCode::OK,
                Json(TankSessionResponse {
                    session_id: session.session_id,
                    lease_ms: session.lease.as_millis() as u64,
                    viewers: session.viewers,
                }),
            )
                .into_response()
        }
        Ok(Err(err)) => {
            state
                .events
                .emit("ERROR", "tank", format!("acquire failed: {err}"));
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": err.to_string() })),
            )
                .into_response()
        }
        Err(err) => {
            state
                .events
                .emit("ERROR", "tank", format!("acquire task join failed: {err}"));
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "tank acquire interrupted" })),
            )
                .into_response()
        }
    }
}

#[cfg(feature = "demo-tank")]
pub async fn tank_heartbeat(
    Extension(state): Extension<Arc<ConsoleState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    match state.tank.heartbeat(&id) {
        Ok(session) => (
            StatusCode::OK,
            Json(TankSessionResponse {
                session_id: session.session_id,
                lease_ms: session.lease.as_millis() as u64,
                viewers: session.viewers,
            }),
        )
            .into_response(),
        Err(_) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "session not found" })),
        )
            .into_response(),
    }
}

#[cfg(feature = "demo-tank")]
pub async fn tank_release(
    Extension(state): Extension<Arc<ConsoleState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    match state.tank.release(&id) {
        Ok(st) => {
            state.events.emit(
                "INFO",
                "tank",
                format!(
                    "session released (running={}, viewers={})",
                    st.running, st.viewers
                ),
            );
            (
                StatusCode::OK,
                Json(TankStatusResponse {
                    enabled: state.tank_enabled,
                    running: st.running && state.tank_enabled,
                    viewers: if state.tank_enabled { st.viewers } else { 0 },
                }),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[cfg(not(feature = "demo-tank"))]
pub async fn tank_status() -> impl IntoResponse {
    Json(serde_json::json!({"enabled": false, "running": false, "viewers": 0}))
}
#[cfg(not(feature = "demo-tank"))]
pub async fn tank_session() -> impl IntoResponse {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({"error": "tank demo not included in this build"})),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use prost::Message;

    use super::super::bus_publish::{encode_services, encode_status, encode_topics};
    use super::super::state::{BrokerEndpoints, ConsoleState};
    use super::merge_topics;
    use crate::broker::action_bus::ActionMetrics;
    use crate::broker::graph::EndpointKind;
    use crate::broker::message_bus::MessageMetrics;
    use crate::broker::service_bus::ServiceMetrics;
    use crate::discovery::DiscoverResponse;
    use crate::robot_bus_interfaces::msg::v1::{BrokerStatus, ServiceStatsList, TopicStatsList};

    fn test_state() -> Arc<ConsoleState> {
        let discover: DiscoverResponse = serde_json::from_value(serde_json::json!({
            "brokerId": "test",
            "messageXsubPort": 1,
            "messageXpubPort": 2,
            "serviceFrontendPort": 3,
            "serviceBackendPort": 4,
            "actionFrontendPort": 5,
            "actionBackendPort": 6
        }))
        .expect("discover");
        ConsoleState::new(
            BrokerEndpoints {
                msg_xsub: "tcp://127.0.0.1:1".into(),
                msg_xpub: "tcp://127.0.0.1:2".into(),
                svc_fe: "tcp://127.0.0.1:3".into(),
                svc_be: "tcp://127.0.0.1:4".into(),
                act_fe: "tcp://127.0.0.1:5".into(),
                act_be: "tcp://127.0.0.1:6".into(),
                ws: "127.0.0.1:7".into(),
                web: "127.0.0.1:7".into(),
                discover,
            },
            MessageMetrics::new(),
            ServiceMetrics::new(),
            ActionMetrics::new(),
            #[cfg(feature = "demo-tank")]
            crate::console::tank::TankManager::new(crate::console::tank::TankEndpoints {
                message_xsub: "tcp://127.0.0.1:1".into(),
                message_xpub: "tcp://127.0.0.1:2".into(),
                service_frontend: "tcp://127.0.0.1:3".into(),
                service_backend: "tcp://127.0.0.1:4".into(),
                action_backend: "tcp://127.0.0.1:6".into(),
            }),
            false,
            true,
        )
    }

    #[test]
    fn rest_and_bus_topic_rows_share_conflicts() {
        let state = test_state();
        state.topic_types.register("/conflict", "pkg.A");
        state.topic_types.register("/conflict", "pkg.C");
        state.topic_types.register("/conflict", "pkg.B");
        state
            .topology
            .register("pub-1", "talker", EndpointKind::Publisher, "/conflict");
        state
            .topology
            .register("sub-1", "listener", EndpointKind::Subscriber, "/topo-only");
        state.metrics.record("/traffic-only", 8);

        let rest = merge_topics(&state);
        let bus = TopicStatsList::decode(encode_topics(&state).as_slice()).expect("decode topics");

        assert_eq!(
            rest.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            bus.topics
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            rest.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            vec!["/conflict", "/topo-only", "/traffic-only"]
        );

        let rest_conflict = rest.iter().find(|t| t.name == "/conflict").expect("rest");
        let bus_conflict = bus
            .topics
            .iter()
            .find(|t| t.name == "/conflict")
            .expect("bus");
        assert_eq!(rest_conflict.type_name.as_deref(), Some("pkg.A"));
        assert_eq!(
            rest_conflict.conflict_types,
            vec!["pkg.B".to_string(), "pkg.C".to_string()]
        );
        assert_eq!(bus_conflict.type_name.as_deref(), Some("pkg.A"));
        assert_eq!(bus_conflict.conflict_types, rest_conflict.conflict_types);
        assert_eq!(rest_conflict.publishers, 1);
        assert_eq!(bus_conflict.publishers, 1);
        assert_eq!(rest_conflict.subscribers, 0);
        assert_eq!(bus_conflict.subscribers, 0);
        assert_eq!(rest_conflict.status, "idle");
        assert_eq!(bus_conflict.status, "idle");

        let rest_topo = rest.iter().find(|t| t.name == "/topo-only").expect("topo");
        let bus_topo = bus
            .topics
            .iter()
            .find(|t| t.name == "/topo-only")
            .expect("topo");
        assert!(rest_topo.conflict_types.is_empty());
        assert!(bus_topo.conflict_types.is_empty());
        assert_eq!(rest_topo.subscribers, 1);
        assert_eq!(bus_topo.subscribers, 1);
        assert!(rest_topo.idle);
        assert_eq!(rest_topo.age_ms, 0);
        assert!(bus_topo.idle);
        assert_eq!(bus_topo.age_ms, 0);
        assert_eq!(rest_topo.status, "no_publisher");
        assert_eq!(bus_topo.status, "no_publisher");

        let rest_traffic = rest
            .iter()
            .find(|t| t.name == "/traffic-only")
            .expect("traffic");
        let bus_traffic = bus
            .topics
            .iter()
            .find(|t| t.name == "/traffic-only")
            .expect("traffic");
        assert_eq!(rest_traffic.total_msgs, 1);
        assert!(!rest_traffic.idle);
        assert!(rest_traffic.age_ms < 8_000);
        assert_eq!(rest_traffic.status, "orphan");
        assert_eq!(bus_traffic.status, "orphan");
        assert!(!bus_traffic.idle);
        assert!(bus_traffic.age_ms < 8_000);
        assert_eq!(rest_conflict.idle, bus_conflict.idle);
        assert_eq!(rest_conflict.age_ms, bus_conflict.age_ms);
    }

    #[test]
    fn status_and_services_publish_live_error_counts() {
        let state = test_state();
        state.service_metrics.record_error("svc.a");
        state.service_metrics.record_pending_timeout("svc.a");
        state.action_metrics.record_error("act.b", None);

        let status = BrokerStatus::decode(encode_status(&state).as_slice()).expect("status");
        assert_eq!(status.total_errors, 2);

        let services =
            ServiceStatsList::decode(encode_services(&state).as_slice()).expect("services");
        let svc = services
            .services
            .iter()
            .find(|s| s.name == "svc.a")
            .expect("svc.a");
        assert_eq!(svc.errors, 1);
        assert_eq!(svc.timeouts, 1);

        let fresh = BrokerStatus::decode(encode_status(&test_state()).as_slice()).expect("fresh");
        assert_eq!(fresh.total_errors, 0);
    }
}
