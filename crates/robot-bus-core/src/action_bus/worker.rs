//! DEALER worker for the action bus backend.

use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Instant;

use crate::errors::{BusError, Result};
pub use crate::runtime::ActionGoalHandler;
use crate::runtime::dispatch::{dispatch_registration, flush_reply_queue, tick_heartbeats};
use crate::runtime::queues::ReplyMessage;
use crate::runtime::registrations::{ActionRegistration, Registration};
use crate::runtime::wake::{WakeReceiver, WakingSender, executor_wake_pair};
use crate::runtime::{CallbackGroup, WorkerPool};
use crate::transports;
use crate::zmq::{self, Context, Socket};
use crate::zmq_helpers::HighWaterMark;

pub struct ActionWorker {
    pub action_name: String,
    endpoint: String,
    registration: Option<Registration>,
    pool: WorkerPool,
    wake: Option<WakeReceiver>,
    reply_tx: WakingSender<ReplyMessage>,
    reply_rx: mpsc::Receiver<ReplyMessage>,
}

impl ActionWorker {
    pub fn new(
        action_name: impl Into<String>,
        handler: ActionGoalHandler,
        endpoint: Option<&str>,
        identity: Option<&str>,
        heartbeat_interval_ms: u64,
    ) -> Result<Self> {
        Self::with_hwm(
            action_name,
            handler,
            endpoint,
            identity,
            heartbeat_interval_ms,
            HighWaterMark::ACTION,
        )
    }

    pub fn with_hwm(
        action_name: impl Into<String>,
        handler: ActionGoalHandler,
        endpoint: Option<&str>,
        identity: Option<&str>,
        heartbeat_interval_ms: u64,
        hwm: HighWaterMark,
    ) -> Result<Self> {
        Self::with_context_hwm(
            &Context::new(),
            action_name,
            handler,
            endpoint,
            identity,
            heartbeat_interval_ms,
            hwm,
        )
    }

    /// Create a worker using a shared ZeroMQ context (required for inproc).
    pub fn with_context_hwm(
        context: &Context,
        action_name: impl Into<String>,
        handler: ActionGoalHandler,
        endpoint: Option<&str>,
        identity: Option<&str>,
        heartbeat_interval_ms: u64,
        hwm: HighWaterMark,
    ) -> Result<Self> {
        let action_name = action_name.into();
        let endpoint = match endpoint {
            Some(ep) => ep.to_string(),
            None => transports::action_backend_endpoint("localhost", "tcp")
                .map_err(|e| crate::errors::BusError::Protocol(e))?,
        };
        let reg = ActionRegistration::create(
            0,
            context,
            &action_name,
            handler,
            CallbackGroup::mutually_exclusive(),
            &endpoint,
            identity,
            heartbeat_interval_ms,
            hwm,
        )?;
        let (waker, wake) = executor_wake_pair(context);
        let (tx, reply_rx) = mpsc::channel();
        Ok(Self {
            action_name,
            endpoint,
            registration: Some(Registration::Action(reg)),
            pool: WorkerPool::new(1),
            wake,
            reply_tx: WakingSender::new(tx, waker),
            reply_rx,
        })
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    fn socket(&self) -> Result<&Socket> {
        self.registration
            .as_ref()
            .map(Registration::socket)
            .ok_or(BusError::Closed)
    }

    pub fn high_water_mark(&self) -> Result<HighWaterMark> {
        Ok(HighWaterMark::from_socket(self.socket()?)?)
    }

    pub fn set_high_water_mark(&self, hwm: HighWaterMark) -> Result<()> {
        hwm.apply(self.socket()?)?;
        Ok(())
    }

    /// Poll for a goal, cancellation or reply. Keep polling while a goal is running.
    pub fn serve_once(&mut self, timeout_ms: i64) -> Result<bool> {
        let Some(reg) = self.registration.as_mut() else {
            return Ok(false);
        };
        tick_heartbeats(std::slice::from_mut(reg), Instant::now());
        // Only the polling thread touches the DEALER. The handler runs on a
        // single worker and wakes us for each feedback or final result.
        let socket = reg.socket().as_poll_item(zmq::POLLIN);
        let (readable, woke) = if let Some(wake) = &self.wake {
            let mut items = [socket, wake.poll_item()];
            zmq::poll(&mut items, timeout_ms)?;
            if items[1].is_readable() {
                wake.clear();
            }
            (items[0].is_readable(), items[1].is_readable())
        } else {
            let mut items = [socket];
            zmq::poll(
                &mut items,
                if timeout_ms < 0 {
                    10
                } else {
                    timeout_ms.min(10)
                },
            )?;
            (items[0].is_readable(), false)
        };
        if readable {
            dispatch_registration(reg, &self.reply_tx, Some(&self.pool));
        }
        flush_reply_queue(std::slice::from_mut(reg), &self.reply_rx);
        Ok(readable || woke)
    }

    pub fn serve(&mut self) {
        while self.registration.is_some() {
            let _ = self.serve_once(500);
        }
    }

    pub fn close(&mut self) {
        if let Some(Registration::Action(reg)) = self.registration.take() {
            if let Ok(inflight) = reg.inflight.lock() {
                for flag in inflight.values() {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            reg.disconnect();
        }
    }
}

impl Drop for ActionWorker {
    fn drop(&mut self) {
        self.close();
    }
}
