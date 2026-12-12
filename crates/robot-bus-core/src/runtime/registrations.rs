//! Registration types for sockets managed by [`super::Executor`].

use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::typed::{Action, WireMessage};

use crate::zmq::{Context, DONTWAIT, Socket, SocketType};
use uuid::Uuid;

use crate::runtime::callback_group::CallbackGroup;
use crate::runtime::queues::ActionMessageCallback;
use crate::zmq_helpers::{HighWaterMark, apply_action_options_with, apply_rpc_options_with};

pub type MessageCallback = Arc<dyn Fn(&[u8]) + Send + Sync>;
pub type ServiceHandler = Arc<dyn Fn(&[u8]) -> Vec<u8> + Send + Sync>;
/// Live action handler: may call [`ActionGoalContext::publish_feedback`] before returning
/// the RESULT body. Poll [`ActionGoalContext::cancel_requested`] to honor CANCEL.
pub type ActionGoalHandler = Arc<dyn Fn(&[u8], &ActionGoalContext) -> Vec<u8> + Send + Sync>;

/// Per-goal context for a live action server handler.
#[derive(Clone)]
pub struct ActionGoalContext {
    goal_id: String,
    cancel: Arc<AtomicBool>,
    on_feedback: Arc<dyn Fn(&[u8]) + Send + Sync>,
}

impl ActionGoalContext {
    pub fn new(
        goal_id: impl Into<String>,
        cancel: Arc<AtomicBool>,
        on_feedback: Arc<dyn Fn(&[u8]) + Send + Sync>,
    ) -> Self {
        Self {
            goal_id: goal_id.into(),
            cancel,
            on_feedback,
        }
    }

    pub fn goal_id(&self) -> &str {
        &self.goal_id
    }

    pub fn cancel_requested(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    pub fn publish_feedback(&self, body: &[u8]) {
        (self.on_feedback)(body);
    }
}

/// Typed view of [`ActionGoalContext`] for one action's feedback message.
pub struct TypedActionGoalContext<'a, A: Action> {
    inner: &'a ActionGoalContext,
    _marker: PhantomData<A>,
}

impl<'a, A: Action> TypedActionGoalContext<'a, A> {
    pub fn new(inner: &'a ActionGoalContext) -> Self {
        Self {
            inner,
            _marker: PhantomData,
        }
    }

    pub fn goal_id(&self) -> &str {
        self.inner.goal_id()
    }

    pub fn cancel_requested(&self) -> bool {
        self.inner.cancel_requested()
    }

    /// Publish one feedback message immediately, before the handler returns.
    pub fn publish_feedback(&self, feedback: &A::Feedback) {
        self.inner.publish_feedback(&feedback.to_wire());
    }
}

pub enum RegistrationKind {
    Service,
    Action,
    ActionClient,
}

pub struct ServiceRegistration {
    pub id: u64,
    pub socket: Socket,
    pub service_name: String,
    pub handler: ServiceHandler,
    pub callback_group: CallbackGroup,
    pub identity: Vec<u8>,
    pub heartbeat_interval: Duration,
    pub last_heartbeat: Instant,
}

impl ServiceRegistration {
    pub fn create(
        id: u64,
        context: &Context,
        service_name: &str,
        handler: ServiceHandler,
        callback_group: CallbackGroup,
        endpoint: &str,
        identity: Option<&str>,
        heartbeat_interval_ms: u64,
        hwm: HighWaterMark,
    ) -> crate::errors::Result<Self> {
        let socket = context.socket(SocketType::DEALER)?;
        apply_rpc_options_with(&socket, hwm)?;
        let worker_id = identity
            .map(str::to_string)
            .unwrap_or_else(|| format!("worker-{}", &Uuid::new_v4().simple().to_string()[..8]));
        let identity = worker_id.into_bytes();
        socket.set_identity(&identity)?;
        socket.connect(endpoint)?;
        let mut reg = Self {
            id,
            socket,
            service_name: service_name.to_string(),
            handler,
            callback_group,
            identity,
            heartbeat_interval: Duration::from_millis(heartbeat_interval_ms),
            last_heartbeat: Instant::now(),
        };
        reg.send_control(b"READY", 0)?;
        reg.last_heartbeat = Instant::now();
        Ok(reg)
    }

