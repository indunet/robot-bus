//! Action-bus frame builders.

use super::super::protocol::{KIND_CANCEL, KIND_GOAL};

/// Build the 6-frame message the broker sends to a worker via the backend
/// ROUTER for a GOAL: `[worker_id][client_id][action][goal_id][GOAL][body]`.
pub fn build_worker_goal(
    worker_id: &[u8],
    client_id: &[u8],
    action: &[u8],
    goal_id: &[u8],
    body: &[u8],
) -> Vec<Vec<u8>> {
    vec![
        worker_id.to_vec(),
        client_id.to_vec(),
        action.to_vec(),
        goal_id.to_vec(),
        KIND_GOAL.to_vec(),
        body.to_vec(),
    ]
}

/// Build the 6-frame message the broker sends to a worker for a CANCEL:
/// `[worker_id][client_id][action][goal_id][CANCEL][body]`.
pub fn build_worker_cancel(
    worker_id: &[u8],
    client_id: &[u8],
    action: &[u8],
    goal_id: &[u8],
    body: &[u8],
) -> Vec<Vec<u8>> {
    vec![
        worker_id.to_vec(),
        client_id.to_vec(),
        action.to_vec(),
        goal_id.to_vec(),
        KIND_CANCEL.to_vec(),
        body.to_vec(),
    ]
}

/// Build the reply the broker sends to a client (DEALER) via the frontend
/// ROUTER. DEALER expects no empty delimiter:
/// `[client_id][action][goal_id][kind][body]`.
pub fn build_client_reply(
    client_id: &[u8],
    action: &[u8],
    goal_id: &[u8],
    kind: &[u8],
    body: &[u8],
) -> Vec<Vec<u8>> {
    vec![
        client_id.to_vec(),
        action.to_vec(),
        goal_id.to_vec(),
        kind.to_vec(),
        body.to_vec(),
    ]
}

/// Build the error body: `prefix` + `0x00` + `action`.
pub fn build_error_body(prefix: &[u8], action: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(prefix.len() + 1 + action.len());
    v.extend_from_slice(prefix);
    v.push(0);
    v.extend_from_slice(action);
    v
}
