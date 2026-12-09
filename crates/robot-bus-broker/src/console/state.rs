//! Shared console HTTP state (binds, metrics, event log).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::broadcast;

use crate::broker::action_bus::{ActionMetrics, ActionMetricsSnapshot};
use crate::broker::message_bus::{MessageMetrics, MessageMetricsSnapshot};
use crate::broker::service_bus::{ServiceMetrics, ServiceMetricsSnapshot};
#[cfg(feature = "demo-tank")]
use crate::console::tank::TankManager;

use crate::broker::graph::GraphLog;
use crate::broker::graph::{GraphState, TopicTypeRegistry, TopologyRegistry, WorkerGauge};

const EVENT_RING_CAP: usize = 500;
const EVENT_BROADCAST_CAP: usize = 64;
const RATE_BASELINE_MS: u64 = 500;
/// Long window so 0.2–0.5 Hz topics show a stable fractional rate.
const RATE_WINDOW: Duration = Duration::from_secs(10);
/// Instantaneous rates at or above this use the ~1 s sample (responsive).
const RATE_SHORT_HZ: f64 = 2.0;

/// Listen / bind addresses shown in the console.
#[derive(Clone, Debug)]
pub struct BrokerEndpoints {
    pub msg_xsub: String,
    pub msg_xpub: String,
    pub svc_fe: String,
    pub svc_be: String,
    pub act_fe: String,
    pub act_be: String,
    pub ws: String,
    pub web: String,
    /// Broker id + connectable endpoints for `GET /api/v1/discover`.
    pub discover: crate::discovery::DiscoverResponse,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntryDto {
    pub id: String,
    pub ts: u64,
    pub level: String,
    pub source: String,
    pub message: String,
}

/// Wakes the status publisher when an event is emitted or the publisher is stopped.
///
/// `notify` takes the same mutex the waiter holds across `try_recv`, so a send
/// cannot land between the empty check and `wait_timeout`.
pub struct EventWait {
    lock: Mutex<()>,
    cvar: Condvar,
}

impl EventWait {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            lock: Mutex::new(()),
            cvar: Condvar::new(),
        })
    }

    pub fn notify(&self) {
        let _guard = self.lock.lock().unwrap_or_else(|err| err.into_inner());
        self.cvar.notify_all();
    }

    /// Run `poll` while holding the wait lock. `Pending` waits until [`notify`]
    /// or `timeout`, then returns so the caller can check the condition again.
    pub fn poll<T>(&self, timeout: Duration, poll: impl FnOnce() -> EventPoll<T>) -> EventPoll<T> {
        let guard = self.lock.lock().unwrap_or_else(|err| err.into_inner());
        match poll() {
            EventPoll::Pending => {
                let (_guard, _) = self
                    .cvar
                    .wait_timeout(guard, timeout)
                    .unwrap_or_else(|err| err.into_inner());
                EventPoll::Pending
            }
            ready => ready,
        }
    }
}

pub enum EventPoll<T> {
    Ready(T),
    Pending,
}

/// Ring buffer + broadcast for SSE clients.
pub struct EventLog {
    ring: Mutex<VecDeque<LogEntryDto>>,
    next_id: AtomicU64,
    tx: broadcast::Sender<LogEntryDto>,
    wait: Arc<EventWait>,
}

impl EventLog {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(EVENT_BROADCAST_CAP);
        Self {
            ring: Mutex::new(VecDeque::with_capacity(EVENT_RING_CAP)),
            next_id: AtomicU64::new(1),
            tx,
            wait: EventWait::new(),
        }
    }

    pub fn waiter(&self) -> Arc<EventWait> {
        Arc::clone(&self.wait)
    }

    pub fn emit(&self, level: &str, source: &str, message: impl Into<String>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let entry = LogEntryDto {
            id: format!("evt-{id}"),
            ts: unix_ms(),
            level: level.to_string(),
            source: source.to_string(),
            message: message.into(),
        };
        {
            let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
            if ring.len() >= EVENT_RING_CAP {
                ring.pop_front();
            }
            ring.push_back(entry.clone());
        }
        let _ = self.tx.send(entry);
        self.wait.notify();
    }

    pub fn recent(&self) -> Vec<LogEntryDto> {
        self.ring
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LogEntryDto> {
        self.tx.subscribe()
    }
}

