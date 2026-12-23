//! The poll loop owns every DEALER. Commands never wait on a remote socket.
//! A permit follows each call from enqueue through completion, including time
//! spent waiting for an offline or backpressured peer.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use uuid::Uuid;

use super::{MAX_IN_FLIGHT, ServiceClient, timeout_error};
use crate::errors::{BusError, Result, parse_error_body};
use crate::runtime::TopologyEndpointGuard;
use crate::runtime::wake::{WakeReceiver, Waker, WakingSender, executor_wake_pair};
use crate::zmq::{self, Context, Socket, SocketType};
use crate::zmq_helpers::{HighWaterMark, apply_rpc_options_with};

pub(super) enum Response {
    Sync(mpsc::Sender<Result<Vec<u8>>>),
    Async(oneshot::Sender<Result<Vec<u8>>>),
}

pub(super) struct Request {
    pub service: String,
    pub deadline: Option<Instant>,
    pub reply: Response,
    pub permit: OwnedSemaphorePermit,
}

impl Request {
    fn abandoned(&self) -> bool {
        matches!(&self.reply, Response::Async(tx) if tx.is_closed())
    }

    fn finish(self, result: Result<Vec<u8>>) {
        drop(self.permit);
        match self.reply {
            Response::Sync(tx) => {
                let _ = tx.send(result);
            }
            Response::Async(tx) => {
                let _ = tx.send(result);
            }
        }
    }

    fn timeout(self) {
        let err = timeout_error(&self.service);
        self.finish(Err(err));
    }
}

pub(super) enum Command {
    Open(Uuid, Link),
    Call(Uuid, String, Vec<u8>, Request),
    Hwm(
        Uuid,
        Option<HighWaterMark>,
        mpsc::Sender<Result<HighWaterMark>>,
    ),
    Close(Uuid),
}

pub(crate) struct ServiceIo {
    tx: WakingSender<Command>,
    stop: Arc<AtomicBool>,
    waker: Waker,
    thread: Option<JoinHandle<()>>,
}

impl ServiceIo {
    pub(crate) fn start(context: &Context) -> Result<Self> {
        let (waker, wake_rx) = executor_wake_pair(context);
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let shutdown = stop.clone();
        let thread = thread::Builder::new()
            .name("rbus-service-io".into())
            .spawn(move || run(rx, wake_rx, shutdown))
            .map_err(|e| BusError::Protocol(format!("start service I/O: {e}")))?;
        Ok(Self {
            tx: WakingSender::new(tx, waker.clone()),
            stop,
            waker,
            thread: Some(thread),
        })
    }

    pub(super) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.waker.wake();
    }

    pub(crate) fn open(
        &self,
        context: &Context,
        endpoint: String,
        hwm: HighWaterMark,
        topology: Option<Arc<TopologyEndpointGuard>>,
    ) -> Result<ServiceClient> {
        let socket = context.socket(SocketType::DEALER)?;
        apply_rpc_options_with(&socket, hwm)?;
        socket.connect(&endpoint)?;
        let id = Uuid::new_v4();
        let slots = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
        let link = Link {
            socket,
            slots: slots.clone(),
            _topology: topology,
            queue: VecDeque::new(),
            pending: HashMap::new(),
        };
        self.tx
            .send(Command::Open(id, link))
            .map_err(|_| BusError::Closed)?;
        Ok(ServiceClient {
            context: context.clone(),
            endpoint,
            id,
            slots,
            tx: self.tx.clone(),
            owner: None,
        })
    }
}

impl Drop for ServiceIo {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) struct Link {
    socket: Socket,
    slots: Arc<Semaphore>,
    _topology: Option<Arc<TopologyEndpointGuard>>,
    queue: VecDeque<(String, Vec<u8>, Request)>,
    pending: HashMap<String, Request>,
}

impl Drop for Link {
    fn drop(&mut self) {
        // Dropping response senders wakes sync and async waiters with Closed.
        self.slots.close();
    }
}

impl Link {
    fn hwm(&self, value: Option<HighWaterMark>) -> Result<HighWaterMark> {
        if let Some(hwm) = value {
            hwm.apply(&self.socket)?;
        }
        Ok(HighWaterMark::from_socket(&self.socket)?)
    }

