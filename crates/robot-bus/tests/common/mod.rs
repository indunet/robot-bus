//! Test helpers: inline message proxy and in-process robot bus broker.

#![allow(dead_code)] // shared across integration tests; not every helper is used in every crate

use std::fs::OpenOptions;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[cfg(feature = "console-api")]
use robot_bus::ConsoleBrokerConfig;
#[cfg(feature = "ws")]
use robot_bus::WsConfig;
use robot_bus::broker::action_bus::ActionBusConfig;
use robot_bus::broker::message_bus::BusConfig;
use robot_bus::broker::service_bus::ServiceBusConfig;
use robot_bus::zmq_helpers::{self as zmq, Context, Socket, SocketType};
use robot_bus::{DiscoveryConfig, RobotBusBroker, RobotBusConfig};

static PROXY_ID: AtomicU64 = AtomicU64::new(0);

/// Cross-process lock so parallel `cargo test` binaries cannot race on
/// `free_ports` → bind TOCTOU (in-process `Mutex` is per test binary only).
pub struct BrokerLockGuard {
    _file: std::fs::File,
}

/// Serialize broker integration tests across threads **and** test binaries.
///
/// `cargo test` runs the domain binaries under `tests/` in parallel; each gets its own
/// copy of this module, so a process-local `Mutex` does not help. We `flock`
/// a temp file instead (released when the process exits, even on panic).
pub fn lock_brokers() -> BrokerLockGuard {
    let path = broker_lock_path();
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap_or_else(|e| panic!("open broker lock {}: {e}", path.display()));
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let fd = file.as_raw_fd();
        let rc = unsafe { libc::flock(fd, libc::LOCK_EX) };
        if rc != 0 {
            panic!(
                "flock {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            );
        }
    }
    BrokerLockGuard { _file: file }
}

fn broker_lock_path() -> PathBuf {
    std::env::temp_dir().join("robot-bus-integration-broker.lock")
}

/// Probe an unused TCP port. **TOCTOU**: the port is released when this returns,
/// so a later bind can still fail under contention. Prefer binding `…:0` and
/// reading [`zmq::Socket::get_last_endpoint`] when the bind is under our control.
pub fn free_port() -> u16 {
    free_ports(1)[0]
}

fn last_endpoint(sock: &Socket) -> String {
    match sock.get_last_endpoint().expect("last_endpoint") {
        Ok(s) => s,
        Err(_) => panic!("endpoint not utf8"),
    }
}

/// Distinct ephemeral TCP ports for one config snapshot.
///
/// Hold all listeners together so this batch never picks the same port twice
/// (sequential [`free_port`] can return duplicates and flake on the second bind).
/// Still subject to TOCTOU vs other processes after the listeners are dropped;
/// broker tests serialize with [`lock_brokers`]. Prefer ZMQ `…:0` bind when possible.
///
/// Ports are taken from **below the OS ephemeral range** (see [`ephemeral_low`]).
/// Probing `:0` hands out ports from the same pool the kernel uses for the source
/// port of every outbound `connect()` — the broker's own internal/federation
/// connections, the CI runner's agents, etc. — so between "probe released" and
/// "broker binds" something else could grab the port (`Address already in use`,
/// only reproducible on busy CI). Ports outside that pool are never auto-assigned
/// to outbound sockets.
pub fn free_ports(n: usize) -> Vec<u16> {
    const POOL_START: u16 = 20_000;
    // Monotonic cursor: never hand the same port to consecutive tests, so sockets
    // still closing from a previous test cannot collide with the next batch.
    static CURSOR: AtomicU64 = AtomicU64::new(0);

    let pool_end = ephemeral_low().saturating_sub(1); // inclusive
    if pool_end <= POOL_START + 1_000 {
        return free_ports_ephemeral(n); // unusual OS config: fall back
    }
    let span = u64::from(pool_end - POOL_START) + 1;
    // Per-process offset so concurrently running test binaries start apart.
    let base = u64::from(std::process::id()) * 97;

    let mut listeners: Vec<TcpListener> = Vec::with_capacity(n);
    let mut ports: Vec<u16> = Vec::with_capacity(n);
    let mut attempts = 0u64;
    while ports.len() < n {
        attempts += 1;
        assert!(attempts <= span * 2, "no free port in {POOL_START}..={pool_end}");
        let step = CURSOR.fetch_add(1, Ordering::Relaxed);
        let port = POOL_START + ((base + step) % span) as u16;
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)) {
            ports.push(port);
            listeners.push(l); // hold until the whole batch is chosen
        }
    }
    ports
    // listeners dropped here — ports free for the subsequent ZMQ/TCP binds
}

fn free_ports_ephemeral(n: usize) -> Vec<u16> {
    let listeners: Vec<TcpListener> = (0..n)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port"))
        .collect();
    listeners
        .iter()
        .map(|l| l.local_addr().expect("local addr").port())
        .collect()
}

/// Lowest port of the OS ephemeral (outbound source port) range.
fn ephemeral_low() -> u16 {
    #[cfg(target_os = "linux")]
    if let Some(low) = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse().ok()))
    {
        return low;
    }
    // IANA range used by macOS/BSD/Windows.
    49_152
}