#[derive(Clone, Debug)]
struct MsgRateSample {
    history: VecDeque<(Instant, MessageMetricsSnapshot)>,
    view: RateView,
}

#[derive(Clone, Debug)]
struct SvcRateSample {
    history: VecDeque<(Instant, ServiceMetricsSnapshot)>,
    view: ServiceRateView,
}

#[derive(Clone, Debug)]
struct ActRateSample {
    history: VecDeque<(Instant, ActionMetricsSnapshot)>,
    view: ActionRateView,
}

/// Process-wide console state shared with Axum handlers.
pub struct ConsoleState {
    pub started_at: Instant,
    pub version: &'static str,
    pub pid: u32,
    pub endpoints: BrokerEndpoints,
    pub metrics: Arc<MessageMetrics>,
    pub service_metrics: Arc<ServiceMetrics>,
    pub action_metrics: Arc<ActionMetrics>,
    pub graph: Arc<GraphState>,
    pub topic_types: Arc<TopicTypeRegistry>,
    pub topology: Arc<TopologyRegistry>,
    pub events: Arc<EventLog>,
    /// Lazy tank singleton (started on first console TANK session).
    #[cfg(feature = "demo-tank")]
    pub tank: Arc<TankManager>,
    /// When false, tank UI/API acquire is disabled (`--no-tank`).
    pub tank_enabled: bool,
    /// When false, the docs sidebar entry is hidden (`--no-docs`).
    pub docs_enabled: bool,
    msg_rate: Mutex<Option<MsgRateSample>>,
    svc_rate: Mutex<Option<SvcRateSample>>,
    act_rate: Mutex<Option<ActRateSample>>,
}

struct EventLogSink(Arc<EventLog>);

impl GraphLog for EventLogSink {
    fn emit(&self, level: &str, source: &str, message: String) {
        self.0.emit(level, source, message);
    }
}

impl ConsoleState {
    pub fn new(
        endpoints: BrokerEndpoints,
        metrics: Arc<MessageMetrics>,
        service_metrics: Arc<ServiceMetrics>,
        action_metrics: Arc<ActionMetrics>,
        #[cfg(feature = "demo-tank")] tank: Arc<TankManager>,
        tank_enabled: bool,
        docs_enabled: bool,
    ) -> Arc<Self> {
        let graph = GraphState::new(Some(Arc::clone(&metrics)), WorkerGauge::detached());
        Self::from_graph(
            endpoints,
            graph,
            metrics,
            service_metrics,
            action_metrics,
            #[cfg(feature = "demo-tank")]
            tank,
            tank_enabled,
            docs_enabled,
        )
    }

    /// Share the broker graph plane. Topic types and topology are that plane's registries.
    pub fn from_graph(
        endpoints: BrokerEndpoints,
        graph: Arc<GraphState>,
        metrics: Arc<MessageMetrics>,
        service_metrics: Arc<ServiceMetrics>,
        action_metrics: Arc<ActionMetrics>,
        #[cfg(feature = "demo-tank")] tank: Arc<TankManager>,
        tank_enabled: bool,
        docs_enabled: bool,
    ) -> Arc<Self> {
        let events = Arc::new(EventLog::new());
        graph.set_log(Arc::new(EventLogSink(Arc::clone(&events))));
        let state = Arc::new(Self {
            started_at: Instant::now(),
            version: env!("CARGO_PKG_VERSION"),
            pid: std::process::id(),
            endpoints,
            metrics,
            service_metrics,
            action_metrics,
            topic_types: Arc::clone(&graph.topic_types),
            topology: Arc::clone(&graph.topology),
            graph,
            events,
            #[cfg(feature = "demo-tank")]
            tank,
            tank_enabled: tank_enabled && cfg!(feature = "demo-tank"),
            docs_enabled,
            msg_rate: Mutex::new(None),
            svc_rate: Mutex::new(None),
            act_rate: Mutex::new(None),
        });
        state.events.emit(
            "INFO",
            "broker",
            format!(
                "Console HTTP listening on {} (version {})",
                state.endpoints.web, state.version
            ),
        );
        state.events.emit(
            "INFO",
            "broker",
            format!(
                "Message bus XSUB={} XPUB={}",
                state.endpoints.msg_xsub, state.endpoints.msg_xpub
            ),
        );
        if !state.endpoints.ws.is_empty() {
            state.events.emit(
                "INFO",
                "ws",
                format!("WebSocket RPC (/ws-rpc) server at {}", state.endpoints.ws),
            );
        }
        if !state.tank_enabled {
            state.events.emit(
                "INFO",
                "tank",
                "tank demo disabled (--no-tank); console menu hidden",
            );
        }
        if !state.docs_enabled {
            state.events.emit(
                "INFO",
                "docs",
                "docs sidebar disabled (--no-docs); console menu hidden",
            );
        }
        state
    }

