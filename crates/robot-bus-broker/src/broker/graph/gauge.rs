//! Live service and action worker counts, updated by the broker loops.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Receiver, Sender, unbounded};

/// Which registry a count belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerKind {
    Service,
    Action,
}

impl WorkerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Action => "action",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "service" | "services" => Some(Self::Service),
            "action" | "actions" => Some(Self::Action),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Availability {
    pub kind: WorkerKind,
    pub name: String,
    pub workers: u64,
}

/// Shared worker gauges. `set` publishes a change when the count actually moves.
pub struct WorkerGauge {
    services: Mutex<HashMap<String, u64>>,
    actions: Mutex<HashMap<String, u64>>,
    tx: Sender<Availability>,
}

impl WorkerGauge {
    pub fn pair() -> (Arc<Self>, Receiver<Availability>) {
        let (tx, rx) = unbounded();
        (
            Arc::new(Self {
                services: Mutex::new(HashMap::new()),
                actions: Mutex::new(HashMap::new()),
                tx,
            }),
            rx,
        )
    }

    /// Counts are recorded, but nobody is listening for changes.
    pub fn detached() -> Arc<Self> {
        let (gauge, rx) = Self::pair();
        drop(rx);
        gauge
    }

    pub fn get(&self, kind: WorkerKind, name: &str) -> u64 {
        let map = match kind {
            WorkerKind::Service => &self.services,
            WorkerKind::Action => &self.actions,
        };
        let guard = map.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(count) = guard.get(name) {
            return *count;
        }
        let alternate = if let Some(rest) = name.strip_prefix('/') {
            rest.to_string()
        } else {
            format!("/{name}")
        };
        guard.get(&alternate).copied().unwrap_or(0)
    }

    /// Store `workers`. A zero count drops the name. Unchanged values are ignored.
    pub fn set(&self, kind: WorkerKind, name: &str, workers: u64) {
        let map = match kind {
            WorkerKind::Service => &self.services,
            WorkerKind::Action => &self.actions,
        };
        let mut guard = map.lock().unwrap_or_else(|err| err.into_inner());
        let prev = guard.get(name).copied().unwrap_or(0);
        if prev == workers {
            return;
        }
        if workers == 0 {
            guard.remove(name);
        } else {
            guard.insert(name.to_string(), workers);
        }
        drop(guard);
        let _ = self.tx.send(Availability {
            kind,
            name: name.to_string(),
            workers,
        });
    }
}
