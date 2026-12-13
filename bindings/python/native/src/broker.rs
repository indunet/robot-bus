//! In-process broker and CLI entrypoint.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;

use robot_bus::broker::{
    RobotBusBroker as RustRobotBusBroker, parse_config::BrokerOptions, parse_robot_bus_config,
    robot_bus_broker_help, strip_runtime_argv,
};
use robot_bus::shutdown;

use super::runtime::PyContext;
use super::util::anyhow_err;

/// In-process broker: message + service + action buses + WebSocket RPC API on background threads.
#[pyclass(name = "RobotBusBroker", unsendable)]
pub(crate) struct PyRobotBusBroker {
    pub(crate) inner: Option<RustRobotBusBroker>,
}

#[pymethods]
impl PyRobotBusBroker {
    /// Start all buses (and the WebSocket RPC API). Keyword args override [`robot_bus::RobotBusConfig`] defaults.
    #[staticmethod]
    #[pyo3(signature = (
        *,
        context = None,
        message_xsub_bind = None,
        message_xpub_bind = None,
        message_snd_hwm = None,
        message_rcv_hwm = None,
        service_frontend_bind = None,
        service_backend_bind = None,
        service_snd_hwm = None,
        service_rcv_hwm = None,
        service_heartbeat_interval_ms = None,
        service_heartbeat_timeout_ms = None,
        service_pending_timeout_ms = None,
        service_max_pending = None,
        action_frontend_bind = None,
        action_backend_bind = None,
        action_snd_hwm = None,
        action_rcv_hwm = None,
        action_heartbeat_interval_ms = None,
        action_heartbeat_timeout_ms = None,
        action_pending_timeout_ms = None,
        snd_hwm = None,
        rcv_hwm = None,
        heartbeat_interval_ms = None,
        heartbeat_timeout_ms = None,
        tcp_only = false,
        api_listen = None,
        cors_origins = None,
        console_listen = None,
        no_console = false,
        no_docs = false,
        broker_id = None,
        domain_id = 0,
        advertise_host = None,
        peers = None,
    ))]
    fn start(
        context: Option<&PyContext>,
        message_xsub_bind: Option<String>,
        message_xpub_bind: Option<String>,
        message_snd_hwm: Option<i32>,
        message_rcv_hwm: Option<i32>,
        service_frontend_bind: Option<String>,
        service_backend_bind: Option<String>,
        service_snd_hwm: Option<i32>,
        service_rcv_hwm: Option<i32>,
        service_heartbeat_interval_ms: Option<u64>,
        service_heartbeat_timeout_ms: Option<u64>,
        service_pending_timeout_ms: Option<u64>,
        service_max_pending: Option<u64>,
        action_frontend_bind: Option<String>,
        action_backend_bind: Option<String>,
        action_snd_hwm: Option<i32>,
        action_rcv_hwm: Option<i32>,
        action_heartbeat_interval_ms: Option<u64>,
        action_heartbeat_timeout_ms: Option<u64>,
        action_pending_timeout_ms: Option<u64>,
        snd_hwm: Option<i32>,
        rcv_hwm: Option<i32>,
        heartbeat_interval_ms: Option<u64>,
        heartbeat_timeout_ms: Option<u64>,
        tcp_only: bool,
        api_listen: Option<String>,
        cors_origins: Option<Vec<String>>,
        console_listen: Option<String>,
        no_console: bool,
        no_docs: bool,
        broker_id: Option<String>,
        domain_id: u32,
        advertise_host: Option<String>,
        peers: Option<Vec<String>>,
    ) -> PyResult<Self> {
        let config = BrokerOptions {
            message_xsub_bind,
            message_xpub_bind,
            message_snd_hwm,
            message_rcv_hwm,
            service_frontend_bind,
            service_backend_bind,
            service_snd_hwm,
            service_rcv_hwm,
            service_heartbeat_interval_ms,
            service_heartbeat_timeout_ms,
            service_pending_timeout_ms,
            service_max_pending,
            action_frontend_bind,
            action_backend_bind,
            action_snd_hwm,
            action_rcv_hwm,
            action_heartbeat_interval_ms,
            action_heartbeat_timeout_ms,
            action_pending_timeout_ms,
            snd_hwm,
            rcv_hwm,
            heartbeat_interval_ms,
            heartbeat_timeout_ms,
            tcp_only,
            api_listen,
            cors_origins: cors_origins.unwrap_or_default(),
            console_listen,
            no_console,
            no_docs,
            broker_id,
            domain_id,
            advertise_host,
            peers: peers.unwrap_or_default(),
            ..Default::default()
        }
        .into_config()
        .map_err(anyhow_err)?;

        let broker = match context {
            Some(c) => RustRobotBusBroker::start_with_context(&c.inner, config),
            None => RustRobotBusBroker::start(config),
        }
        .map_err(anyhow_err)?;
        Ok(Self {
            inner: Some(broker),
        })
    }

    /// Stop all buses (and gRPC) and join their threads. Safe to call more than once.
    fn stop(&mut self) -> PyResult<()> {
        if let Some(broker) = self.inner.take() {
            broker.stop().map_err(anyhow_err)?;
        }
        Ok(())
    }

    fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __exit__(
        &mut self,
        _exc_type: Option<&Bound<'_, PyAny>>,
        _exc_value: Option<&Bound<'_, PyAny>>,
        _traceback: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<bool> {
        self.stop()?;
        Ok(false)
    }

    #[getter]
    fn message_xsub_bind(&self) -> PyResult<String> {
        self.with_broker(|b| b.message.xsub_bind.clone())
    }

    #[getter]
    fn message_xpub_bind(&self) -> PyResult<String> {
        self.with_broker(|b| b.message.xpub_bind.clone())
    }

    #[getter]
    fn service_frontend_bind(&self) -> PyResult<String> {
        self.with_broker(|b| b.service.frontend_bind.clone())
    }

    #[getter]
    fn service_backend_bind(&self) -> PyResult<String> {
        self.with_broker(|b| b.service.backend_bind.clone())
    }

    #[getter]
    fn action_frontend_bind(&self) -> PyResult<String> {
        self.with_broker(|b| b.action.frontend_bind.clone())
    }

    #[getter]
    fn action_backend_bind(&self) -> PyResult<String> {
        self.with_broker(|b| b.action.backend_bind.clone())
    }

    #[getter]
    fn api_listen(&self) -> PyResult<String> {
        self.with_broker(|b| b.api_listen().to_string())
    }

    #[getter]
    fn console_listen(&self) -> PyResult<Option<String>> {
        self.with_broker(|b| b.console_listen().map(|a| a.to_string()))
    }
}