    pub fn services_snapshot(&self) -> ServiceMetricsSnapshot {
        self.service_metrics.snapshot()
    }

    pub fn actions_snapshot(&self) -> ActionMetricsSnapshot {
        self.action_metrics.snapshot()
    }

    pub fn uptime_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    /// Compute message rates from a ~1 s sample blended with a 10 s window.
    ///
    /// Baseline advances at most once per ~500ms so concurrent `/status` + `/topics`
    /// reads share a stable window.
    pub fn rates(&self) -> RateView {
        let now = Instant::now();
        let mut guard = self.msg_rate.lock().unwrap_or_else(|e| e.into_inner());
        let snap = self.metrics.snapshot();

        if reuse_view(
            guard
                .as_ref()
                .and_then(|s| s.history.back().map(|(at, _)| *at)),
            now,
        ) {
            return guard.as_ref().expect("reuse after Some").view.clone();
        }

        let sample = guard.get_or_insert_with(|| MsgRateSample {
            history: VecDeque::new(),
            view: rate_view_zero(&snap),
        });
        push_history(&mut sample.history, now, snap.clone());
        sample.view = match window_baselines(&sample.history) {
            Some((short_prev, short_dt, long_prev, long_dt)) => {
                rate_view_blended(&snap, short_prev, short_dt, long_prev, long_dt)
            }
            None => rate_view_zero(&snap),
        };
        sample.view.clone()
    }

    /// Service call rates (accepted/forwarded calls per second).
    pub fn service_rates(&self) -> ServiceRateView {
        let now = Instant::now();
        let mut guard = self.svc_rate.lock().unwrap_or_else(|e| e.into_inner());
        let snap = self.service_metrics.snapshot();

        if reuse_view(
            guard
                .as_ref()
                .and_then(|s| s.history.back().map(|(at, _)| *at)),
            now,
        ) && guard.as_ref().is_some_and(|s| {
            s.view.services.len() == snap.services.len()
                && s.view
                    .services
                    .iter()
                    .map(|x| x.name.as_str())
                    .eq(snap.services.iter().map(|x| x.name.as_str()))
        }) {
            return guard.as_ref().expect("reuse after Some").view.clone();
        }

        let sample = guard.get_or_insert_with(|| SvcRateSample {
            history: VecDeque::new(),
            view: service_rate_zero(&snap),
        });
        push_history(&mut sample.history, now, snap.clone());
        sample.view = match window_baselines(&sample.history) {
            Some((short_prev, short_dt, long_prev, long_dt)) => {
                service_rate_blended(&snap, short_prev, short_dt, long_prev, long_dt)
            }
            None => service_rate_zero(&snap),
        };
        sample.view.clone()
    }

