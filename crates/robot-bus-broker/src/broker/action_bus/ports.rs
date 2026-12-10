//! Action-bus bind defaults.
//!
//! TCP defaults use port `0` so the OS assigns a free port at bind time.

pub const FRONTEND_PORT: u16 = 0;
pub const BACKEND_PORT: u16 = 0;

pub const FRONTEND_CHANNEL: &str = "action_bus/frontend";
pub const BACKEND_CHANNEL: &str = "action_bus/backend";

pub const DEFAULT_FRONTEND_BIND: &str = "tcp://0.0.0.0:0";
pub const DEFAULT_BACKEND_BIND: &str = "tcp://0.0.0.0:0";

/// Feedback streams can be bursty; allow a deeper queue than `message_bus`
/// (which uses 2 to prefer dropping over buffering for real-time frames).
pub const DEFAULT_SND_HWM: i32 = 8;
pub const DEFAULT_RCV_HWM: i32 = 8;

/// Worker heartbeat protocol.
///
/// Workers send `HEARTBEAT` every `HEARTBEAT_INTERVAL_MS`; the broker evicts a
/// worker if no frame is seen within `HEARTBEAT_TIMEOUT_MS`.
pub const DEFAULT_HEARTBEAT_INTERVAL_MS: u64 = 2500;
pub const DEFAULT_HEARTBEAT_TIMEOUT_MS: u64 = 7500;

/// How long a dispatched goal may run before the broker answers `RPC_TIMEOUT`, cancels it
/// at the worker and forgets it. `0` disables the limit.
///
/// This is a safety net for a worker that stays alive but never finishes a goal; it must
/// be longer than the longest goal you expect to run.
pub const DEFAULT_GOAL_TIMEOUT_MS: u64 = 3_600_000;

/// How long a goal may sit queued waiting for a worker before `NO_WORKER`.
pub const DEFAULT_PENDING_TIMEOUT_MS: u64 = 5000;
