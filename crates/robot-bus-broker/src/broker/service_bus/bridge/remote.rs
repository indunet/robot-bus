//! Peer DEALER links and federation correlation helpers.

use crate::broker::rpc_link::RpcBackend;
pub(super) use crate::broker::rpc_link::{
    LinkKind, PeerLink, connect_peer, find_in_link, find_join_link, parse_fed_broker_id,
};
use std::time::Instant;
use uuid::Uuid;

use super::protocol::{CMD_FED_REPLY, FED_REQ_PREFIX, LINK_ID_PREFIX};

impl PeerLink {
    /// Send the answer to a request that came in over this link.
    ///
    /// Out (the peer calls us as a worker): the plain 4-frame reply the peer's backend
    /// expects. In (the peer joined us): a `FED_REPLY`.
    pub(super) fn send_reply(
        &self,
        backend: &RpcBackend,
        client_id: &[u8],
        svc: &[u8],
        req_id: &[u8],
        body: &[u8],
    ) -> bool {
        match &self.kind {
            LinkKind::Out(_) => self.send(backend, &[client_id, svc, req_id, body]),
            LinkKind::In(_) => self.send(backend, &[CMD_FED_REPLY, client_id, svc, req_id, body]),
        }
    }

    /// Registry identity of the services this peer offers over our own joining link.
    pub(super) fn link_identity(&self) -> Option<Vec<u8>> {
        match (&self.kind, &self.peer_broker_id) {
            (LinkKind::Out(_), Some(id)) => Some(link_identity(id)),
            _ => None,
        }
    }
}

pub(super) fn link_identity(peer_id: &str) -> Vec<u8> {
    format!("{LINK_ID_PREFIX}{peer_id}").into_bytes()
}

pub(super) enum ReplyTarget {
    Frontend { has_req_delim: bool },
    Peer { peer_idx: usize },
}

pub(super) struct CorrEntry {
    pub(super) target: ReplyTarget,
    pub(super) original_client_id: Vec<u8>,
    pub(super) service: Vec<u8>,
    pub(super) request_id: Vec<u8>,
    pub(super) worker_identity: Vec<u8>,
    pub(super) queued_at: Instant,
}

pub(super) struct PendingRequest {
    pub(super) client_identity: Vec<u8>,
    pub(super) service: Vec<u8>,
    pub(super) request_id: Vec<u8>,
    pub(super) body: Vec<u8>,
    pub(super) has_req_delim: bool,
    pub(super) hop_path: String,
    pub(super) peer_idx: Option<usize>,
    pub(super) queued_at: Instant,
}

/// Registry identity of a peer route: a worker-side `fed/<id>` DEALER or our own
/// `fedlink/<id>` joining link. Requests to either need a correlation id.
pub(in crate::broker::service_bus) fn is_fed_identity(identity: &[u8]) -> bool {
    parse_fed_broker_id(identity).is_some() || parse_link_broker_id(identity).is_some()
}

pub(super) fn parse_link_broker_id(identity: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(identity).ok()?;
    s.strip_prefix(LINK_ID_PREFIX)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

pub(super) fn make_corr_id(hops: &str) -> Vec<u8> {
    let corr = Uuid::new_v4().simple().to_string();
    format!("{FED_REQ_PREFIX}{corr}/{hops}").into_bytes()
}

pub(super) fn parse_corr_id(id: &[u8]) -> Option<(String, String)> {
    let s = std::str::from_utf8(id).ok()?;
    let rest = s.strip_prefix(FED_REQ_PREFIX)?;
    let (corr, hops) = rest.split_once('/')?;
    Some((corr.to_string(), hops.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fed_identity_parse() {
        assert_eq!(
            parse_fed_broker_id(b"fed/broker-a").as_deref(),
            Some("broker-a")
        );
        assert!(parse_fed_broker_id(b"worker-1").is_none());
    }

    #[test]
    fn corr_id_roundtrip() {
        let id = make_corr_id("a,b");
        let (corr, hops) = parse_corr_id(&id).unwrap();
        assert!(!corr.is_empty());
        assert_eq!(hops, "a,b");
    }
}
