//! Wire-level command / kind / error constants for action federation.

pub(super) use crate::broker::rpc_link::{
    CMD_JOIN, CMD_JOIN_ACK, CMD_READY_FED, DEFER, FED_ID_PREFIX,
};

pub(super) const CMD_READY: &[u8] = b"READY";
pub(super) const CMD_HEARTBEAT: &[u8] = b"HEARTBEAT";
pub(super) const CMD_DISCONNECT: &[u8] = b"DISCONNECT";

pub(super) const KIND_GOAL: &[u8] = b"GOAL";
pub(super) const KIND_FEEDBACK: &[u8] = b"FEEDBACK";
pub(super) const KIND_RESULT: &[u8] = b"RESULT";
pub(super) const KIND_CANCEL: &[u8] = b"CANCEL";

pub(super) const ERR_NO_WORKER: &[u8] = b"NO_WORKER";
pub(super) const ERR_WORKER_DIED: &[u8] = b"WORKER_DIED";
pub(super) const ERR_NO_GOAL: &[u8] = b"NO_GOAL";
pub(super) const ERR_CANCELLED: &[u8] = b"CANCELLED";
/// Clients decode this as `BusError::Timeout`.
pub(super) const ERR_GOAL_TIMEOUT: &[u8] = b"RPC_TIMEOUT";

pub(super) const POLL_CAP_MS: i64 = 200;
pub(super) const MAX_PENDING: usize = 64;