impl PyRobotBusBroker {
    fn with_broker<T>(&self, f: impl FnOnce(&RustRobotBusBroker) -> T) -> PyResult<T> {
        self.inner
            .as_ref()
            .map(f)
            .ok_or_else(|| PyRuntimeError::new_err("broker already stopped"))
    }
}

pub(crate) fn print_broker_help() {
    print!("{}", robot_bus_broker_help());
}

/// Blocking CLI entry: start broker and wait for Ctrl+C (or Unix SIGTERM).
///
/// Used by `python -m robot_bus.broker` after `pip install robot-bus`. Reads Python
/// `sys.argv` (not process argv) so `-m robot_bus.broker` flags parse correctly.
#[pyfunction]
pub(crate) fn run_broker(py: Python<'_>) -> PyResult<()> {
    let argv: Vec<String> = py.import("sys")?.getattr("argv")?.extract()?;
    let args = strip_runtime_argv(argv.into_iter().skip(1).collect());
    let config = match parse_robot_bus_config(&args).map_err(anyhow_err)? {
        None => {
            print_broker_help();
            return Ok(());
        }
        Some(config) => config,
    };

    let flag = Arc::new(AtomicBool::new(false));
    shutdown::install(flag.clone());

    println!(
        "python -m robot_bus.broker starting message + service + action buses + WebSocket + console…"
    );
    let broker = RustRobotBusBroker::start(config).map_err(anyhow_err)?;
    let mut broker = PyRobotBusBroker {
        inner: Some(broker),
    };

    loop {
        if flag.load(Ordering::Acquire) {
            break;
        }
        // Raises KeyboardInterrupt on Ctrl+C (works on Windows too).
        if let Err(err) = py.check_signals() {
            if err.is_instance_of::<pyo3::exceptions::PyKeyboardInterrupt>(py) {
                break;
            }
            broker.stop()?;
            return Err(err);
        }
        py.allow_threads(|| thread::sleep(Duration::from_millis(50)));
    }

    broker.stop()?;
    println!("python -m robot_bus.broker stopped");
    Ok(())
}