pub fn ephemeral_robot_bus_config() -> RobotBusConfig {
    // Bind `:0` and read the real endpoints from `RobotBusBroker` after start.
    // `free_ports()` is TOCTOU: parallel tests (MessageProxy, other cargo-test
    // binaries) can steal the probed port between drop and ZMQ/HTTP bind, which
    // surfaces as "message bus failed to report bound endpoints".
    RobotBusConfig {
        message: BusConfig {
            xsub_bind: "tcp://127.0.0.1:0".into(),
            xpub_bind: "tcp://127.0.0.1:0".into(),
            bind_all_transports: false,
            ..BusConfig::default()
        },
        service: ServiceBusConfig {
            frontend_bind: "tcp://127.0.0.1:0".into(),
            backend_bind: "tcp://127.0.0.1:0".into(),
            bind_all_transports: false,
            ..ServiceBusConfig::default()
        },
        action: ActionBusConfig {
            frontend_bind: "tcp://127.0.0.1:0".into(),
            backend_bind: "tcp://127.0.0.1:0".into(),
            bind_all_transports: false,
            ..ActionBusConfig::default()
        },
        #[cfg(feature = "ws")]
        ws: WsConfig {
            listen: "127.0.0.1:0".parse().expect("grpc listen"),
            cors_origins: Vec::new(),
        },
        auto_peers: Vec::new(),
        discovery: DiscoveryConfig {
            enabled: false,
            ..DiscoveryConfig::default()
        },
        #[cfg(feature = "console-api")]
        console: ConsoleBrokerConfig {
            enabled: false,
            tank_enabled: false,
            docs_enabled: true,
            listen: "127.0.0.1:0".parse().expect("console listen"),
            cors_origins: vec![],
        },
    }
}

pub struct MessageProxy {
    pub xsub_endpoint: String,
    pub xpub_endpoint: String,
    handle: Option<JoinHandle<()>>,
    control_client: Socket,
    #[allow(dead_code)]
    context: Context,
}

impl MessageProxy {
    pub fn spawn() -> Self {
        let context = Context::new();
        let mut xsub = context.socket(SocketType::XSUB).expect("xsub");
        let mut xpub = context.socket(SocketType::XPUB).expect("xpub");
        let mut control = context.socket(SocketType::PAIR).expect("control");
        let control_client = context.socket(SocketType::PAIR).expect("control client");
        // Bind `:0` then read the real endpoint — avoids free_port() TOCTOU where
        // another test (or the sibling xpub bind) can steal the probed port.
        xsub.bind("tcp://127.0.0.1:0").expect("bind xsub");
        xpub.bind("tcp://127.0.0.1:0").expect("bind xpub");
        let xsub_endpoint = last_endpoint(&xsub);
        let xpub_endpoint = last_endpoint(&xpub);
        xsub.set_linger(0).expect("linger");
        xpub.set_linger(0).expect("linger");

        let id = PROXY_ID.fetch_add(1, Ordering::Relaxed);
        let control_name = format!("inproc://message-proxy-ctl-{id}");
        control.bind(&control_name).expect("bind control");
        control_client
            .connect(&control_name)
            .expect("connect control");

        let handle = thread::spawn(move || {
            let _ = zmq::proxy_steerable(&mut xsub, &mut xpub, &mut control);
        });
        thread::sleep(Duration::from_millis(50));
        Self {
            xsub_endpoint,
            xpub_endpoint,
            handle: Some(handle),
            control_client,
            context,
        }
    }
}

impl Drop for MessageProxy {
    fn drop(&mut self) {
        let _ = self.control_client.send(b"TERMINATE" as &[u8], 0);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// In-process robot bus (all buses, and gRPC when the `grpc` feature is on)
/// with ephemeral TCP ports.
///
/// `frontend_endpoint` / `backend_endpoint` are the service or action pair
/// selected by [`Self::spawn_service`] / [`Self::spawn_action`].
pub struct BrokerProcess {
    pub frontend_endpoint: String,
    pub backend_endpoint: String,
    _guard: BrokerLockGuard,
    _broker: RobotBusBroker,
}

impl BrokerProcess {
    fn spawn_with(config: RobotBusConfig, service_endpoints: bool) -> Self {
        let guard = lock_brokers();
        let broker = RobotBusBroker::start(config).expect("start RobotBusBroker");
        let (frontend_endpoint, backend_endpoint) = if service_endpoints {
            (
                broker.service.frontend_bind.clone(),
                broker.service.backend_bind.clone(),
            )
        } else {
            (
                broker.action.frontend_bind.clone(),
                broker.action.backend_bind.clone(),
            )
        };
        Self {
            frontend_endpoint,
            backend_endpoint,
            _guard: guard,
            _broker: broker,
        }
    }

    pub fn spawn_service() -> Self {
        let mut config = ephemeral_robot_bus_config();
        config.service.heartbeat_interval_ms = 200;
        config.service.heartbeat_timeout_ms = 600;
        Self::spawn_with(config, true)
    }

    pub fn spawn_action() -> Self {
        let mut config = ephemeral_robot_bus_config();
        config.action.heartbeat_interval_ms = 100;
        config.action.heartbeat_timeout_ms = 600;
        config.action.pending_timeout_ms = 200;
        Self::spawn_with(config, false)
    }
}