    fn receive(&mut self) -> Result<()> {
        for _ in 0..MAX_IN_FLIGHT {
            let mut frames = match self.socket.recv_multipart(zmq::DONTWAIT) {
                Ok(frames) => frames,
                Err(zmq::Error::EAGAIN) => break,
                Err(e) => return Err(e.into()),
            };
            let Some(id) = frames.get(1).and_then(|id| std::str::from_utf8(id).ok()) else {
                continue;
            };
            let Some(request) = self.pending.remove(id) else {
                continue;
            };
            if request.deadline.is_some_and(|d| Instant::now() >= d) {
                request.timeout();
            } else if frames.len() != 3 {
                request.finish(Err(BusError::Protocol(format!(
                    "expected 3 reply frames, got {}",
                    frames.len()
                ))));
            } else if frames[0] != request.service.as_bytes() {
                request.finish(Err(BusError::Protocol("service name mismatch".into())));
            } else if let Some(err) = parse_error_body(&frames[2]) {
                request.finish(Err(err));
            } else {
                request.finish(Ok(frames.pop().unwrap()));
            }
        }
        Ok(())
    }

    fn progress(&mut self, next: &mut Instant) -> Result<()> {
        self.receive()?;
        let now = Instant::now();
        let mut expired = |r: &Request| {
            if r.abandoned() {
                return true;
            }
            if let Some(end) = r.deadline {
                if end <= now {
                    return true;
                }
                *next = (*next).min(end);
            }
            false
        };
        for (_, r) in self.pending.extract_if(|_, r| expired(r)) {
            r.timeout();
        }
        // Check all queued deadlines even when the head is blocked.
        let mut blocked = false;
        for _ in 0..self.queue.len() {
            if self.slots.is_closed() {
                break;
            }
            let (id, body, request) = self.queue.pop_front().unwrap();
            if expired(&request) || request.deadline.is_some_and(|d| Instant::now() >= d) {
                request.timeout();
                continue;
            }
            if !blocked {
                let frames = [request.service.as_bytes(), id.as_bytes(), body.as_slice()];
                match self.socket.send_multipart(frames, zmq::DONTWAIT) {
                    Ok(()) => {
                        self.pending.insert(id, request);
                        continue;
                    }
                    Err(zmq::Error::EAGAIN) => blocked = true,
                    Err(e) => return Err(e.into()),
                }
            }
            self.queue.push_back((id, body, request));
        }
        Ok(())
    }
}

fn run(rx: mpsc::Receiver<Command>, wake: Option<WakeReceiver>, stop: Arc<AtomicBool>) {
    let mut links = HashMap::<Uuid, Link>::new();
    while !stop.load(Ordering::Acquire) {
        if let Some(wake) = &wake {
            wake.clear();
        }
        let mut next = Instant::now() + Duration::from_millis(if wake.is_some() { 50 } else { 2 });
        // Bound processing per turn so busy senders cannot starve replies or shutdown.
        const COMMAND_BATCH: usize = 256;
        for (index, cmd) in rx.try_iter().take(COMMAND_BATCH).enumerate() {
            if index + 1 == COMMAND_BATCH {
                next = Instant::now();
            }
            match cmd {
                Command::Open(id, link) => {
                    links.insert(id, link);
                }
                Command::Call(id, wire, body, request) => {
                    if let Some(link) = links.get_mut(&id) {
                        link.queue.push_back((wire, body, request));
                    }
                }
                Command::Hwm(id, hwm, reply) => {
                    let result = links
                        .get(&id)
                        .ok_or(BusError::Closed)
                        .and_then(|l| l.hwm(hwm));
                    let _ = reply.send(result);
                }
                Command::Close(id) => {
                    links.remove(&id);
                }
            }
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        links.retain(|_, link| {
            if link.slots.is_closed() {
                return false;
            }
            if let Err(e) = link.progress(&mut next) {
                log::warn!("service connection failed: {e}");
                return false;
            }
            true
        });
        let mut items: Vec<_> = links
            .values()
            .map(|link| {
                let events = if link.queue.is_empty() {
                    zmq::POLLIN
                } else {
                    zmq::POLLIN | zmq::POLLOUT
                };
                link.socket.as_poll_item(events)
            })
            .collect();
        if let Some(wake) = &wake {
            items.push(wake.poll_item());
        }
        let wait = next
            .saturating_duration_since(Instant::now())
            .as_micros()
            .div_ceil(1000);
        match zmq::poll(&mut items, wait as i64) {
            Ok(_) | Err(zmq::Error::EINTR) => {}
            Err(e) => {
                log::error!("service I/O poll failed: {e}");
                break;
            }
        }
    }
}
