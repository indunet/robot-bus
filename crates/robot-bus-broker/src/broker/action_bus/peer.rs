/// Remote action bus endpoint for a bidirectional federation link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionPeer {
    pub broker_id: String,
    /// Peer ROUTER endpoint.
    pub backend: String,
}
