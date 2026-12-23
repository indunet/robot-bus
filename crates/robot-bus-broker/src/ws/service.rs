//! WebSocket service calls multiplex over a single native DEALER.
//! Keep the gateway admission budget independent of the socket high-water marks.

use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

use super::rpc_status::{Code, RpcStatus};
use crate::errors::BusError;
use crate::service_bus::ServiceClient;
#[cfg(test)]
use crate::zmq::{self, Context};

const MAX_ACTIVE_CALLS: usize = 8;
const MAX_PENDING_CALLS: usize = 256;

#[derive(Clone)]
pub struct WsServiceHandler {
    client: Arc<ServiceClient>,
    available: Arc<Semaphore>,
    admission: Arc<Semaphore>,
}

impl std::fmt::Debug for WsServiceHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsServiceHandler")
            .field("frontend", &self.client.endpoint())
            .field("max_active", &MAX_ACTIVE_CALLS)
            .finish()
    }
}

impl WsServiceHandler {
    pub fn new(service_frontend: impl Into<String>) -> Self {
        let client = ServiceClient::new(Some(&service_frontend.into()))
            .unwrap_or_else(|err| panic!("service client init failed: {err}"));
        Self {
            client: Arc::new(client),
            available: Arc::new(Semaphore::new(MAX_ACTIVE_CALLS)),
            admission: Arc::new(Semaphore::new(MAX_ACTIVE_CALLS + MAX_PENDING_CALLS)),
        }
    }

    pub async fn call_service(
        &self,
        service_name: String,
        body: Vec<u8>,
        request_id: String,
        timeout_ms: u32,
    ) -> Result<Vec<u8>, RpcStatus> {
        if service_name.is_empty() {
            return Err(RpcStatus::invalid_argument("service_name is required"));
        }

        let deadline = timeout_from_ms(timeout_ms).map(|timeout| Instant::now() + timeout);
        let _admission = self.admission.try_acquire().map_err(|_| {
            RpcStatus::new(Code::ResourceExhausted, format!("busy '{service_name}'"))
        })?;
        let call = async {
            let _active = self
                .available
                .acquire()
                .await
                .map_err(|_| RpcStatus::unavailable("service gateway closed"))?;
            let label = (!request_id.is_empty()).then_some(request_id.as_str());
            self.client
                .call_async_with_deadline(&service_name, &body, label, deadline)
                .await
                .map_err(bus_status)
        };
        match deadline {
            Some(deadline) => tokio::time::timeout_at(deadline.into(), call)
                .await
                .map_err(|_| RpcStatus::deadline_exceeded("service call deadline exceeded"))?,
            None => call.await,
        }
    }
}

fn bus_status(err: BusError) -> RpcStatus {
    match err {
        BusError::Busy { name } => {
            RpcStatus::new(Code::ResourceExhausted, format!("busy '{name}'"))
        }
        BusError::Timeout(msg) => RpcStatus::deadline_exceeded(msg),
        BusError::NoWorker { name } => RpcStatus::unavailable(format!("no worker for '{name}'")),
        BusError::WorkerDied { name } => {
            RpcStatus::unavailable(format!("worker died for '{name}'"))
        }
        BusError::Cancelled { name } => RpcStatus::cancelled(format!("cancelled '{name}'")),
        other => RpcStatus::internal(other.to_string()),
    }
}

fn timeout_from_ms(timeout_ms: u32) -> Option<Duration> {
    if timeout_ms == 0 {
        None
    } else {
        Some(Duration::from_millis(u64::from(timeout_ms)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handler() -> (WsServiceHandler, zmq::Socket) {
        let context = Context::new();
        let server = context.socket(zmq::SocketType::ROUTER).unwrap();
        server.set_linger(0).unwrap();
        server.bind("tcp://127.0.0.1:*").unwrap();
        let endpoint = server.get_last_endpoint().unwrap().unwrap();
        (WsServiceHandler::new(endpoint), server)
    }

    #[tokio::test]
    async fn deadline_includes_waiting_for_admission() {
        let (handler, server) = handler();
        let held = Arc::clone(&handler.available)
            .acquire_many_owned(MAX_ACTIVE_CALLS as u32)
            .await
            .unwrap();
        let start = Instant::now();
        let result = handler
            .call_service("echo".into(), vec![], "expired".into(), 40)
            .await;
        drop(held);
        assert_eq!(result.unwrap_err().code(), Code::DeadlineExceeded);
        assert!(start.elapsed() < Duration::from_millis(500));
        assert_eq!(
            handler.admission.available_permits(),
            MAX_ACTIVE_CALLS + MAX_PENDING_CALLS
        );
        assert!(
            !crate::zmq_helpers::poll_readable(&server, 100).unwrap(),
            "expired call was dispatched"
        );
    }

    #[tokio::test]
    async fn full_admission_queue_fails_immediately() {
        let (handler, _server) = handler();
        let _held = Arc::clone(&handler.admission)
            .acquire_many_owned((MAX_ACTIVE_CALLS + MAX_PENDING_CALLS) as u32)
            .await
            .unwrap();
        let result = handler
            .call_service("echo".into(), vec![], String::new(), 0)
            .await;
        assert_eq!(result.unwrap_err().code(), Code::ResourceExhausted);
    }

    #[tokio::test]
    async fn shared_dealer_matches_out_of_order_calls_across_services() {
        let (handler, server) = handler();
        let peer = std::thread::spawn(move || {
            server.set_rcvtimeo(2000).unwrap();
            let a = server.recv_multipart(0).unwrap();
            let b = server.recv_multipart(0).unwrap();
            assert_eq!(a[0], b[0]);
            assert_ne!(a[2], b[2]);
            server.send_multipart(b, 0).unwrap();
            server.send_multipart(a, 0).unwrap();
            server
        });
        let (first, second) = tokio::join!(
            handler.call_service("a".into(), vec![1], "id".into(), 3000),
            handler.call_service("b".into(), vec![2], "id".into(), 3000),
        );
        peer.join().unwrap();
        assert_eq!(first.unwrap(), vec![1]);
        assert_eq!(second.unwrap(), vec![2]);
        assert_eq!(handler.available.available_permits(), MAX_ACTIVE_CALLS);
        assert_eq!(
            handler.admission.available_permits(),
            MAX_ACTIVE_CALLS + MAX_PENDING_CALLS
        );
    }
}