    /// Action run rates (accepted goals per second).
    pub fn action_rates(&self) -> ActionRateView {
        let now = Instant::now();
        let mut guard = self.act_rate.lock().unwrap_or_else(|e| e.into_inner());
        let snap = self.action_metrics.snapshot();

        if reuse_view(
            guard
                .as_ref()
                .and_then(|s| s.history.back().map(|(at, _)| *at)),
            now,
        ) && guard.as_ref().is_some_and(|s| {
            s.view.actions.len() == snap.actions.len()
                && s.view
                    .actions
                    .iter()
                    .map(|x| x.name.as_str())
                    .eq(snap.actions.iter().map(|x| x.name.as_str()))
        }) {
            return guard.as_ref().expect("reuse after Some").view.clone();
        }

        let sample = guard.get_or_insert_with(|| ActRateSample {
            history: VecDeque::new(),
            view: action_rate_zero(&snap),
        });
        push_history(&mut sample.history, now, snap.clone());
        sample.view = match window_baselines(&sample.history) {
            Some((short_prev, short_dt, long_prev, long_dt)) => {
                action_rate_blended(&snap, short_prev, short_dt, long_prev, long_dt)
            }
            None => action_rate_zero(&snap),
        };
        sample.view.clone()
    }
}

fn reuse_view(last_at: Option<Instant>, now: Instant) -> bool {
    last_at.is_some_and(|at| now.duration_since(at) < Duration::from_millis(RATE_BASELINE_MS))
}

fn push_history<T>(history: &mut VecDeque<(Instant, T)>, now: Instant, snap: T) {
    history.push_back((now, snap));
    while history.len() > 1 && now.duration_since(history[0].0) > RATE_WINDOW {
        history.pop_front();
    }
}

fn window_baselines<T>(history: &VecDeque<(Instant, T)>) -> Option<(&T, f64, &T, f64)> {
    let n = history.len();
    if n < 2 {
        return None;
    }
    let (now, _) = history.back()?;
    let (short_at, short_prev) = history.get(n - 2)?;
    let (long_at, long_prev) = history.front()?;
    let short_dt = now.duration_since(*short_at).as_secs_f64().max(1e-3);
    let long_dt = now.duration_since(*long_at).as_secs_f64().max(1e-3);
    Some((short_prev, short_dt, long_prev, long_dt))
}

/// High-rate traffic uses the ~1 s sample; sub-2 Hz uses the 10 s window.
pub(crate) fn pick_rate(short: f64, long: f64) -> f64 {
    if short >= RATE_SHORT_HZ { short } else { long }
}

pub(crate) fn quantize_hz(r: f64) -> f64 {
    if !r.is_finite() || r <= 0.0 {
        0.0
    } else {
        (r * 1000.0).round() / 1000.0
    }
}

fn rate_view_zero(snap: &MessageMetricsSnapshot) -> RateView {
    RateView {
        msg_per_sec: 0.0,
        bytes_per_sec: 0.0,
        total_msgs: snap.total_msgs,
        total_bytes: snap.total_bytes,
        topics: snap
            .topics
            .iter()
            .map(|t| TopicRate {
                name: t.name.clone(),
                total_msgs: t.total_msgs,
                total_bytes: t.total_bytes,
                last_seen_unix_ms: t.last_seen_unix_ms,
                msg_per_sec: 0.0,
                bytes_per_sec: 0.0,
            })
            .collect(),
    }
}

fn debug_assert_names_sorted<T>(items: &[T], name_of: impl Fn(&T) -> &str) {
    debug_assert!(
        items
            .windows(2)
            .all(|pair| name_of(&pair[0]) <= name_of(&pair[1])),
        "metrics snapshot names must be sorted"
    );
}

/// Previous snapshots are sorted by name. Advance `cursor` past names that sort
/// before `name` and return the row that matches, if any.
fn aligned<'a, T>(
    prev: &'a [T],
    cursor: &mut usize,
    name: &str,
    name_of: impl Fn(&T) -> &str,
) -> Option<&'a T> {
    while *cursor < prev.len() && name_of(&prev[*cursor]) < name {
        *cursor += 1;
    }
    prev.get(*cursor).filter(|row| name_of(row) == name)
}