    pub fn kind(&self) -> RegistrationKind {
        RegistrationKind::Service
    }

    pub fn send_control(&self, command: &[u8], flags: i32) -> crate::errors::Result<()> {
        self.socket
            .send_multipart([command, self.service_name.as_bytes()], flags)?;
        Ok(())
    }

    pub fn send_heartbeat(&self) -> crate::errors::Result<()> {
        self.send_control(b"HEARTBEAT", DONTWAIT)
    }

    pub fn disconnect(&self) {
        let _ = self.send_control(b"DISCONNECT", DONTWAIT);
    }
}

pub struct ActionRegistration {
    pub id: u64,
    pub socket: Socket,
    pub action_name: String,
    pub handler: ActionGoalHandler,
    pub inflight: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    pub callback_group: CallbackGroup,
    pub identity: Vec<u8>,
    pub heartbeat_interval: Duration,
    pub last_heartbeat: Instant,
}

impl ActionRegistration {
    pub fn create(
        id: u64,
        context: &Context,
        action_name: &str,
        handler: ActionGoalHandler,
        callback_group: CallbackGroup,
        endpoint: &str,
        identity: Option<&str>,
        heartbeat_interval_ms: u64,
        hwm: HighWaterMark,
    ) -> crate::errors::Result<Self> {
        let socket = context.socket(SocketType::DEALER)?;
        apply_action_options_with(&socket, hwm)?;
        let worker_id = identity
            .map(str::to_string)
            .unwrap_or_else(|| format!("worker-{}", &Uuid::new_v4().simple().to_string()[..8]));
        let identity = worker_id.into_bytes();
        socket.set_identity(&identity)?;
        socket.connect(endpoint)?;
        let mut reg = Self {
            id,
            socket,
            action_name: action_name.to_string(),
            handler,
            inflight: Arc::new(Mutex::new(HashMap::new())),
            callback_group,
            identity,
            heartbeat_interval: Duration::from_millis(heartbeat_interval_ms),
            last_heartbeat: Instant::now(),
        };
        reg.send_control(b"READY", 0)?;
        reg.last_heartbeat = Instant::now();
        Ok(reg)
    }

    pub fn kind(&self) -> RegistrationKind {
        RegistrationKind::Action
    }

    pub fn send_control(&self, command: &[u8], flags: i32) -> crate::errors::Result<()> {
        self.socket
            .send_multipart([command, self.action_name.as_bytes()], flags)?;
        Ok(())
    }

    pub fn send_heartbeat(&self) -> crate::errors::Result<()> {
        self.send_control(b"HEARTBEAT", DONTWAIT)
    }

    pub fn disconnect(&self) {
        let _ = self.send_control(b"DISCONNECT", DONTWAIT);
    }
}

pub struct ActionClientRegistration {
    pub socket: Socket,
    pub endpoint: String,
    pub goal_callbacks: std::collections::HashMap<String, ActionMessageCallback>,
}

impl ActionClientRegistration {
    pub fn create(
        context: &Context,
        endpoint: &str,
        hwm: HighWaterMark,
    ) -> crate::errors::Result<Self> {
        let socket = context.socket(SocketType::DEALER)?;
        apply_action_options_with(&socket, hwm)?;
        socket.connect(endpoint)?;
        Ok(Self {
            socket,
            endpoint: endpoint.to_string(),
            goal_callbacks: std::collections::HashMap::new(),
        })
    }

    pub fn kind(&self) -> RegistrationKind {
        RegistrationKind::ActionClient
    }
}

pub enum Registration {
    Service(ServiceRegistration),
    Action(ActionRegistration),
    ActionClient(ActionClientRegistration),
}

impl Registration {
    pub fn socket(&self) -> &Socket {
        match self {
            Self::Service(reg) => &reg.socket,
            Self::Action(reg) => &reg.socket,
            Self::ActionClient(reg) => &reg.socket,
        }
    }

    pub fn kind(&self) -> RegistrationKind {
        match self {
            Self::Service(reg) => reg.kind(),
            Self::Action(reg) => reg.kind(),
            Self::ActionClient(reg) => reg.kind(),
        }
    }
}
