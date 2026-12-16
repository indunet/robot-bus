//! Topology, topic types, and worker gauges owned by the broker.

use std::sync::{Arc, Mutex};

use crate::broker::message_bus::{MessageMetrics, TransportFilters};

use super::gauge::WorkerGauge;
use super::topic_registry::TopicTypeRegistry;
use super::topology_registry::TopologyRegistry;

/// Where graph-plane log lines go. The console installs its event ring; otherwise
/// lines go to the process log.
pub trait GraphLog: Send + Sync {
    fn emit(&self, level: &str, source: &str, message: String);
}

struct StdLog;

impl GraphLog for StdLog {
    fn emit(&self, level: &str, source: &str, message: String) {
        match level {
            "WARN" | "ERROR" => log::warn!("{source}: {message}"),
            _ => log::info!("{source}: {message}"),
        }
    }
}

/// Registries the broker keeps whether or not the console HTTP API is on.
pub struct GraphState {
    pub(super) demand_instance: String,
    /// Presence only. XPUB aggregates local sockets and federation links.
    pub(crate) transport_filters: TransportFilters,
    pub topic_types: Arc<TopicTypeRegistry>,
    pub topology: Arc<TopologyRegistry>,
    pub workers: Arc<WorkerGauge>,
    /// Present when the console is recording message rates. Stale-topic reaping
    /// uses it; without it, types still expire from the topology alone.
    pub metrics: Option<Arc<MessageMetrics>>,
    log: Mutex<Arc<dyn GraphLog>>,
}

impl GraphState {
    pub fn new(metrics: Option<Arc<MessageMetrics>>, workers: Arc<WorkerGauge>) -> Arc<Self> {
        Self::with_instance(metrics, workers, uuid::Uuid::new_v4())
    }

    pub(crate) fn with_instance(
        metrics: Option<Arc<MessageMetrics>>,
        workers: Arc<WorkerGauge>,
        instance: uuid::Uuid,
    ) -> Arc<Self> {
        Arc::new(Self {
            demand_instance: instance.to_string(),
            transport_filters: TransportFilters::default(),
            topic_types: TopicTypeRegistry::new(),
            topology: TopologyRegistry::new(),
            workers,
            metrics,
            log: Mutex::new(Arc::new(StdLog)),
        })
    }

    pub fn set_log(&self, log: Arc<dyn GraphLog>) {
        *self.log.lock().unwrap_or_else(|err| err.into_inner()) = log;
    }

    pub fn emit(&self, level: &str, source: &str, message: impl Into<String>) {
        self.log
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .emit(level, source, message.into());
    }
}