fn rate_view_blended(
    snap: &MessageMetricsSnapshot,
    short_prev: &MessageMetricsSnapshot,
    short_dt: f64,
    long_prev: &MessageMetricsSnapshot,
    long_dt: f64,
) -> RateView {
    debug_assert_names_sorted(&snap.topics, |t| t.name.as_str());
    debug_assert_names_sorted(&short_prev.topics, |t| t.name.as_str());
    debug_assert_names_sorted(&long_prev.topics, |t| t.name.as_str());

    let short_msgs = snap.total_msgs.saturating_sub(short_prev.total_msgs) as f64 / short_dt;
    let long_msgs = snap.total_msgs.saturating_sub(long_prev.total_msgs) as f64 / long_dt;
    let short_bytes = snap.total_bytes.saturating_sub(short_prev.total_bytes) as f64 / short_dt;
    let long_bytes = snap.total_bytes.saturating_sub(long_prev.total_bytes) as f64 / long_dt;
    let use_short_total = short_msgs >= RATE_SHORT_HZ;

    let mut short_i = 0;
    let mut long_i = 0;
    let mut topics = Vec::with_capacity(snap.topics.len());
    for t in &snap.topics {
        let (short_dm, short_db) = match aligned(&short_prev.topics, &mut short_i, &t.name, |p| {
            p.name.as_str()
        }) {
            Some(p) => (
                t.total_msgs.saturating_sub(p.total_msgs) as f64,
                t.total_bytes.saturating_sub(p.total_bytes) as f64,
            ),
            None => (0.0, 0.0),
        };
        let (long_dm, long_db) =
            match aligned(&long_prev.topics, &mut long_i, &t.name, |p| p.name.as_str()) {
                Some(p) => (
                    t.total_msgs.saturating_sub(p.total_msgs) as f64,
                    t.total_bytes.saturating_sub(p.total_bytes) as f64,
                ),
                None => (0.0, 0.0),
            };
        let short_hz = short_dm / short_dt;
        let short_bps = short_db / short_dt;
        let long_hz = long_dm / long_dt;
        let long_bps = long_db / long_dt;
        let use_short = short_hz >= RATE_SHORT_HZ;
        topics.push(TopicRate {
            name: t.name.clone(),
            total_msgs: t.total_msgs,
            total_bytes: t.total_bytes,
            last_seen_unix_ms: t.last_seen_unix_ms,
            msg_per_sec: if use_short { short_hz } else { long_hz },
            bytes_per_sec: if use_short { short_bps } else { long_bps },
        });
    }
    RateView {
        msg_per_sec: pick_rate(short_msgs, long_msgs),
        bytes_per_sec: if use_short_total {
            short_bytes
        } else {
            long_bytes
        },
        total_msgs: snap.total_msgs,
        total_bytes: snap.total_bytes,
        topics,
    }
}

fn service_rate_zero(snap: &ServiceMetricsSnapshot) -> ServiceRateView {
    ServiceRateView {
        calls_per_sec: 0.0,
        total_calls: snap.total_calls,
        services: snap
            .services
            .iter()
            .map(|s| ServiceRate {
                name: s.name.clone(),
                calls: s.calls,
                errors: s.errors,
                timeouts: s.pending_timeout,
                workers: s.workers,
                avg_latency_ms: s.avg_latency_ms,
                last_seen_unix_ms: s.last_seen_unix_ms,
                calls_per_sec: 0.0,
            })
            .collect(),
    }
}

fn service_rate_blended(
    snap: &ServiceMetricsSnapshot,
    short_prev: &ServiceMetricsSnapshot,
    short_dt: f64,
    long_prev: &ServiceMetricsSnapshot,
    long_dt: f64,
) -> ServiceRateView {
    debug_assert_names_sorted(&snap.services, |s| s.name.as_str());
    debug_assert_names_sorted(&short_prev.services, |s| s.name.as_str());
    debug_assert_names_sorted(&long_prev.services, |s| s.name.as_str());

    let short_hz = snap.total_calls.saturating_sub(short_prev.total_calls) as f64 / short_dt;
    let long_hz = snap.total_calls.saturating_sub(long_prev.total_calls) as f64 / long_dt;

    let mut short_i = 0;
    let mut long_i = 0;
    let mut services = Vec::with_capacity(snap.services.len());
    for s in &snap.services {
        let short_dc = aligned(&short_prev.services, &mut short_i, &s.name, |p| {
            p.name.as_str()
        })
        .map(|p| s.calls.saturating_sub(p.calls) as f64)
        .unwrap_or(0.0);
        let long_dc = aligned(&long_prev.services, &mut long_i, &s.name, |p| {
            p.name.as_str()
        })
        .map(|p| s.calls.saturating_sub(p.calls) as f64)
        .unwrap_or(0.0);
        services.push(ServiceRate {
            name: s.name.clone(),
            calls: s.calls,
            errors: s.errors,
            timeouts: s.pending_timeout,
            workers: s.workers,
            avg_latency_ms: s.avg_latency_ms,
            last_seen_unix_ms: s.last_seen_unix_ms,
            calls_per_sec: pick_rate(short_dc / short_dt, long_dc / long_dt),
        });
    }
    ServiceRateView {
        calls_per_sec: pick_rate(short_hz, long_hz),
        total_calls: snap.total_calls,
        services,
    }
}

