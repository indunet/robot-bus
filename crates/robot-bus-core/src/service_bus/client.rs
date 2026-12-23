//! One DEALER per client. All clients created by a native Node share a poll thread.
//! Only that thread touches the sockets, including for HWM changes and shutdown.

mod io;
#[cfg(test)]
mod tests;

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, oneshot};
use uuid::Uuid;

use crate::errors::{BusError, Result};
use crate::runtime::wake::WakingSender;
use crate::transports;
use crate::zmq::Context;
use crate::zmq_helpers::HighWaterMark;
pub(crate) use io::ServiceIo;
use io::{Command, Request, Response};

/// Bounds queued plus sent requests independently of the transport watermarks.
pub const MAX_IN_FLIGHT: usize = 64;

pub struct ServiceClient {
    context: Context,
    endpoint: String,
    id: Uuid,
    slots: Arc<Semaphore>,
    tx: WakingSender<Command>,
    // Standalone clients own their poll loop. Node clients only hold a sender.
    owner: Option<ServiceIo>,
}

impl ServiceClient {
    pub(crate) fn context(&self) -> &Context {
        &self.context
    }

    pub fn new(endpoint: Option<&str>) -> Result<Self> {
        Self::with_hwm(endpoint, HighWaterMark::RPC)
    }

    pub fn with_hwm(endpoint: Option<&str>, hwm: HighWaterMark) -> Result<Self> {
        Self::with_context_hwm(&Context::new(), endpoint, hwm)
    }

    /// Create a standalone client using a shared ZeroMQ context (required for inproc).
    pub fn with_context_hwm(
        context: &Context,
        endpoint: Option<&str>,
        hwm: HighWaterMark,
    ) -> Result<Self> {
        let endpoint = match endpoint {
            Some(ep) => ep.to_string(),
            None => transports::service_frontend_endpoint("localhost", "tcp")
                .map_err(BusError::Protocol)?,
        };
        let io = ServiceIo::start(context)?;
        let mut client = io.open(context, endpoint, hwm, None)?;
        client.owner = Some(io);
        Ok(client)
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Stop accepting calls and wake pending callers. Does not cancel work at the server.
    pub fn close(&self) {
        if !self.is_closed() {
            self.slots.close();
            if let Some(owner) = &self.owner {
                owner.stop();
            } else {
                let _ = self.tx.send(Command::Close(self.id));
            }
        }
    }

    pub fn is_closed(&self) -> bool {
        self.slots.is_closed()
    }

    pub fn high_water_mark(&self) -> Result<HighWaterMark> {
        self.hwm(None)
    }

    pub fn set_high_water_mark(&self, hwm: HighWaterMark) -> Result<()> {
        self.hwm(Some(hwm)).map(drop)
    }

    fn hwm(&self, value: Option<HighWaterMark>) -> Result<HighWaterMark> {
        if self.is_closed() {
            return Err(BusError::Closed);
        }
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Command::Hwm(self.id, value, reply))
            .map_err(|_| BusError::Closed)?;
        rx.recv().map_err(|_| BusError::Closed)?
    }

    pub fn call(
        &self,
        service_name: &str,
        body: &[u8],
        request_id: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>> {
        self.call_with_deadline(service_name, body, request_id, deadline(timeout)?)
    }

    /// Share one deadline across admission, dispatch and reply.
    #[doc(hidden)]
    pub fn call_with_deadline(
        &self,
        service_name: &str,
        body: &[u8],
        request_id: Option<&str>,
        deadline: Option<Instant>,
    ) -> Result<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        self.submit(service_name, body, request_id, deadline, Response::Sync(tx))?;
        match deadline {
            Some(end) => rx
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .map_err(|err| match err {
                    mpsc::RecvTimeoutError::Timeout => timeout_error(service_name),
                    mpsc::RecvTimeoutError::Disconnected => BusError::Closed,
                })?,
            None => rx.recv().map_err(|_| BusError::Closed)?,
        }
    }

    /// Concurrent calls can complete in any order. Dropping the future stops waiting
    /// locally. Calls already sent to the broker may still execute.
    pub async fn call_async(
        &self,
        service_name: &str,
        body: &[u8],
        request_id: Option<&str>,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>> {
        self.call_async_with_deadline(service_name, body, request_id, deadline(timeout)?)
            .await
    }

    /// The WebSocket gateway includes admission wait time in this deadline.
    #[doc(hidden)]
    pub async fn call_async_with_deadline(
        &self,
        service_name: &str,
        body: &[u8],
        request_id: Option<&str>,
        deadline: Option<Instant>,
    ) -> Result<Vec<u8>> {
        let (tx, rx) = oneshot::channel();
        self.submit(
            service_name,
            body,
            request_id,
            deadline,
            Response::Async(tx),
        )?;
        rx.await.map_err(|_| BusError::Closed)?
    }

    fn submit(
        &self,
        service: &str,
        body: &[u8],
        request_id: Option<&str>,
        deadline: Option<Instant>,
        reply: Response,
    ) -> Result<()> {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(timeout_error(service));
        }
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|err| match err {
                tokio::sync::TryAcquireError::Closed => BusError::Closed,
                tokio::sync::TryAcquireError::NoPermits => BusError::Busy {
                    name: service.to_owned(),
                },
            })?;
        // A caller-supplied label can be reused after a timeout, even while its
        // previous request is still executing. Never use the label alone for routing.
        let uuid = Uuid::new_v4();
        let wire_id = match request_id {
            Some(label) => format!("{}:{label}", uuid.simple()),
            None => uuid.simple().to_string(),
        };
        let request = Request {
            service: service.to_owned(),
            deadline,
            reply,
            permit,
        };
        self.tx
            .send(Command::Call(self.id, wire_id, body.to_vec(), request))
            .map_err(|_| BusError::Closed)
    }
}

impl Drop for ServiceClient {
    fn drop(&mut self) {
        self.close();
    }
}

fn deadline(timeout: Option<Duration>) -> Result<Option<Instant>> {
    timeout
        .map(|d| {
            Instant::now()
                .checked_add(d)
                .ok_or_else(|| BusError::Protocol("service timeout is too large".into()))
        })
        .transpose()
}

fn timeout_error(service: &str) -> BusError {
    BusError::Timeout(format!("service '{service}' timed out"))
}
