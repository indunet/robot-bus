/// Remote message bus endpoint for a bidirectional federation link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessagePeer {
    pub broker_id: String,
    /// Peer ROUTER endpoint.
    pub fed: String,
}