fn action_rate_zero(snap: &ActionMetricsSnapshot) -> ActionRateView {
    ActionRateView {
        runs_per_sec: 0.0,
        total_runs: snap.total_runs,
        actions: snap
            .actions
            .iter()
            .map(|a| ActionRate {
                name: a.name.clone(),
                runs: a.runs,
                errors: a.errors,
                active: a.active,
                workers: a.workers,
                avg_duration_ms: a.avg_duration_ms,
                last_seen_unix_ms: a.last_seen_unix_ms,
                runs_per_sec: 0.0,
            })
            .collect(),
    }
}

fn action_rate_blended(
    snap: &ActionMetricsSnapshot,
    short_prev: &ActionMetricsSnapshot,
    short_dt: f64,
    long_prev: &ActionMetricsSnapshot,
    long_dt: f64,
) -> ActionRateView {
    debug_assert_names_sorted(&snap.actions, |a| a.name.as_str());
    debug_assert_names_sorted(&short_prev.actions, |a| a.name.as_str());
    debug_assert_names_sorted(&long_prev.actions, |a| a.name.as_str());

    let short_hz = snap.total_runs.saturating_sub(short_prev.total_runs) as f64 / short_dt;
    let long_hz = snap.total_runs.saturating_sub(long_prev.total_runs) as f64 / long_dt;

    let mut short_i = 0;
    let mut long_i = 0;
    let mut actions = Vec::with_capacity(snap.actions.len());
    for a in &snap.actions {
        let short_dr = aligned(&short_prev.actions, &mut short_i, &a.name, |p| {
            p.name.as_str()
        })
        .map(|p| a.runs.saturating_sub(p.runs) as f64)
        .unwrap_or(0.0);
        let long_dr = aligned(&long_prev.actions, &mut long_i, &a.name, |p| {
            p.name.as_str()
        })
        .map(|p| a.runs.saturating_sub(p.runs) as f64)
        .unwrap_or(0.0);
        actions.push(ActionRate {
            name: a.name.clone(),
            runs: a.runs,
            errors: a.errors,
            active: a.active,
            workers: a.workers,
            avg_duration_ms: a.avg_duration_ms,
            last_seen_unix_ms: a.last_seen_unix_ms,
            runs_per_sec: pick_rate(short_dr / short_dt, long_dr / long_dt),
        });
    }
    ActionRateView {
        runs_per_sec: pick_rate(short_hz, long_hz),
        total_runs: snap.total_runs,
        actions,
    }
}

#[derive(Clone, Debug)]
pub struct TopicRate {
    pub name: String,
    pub total_msgs: u64,
    pub total_bytes: u64,
    pub last_seen_unix_ms: u64,
    pub msg_per_sec: f64,
    pub bytes_per_sec: f64,
}

#[derive(Clone, Debug)]
pub struct RateView {
    pub msg_per_sec: f64,
    pub bytes_per_sec: f64,
    pub total_msgs: u64,
    pub total_bytes: u64,
    pub topics: Vec<TopicRate>,
}

#[derive(Clone, Debug)]
pub struct ServiceRate {
    pub name: String,
    pub calls: u64,
    pub errors: u64,
    /// Pending-queue and correlation timeouts. Already included in `errors`.
    pub timeouts: u64,
    pub workers: u64,
    pub avg_latency_ms: u64,
    pub last_seen_unix_ms: u64,
    pub calls_per_sec: f64,
}

