//! Transport selected when a node is constructed.

mod ws;
mod zmq;

use super::NodeOptions;
use super::options::ws_mode_unsupported;
use crate::errors::{BusError, Result};
use crate::runtime::executors::ExecutorHandle;
use crate::runtime::session::BrokerSession;

/// Active transport. Constructed once from [`NodeOptions::is_ws`](NodeOptions::is_ws).
pub(super) enum NodeTransport {
    Zmq(zmq::ZmqBackend),
    Ws(ws::WsBackend),
}

impl NodeTransport {
    pub(super) fn new(options: &NodeOptions, session: &BrokerSession) -> Self {
        if options.is_ws() {
            Self::Ws(ws::WsBackend::start(options, session))
        } else {
            Self::Zmq(zmq::ZmqBackend::new())
        }
    }

    /// Server registration and executor-owned action callbacks are native only.
    pub(super) fn native(&mut self, operation: &str) -> Result<&mut zmq::ZmqBackend> {
        match self {
            Self::Zmq(zmq) => Ok(zmq),
            Self::Ws(_) => Err(ws_mode_unsupported(operation)),
        }
    }

    pub(super) fn executor_handle(&self) -> Option<&ExecutorHandle> {
        match self {
            Self::Zmq(zmq) => zmq.executor_handle(),
            Self::Ws(_) => None,
        }
    }

    pub(super) fn attach_executor(&mut self, handle: ExecutorHandle) -> Result<()> {
        match self {
            Self::Zmq(zmq) => zmq.attach_executor(handle),
            Self::Ws(_) => Err(BusError::Protocol(
                "WebSocket RPC node cannot attach to a ZMQ executor".into(),
            )),
        }
    }

    #[cfg(test)]
    pub(super) fn has_owned_executor(&self) -> bool {
        match self {
            Self::Zmq(inner) => inner.has_owned_executor(),
            Self::Ws(_) => false,
        }
    }
}
