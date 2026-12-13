//! Wire-level command / identity constants for service federation.

pub(super) use crate::broker::rpc_link::{CMD_JOIN, CMD_JOIN_ACK, CMD_READY_FED, DEFER};

pub(super) const CMD_READY: &[u8] = b"READY";
pub(super) const CMD_HEARTBEAT: &[u8] = b"HEARTBEAT";
pub(super) const CMD_DISCONNECT: &[u8] = b"DISCONNECT";

/// Request from the joining broker to the joined one: `[FED_CALL][corr][svc][req_id][body]`.
pub(super) const CMD_FED_CALL: &[u8] = b"FED_CALL";
/// Reply of the joined broker: `[FED_REPLY][corr][svc][req_id][body]`.
pub(super) const CMD_FED_REPLY: &[u8] = b"FED_REPLY";

/// Registry identity of services reachable through our own joining link (calls go out
/// over the DEALER as `FED_CALL`).
pub(super) const LINK_ID_PREFIX: &str = "fedlink/";
pub(super) const FED_REQ_PREFIX: &str = "fedreq/";

pub(super) const POLL_CAP_MS: i64 = 200;