#[derive(Clone, Debug)]
pub struct ServiceRateView {
    pub calls_per_sec: f64,
    pub total_calls: u64,
    pub services: Vec<ServiceRate>,
}

/// Service plus action broker failures. Service `errors` already includes timeouts.
pub(super) fn broker_error_total(svc: &ServiceRateView, act: &ActionRateView) -> u64 {
    let service_errors = svc.services.iter().map(|s| s.errors).sum::<u64>();
    let action_errors = act.actions.iter().map(|a| a.errors).sum::<u64>();
    service_errors.saturating_add(action_errors)
}

#[derive(Clone, Debug)]
pub struct ActionRate {
    pub name: String,
    pub runs: u64,
    pub errors: u64,
    pub active: u64,
    pub workers: u64,
    pub avg_duration_ms: u64,
    pub last_seen_unix_ms: u64,
    pub runs_per_sec: f64,
}

#[derive(Clone, Debug)]
pub struct ActionRateView {
    pub runs_per_sec: f64,
    pub total_runs: u64,
    pub actions: Vec<ActionRate>,
}

fn unix_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::{
        action_rate_blended, pick_rate, quantize_hz, rate_view_blended, service_rate_blended,
    };
    use crate::broker::action_bus::{ActionMetricsSnapshot, ActionSnapshot};
    use crate::broker::message_bus::{MessageMetricsSnapshot, TopicSnapshot};
    use crate::broker::service_bus::{ServiceMetricsSnapshot, ServiceSnapshot};

    #[test]
    fn pick_rate_keeps_short_when_busy() {
        assert!((pick_rate(50.0, 40.0) - 50.0).abs() < f64::EPSILON);
    }

    #[test]
    fn pick_rate_uses_long_window_below_2hz() {
        assert!((pick_rate(1.0, 0.2) - 0.2).abs() < f64::EPSILON);
        assert!((pick_rate(0.0, 0.5) - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn quantize_hz_three_decimals() {
        assert_eq!(quantize_hz(0.2), 0.2);
        assert_eq!(quantize_hz(0.0), 0.0);
        assert!((quantize_hz(1.23456) - 1.235).abs() < 1e-9);
    }

    fn topic(name: &str, msgs: u64, bytes: u64) -> TopicSnapshot {
        TopicSnapshot {
            name: name.into(),
            total_msgs: msgs,
            total_bytes: bytes,
            last_seen_unix_ms: 1,
        }
    }

    #[test]
    fn blended_topic_rates_merge_sorted_names() {
        let snap = MessageMetricsSnapshot {
            total_msgs: 200,
            total_bytes: 3_000,
            topics: vec![
                topic("/a", 20, 200),
                topic("/c", 5, 50),
                topic("/e", 100, 1_000),
            ],
        };
        let short_prev = MessageMetricsSnapshot {
            total_msgs: 100,
            total_bytes: 1_000,
            topics: vec![
                topic("/a", 10, 100),
                topic("/b", 7, 70),
                topic("/e", 99, 900),
            ],
        };
        let long_prev = MessageMetricsSnapshot {
            total_msgs: 180,
            total_bytes: 5_000,
            topics: vec![topic("/b", 1, 10), topic("/c", 3, 20), topic("/d", 4, 40)],
        };

        let view = rate_view_blended(&snap, &short_prev, 1.0, &long_prev, 10.0);
        assert!((view.msg_per_sec - 100.0).abs() < 1e-9);
        assert!((view.bytes_per_sec - 2_000.0).abs() < 1e-9);
        assert_eq!(view.total_msgs, 200);
        let names: Vec<_> = view.topics.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["/a", "/c", "/e"]);

        let a = &view.topics[0];
        assert!((a.msg_per_sec - 10.0).abs() < 1e-9);
        assert!((a.bytes_per_sec - 100.0).abs() < 1e-9);

        let c = &view.topics[1];
        assert!((c.msg_per_sec - 0.2).abs() < 1e-9);
        assert!((c.bytes_per_sec - 3.0).abs() < 1e-9);

        let e = &view.topics[2];
        assert!((e.msg_per_sec - 0.0).abs() < 1e-9);
        assert!((e.bytes_per_sec - 0.0).abs() < 1e-9);
    }

    #[test]
    fn blended_topic_rate_uses_long_window_below_2hz() {
        let snap = MessageMetricsSnapshot {
            total_msgs: 12,
            total_bytes: 120,
            topics: vec![topic("/slow", 12, 120)],
        };
        let short_prev = MessageMetricsSnapshot {
            total_msgs: 11,
            total_bytes: 110,
            topics: vec![topic("/slow", 11, 110)],
        };
        let long_prev = MessageMetricsSnapshot {
            total_msgs: 10,
            total_bytes: 100,
            topics: vec![topic("/slow", 10, 100)],
        };
        let view = rate_view_blended(&snap, &short_prev, 1.0, &long_prev, 10.0);
        assert!((view.msg_per_sec - 0.2).abs() < 1e-9);
        assert!((view.bytes_per_sec - 2.0).abs() < 1e-9);
        assert!((view.topics[0].msg_per_sec - 0.2).abs() < 1e-9);
        assert!((view.topics[0].bytes_per_sec - 2.0).abs() < 1e-9);
    }

    fn service(name: &str, calls: u64) -> ServiceSnapshot {
        ServiceSnapshot {
            name: name.into(),
            calls,
            errors: 1,
            worker_died: 0,
            pending_timeout: 1,
            workers: 2,
            avg_latency_ms: 3,
            last_seen_unix_ms: 4,
        }
    }

    #[test]
    fn blended_service_rates_merge_sorted_names() {
        let snap = ServiceMetricsSnapshot {
            total_calls: 20,
            services: vec![service("/a", 10), service("/c", 4)],
        };
        let short_prev = ServiceMetricsSnapshot {
            total_calls: 19,
            services: vec![service("/a", 10), service("/b", 3)],
        };
        let long_prev = ServiceMetricsSnapshot {
            total_calls: 10,
            services: vec![service("/a", 0), service("/b", 1)],
        };
        let view = service_rate_blended(&snap, &short_prev, 1.0, &long_prev, 10.0);
        assert!((view.calls_per_sec - 1.0).abs() < 1e-9);
        assert_eq!(view.services.len(), 2);
        assert_eq!(view.services[0].name, "/a");
        assert!((view.services[0].calls_per_sec - 1.0).abs() < 1e-9);
        assert_eq!(view.services[0].errors, 1);
        assert_eq!(view.services[0].timeouts, 1);
        assert_eq!(view.services[1].name, "/c");
        assert!((view.services[1].calls_per_sec - 0.0).abs() < 1e-9);
    }

    fn action(name: &str, runs: u64) -> ActionSnapshot {
        ActionSnapshot {
            name: name.into(),
            runs,
            errors: 2,
            worker_died: 0,
            cancelled: 0,
            active: 1,
            workers: 1,
            avg_duration_ms: 5,
            last_seen_unix_ms: 6,
        }
    }

    #[test]
    fn blended_action_rates_merge_sorted_names() {
        let snap = ActionMetricsSnapshot {
            total_runs: 30,
            actions: vec![action("/a", 20), action("/c", 4)],
        };
        let short_prev = ActionMetricsSnapshot {
            total_runs: 10,
            actions: vec![action("/b", 1), action("/c", 4)],
        };
        let long_prev = ActionMetricsSnapshot {
            total_runs: 20,
            actions: vec![action("/a", 10), action("/b", 2)],
        };
        let view = action_rate_blended(&snap, &short_prev, 1.0, &long_prev, 10.0);
        assert!((view.runs_per_sec - 20.0).abs() < 1e-9);
        assert_eq!(view.actions.len(), 2);
        assert_eq!(view.actions[0].name, "/a");
        assert!((view.actions[0].runs_per_sec - 1.0).abs() < 1e-9);
        assert_eq!(view.actions[0].errors, 2);
        assert_eq!(view.actions[1].name, "/c");
        assert!((view.actions[1].runs_per_sec - 0.0).abs() < 1e-9);
    }
}
