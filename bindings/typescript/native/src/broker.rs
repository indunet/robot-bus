//! Broker lifecycle, discovery CLI entrypoints, and version.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use robot_bus::broker::{
    RobotBusBroker as RustRobotBusBroker, binding_broker_cli_args, parse_config::BrokerOptions,
    parse_robot_bus_config, robot_bus_broker_help,
};
use robot_bus::{shutdown, transports};

use crate::node::Context;
use crate::util::{anyhow_err, map_endpoint_err};

#[napi]
pub fn message_xsub_endpoint(host: Option<String>, transport: Option<String>) -> Result<String> {
    let host = host.unwrap_or_else(|| "localhost".into());
    let transport = transport.unwrap_or_else(|| "tcp".into());
    transports::message_xsub_endpoint(&host, &transport).map_err(map_endpoint_err)
}

#[napi]
pub fn message_xpub_endpoint(host: Option<String>, transport: Option<String>) -> Result<String> {
    let host = host.unwrap_or_else(|| "localhost".into());
    let transport = transport.unwrap_or_else(|| "tcp".into());
    transports::message_xpub_endpoint(&host, &transport).map_err(map_endpoint_err)
}

#[napi(object)]
#[derive(Default)]
pub struct BrokerStartOptions {
    pub message_xsub_bind: Option<String>,
    pub message_xpub_bind: Option<String>,
    pub message_snd_hwm: Option<i32>,
    pub message_rcv_hwm: Option<i32>,
    pub service_frontend_bind: Option<String>,
    pub service_backend_bind: Option<String>,
    pub service_snd_hwm: Option<i32>,
    pub service_rcv_hwm: Option<i32>,
    pub service_heartbeat_interval_ms: Option<u32>,
    pub service_heartbeat_timeout_ms: Option<u32>,
    pub action_frontend_bind: Option<String>,
    pub action_backend_bind: Option<String>,
    pub action_snd_hwm: Option<i32>,
    pub action_rcv_hwm: Option<i32>,
    pub action_heartbeat_interval_ms: Option<u32>,
    pub action_heartbeat_timeout_ms: Option<u32>,
    pub action_pending_timeout_ms: Option<u32>,
    pub snd_hwm: Option<i32>,
    pub rcv_hwm: Option<i32>,
    pub heartbeat_interval_ms: Option<u32>,
    pub heartbeat_timeout_ms: Option<u32>,
    pub tcp_only: Option<bool>,
    pub api_listen: Option<String>,
    pub cors_origins: Option<Vec<String>>,
    pub console_listen: Option<String>,
    pub no_console: Option<bool>,
    // Reject retired JS options at runtime instead of silently starting an isolated broker.
    pub no_tank: Option<bool>,
    pub no_docs: Option<bool>,
    pub broker_id: Option<String>,
    pub message_peers: Option<Vec<String>>,
    pub service_peers: Option<Vec<String>>,
    pub action_peers: Option<Vec<String>>,
    pub peers: Option<Vec<String>>,
    pub domain_id: Option<u32>,
    pub advertise_host: Option<String>,
}

#[napi]
pub struct RobotBusBroker {
    pub(crate) inner: Option<RustRobotBusBroker>,
}

#[napi]
impl RobotBusBroker {
    #[napi(factory)]
    pub fn start(options: Option<BrokerStartOptions>, context: Option<&Context>) -> Result<Self> {
        let o = options.unwrap_or_default();
        if o.message_peers.is_some() || o.service_peers.is_some() || o.action_peers.is_some() {
            return Err(Error::from_reason(
                "Per-bus peers were removed. Use peers with broker API addresses (HOST:API_PORT)",
            ));
        }
        if o.no_tank.is_some() {
            return Err(Error::from_reason(
                "noTank was removed. The simulator is a standalone example",
            ));
        }
        let config = BrokerOptions {
            message_xsub_bind: o.message_xsub_bind,
            message_xpub_bind: o.message_xpub_bind,
            message_snd_hwm: o.message_snd_hwm,
            message_rcv_hwm: o.message_rcv_hwm,
            service_frontend_bind: o.service_frontend_bind,
            service_backend_bind: o.service_backend_bind,
            service_snd_hwm: o.service_snd_hwm,
            service_rcv_hwm: o.service_rcv_hwm,
            service_heartbeat_interval_ms: o.service_heartbeat_interval_ms.map(u64::from),
            service_heartbeat_timeout_ms: o.service_heartbeat_timeout_ms.map(u64::from),
            action_frontend_bind: o.action_frontend_bind,
            action_backend_bind: o.action_backend_bind,
            action_snd_hwm: o.action_snd_hwm,
            action_rcv_hwm: o.action_rcv_hwm,
            action_heartbeat_interval_ms: o.action_heartbeat_interval_ms.map(u64::from),
            action_heartbeat_timeout_ms: o.action_heartbeat_timeout_ms.map(u64::from),
            action_pending_timeout_ms: o.action_pending_timeout_ms.map(u64::from),
            snd_hwm: o.snd_hwm,
            rcv_hwm: o.rcv_hwm,
            heartbeat_interval_ms: o.heartbeat_interval_ms.map(u64::from),
            heartbeat_timeout_ms: o.heartbeat_timeout_ms.map(u64::from),
            tcp_only: o.tcp_only.unwrap_or_default(),
            api_listen: o.api_listen,
            cors_origins: o.cors_origins.unwrap_or_default(),
            console_listen: o.console_listen,
            no_console: o.no_console.unwrap_or_default(),
            no_docs: o.no_docs.unwrap_or_default(),
            broker_id: o.broker_id,
            peers: o.peers.unwrap_or_default(),
            domain_id: o.domain_id.unwrap_or_default(),
            advertise_host: o.advertise_host,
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

    #[napi]
    pub fn stop(&mut self) -> Result<()> {
        if let Some(broker) = self.inner.take() {
            broker.stop().map_err(anyhow_err)?;
        }
        Ok(())
    }

    fn with_broker<T>(&self, f: impl FnOnce(&RustRobotBusBroker) -> T) -> Result<T> {
        self.inner
            .as_ref()
            .map(f)
            .ok_or_else(|| Error::from_reason("broker already stopped"))
    }

    #[napi(getter)]
    pub fn message_xsub_bind(&self) -> Result<String> {
        self.with_broker(|b| b.message.xsub_bind.clone())
    }

    #[napi(getter)]
    pub fn message_xpub_bind(&self) -> Result<String> {
        self.with_broker(|b| b.message.xpub_bind.clone())
    }

    #[napi(getter)]
    pub fn service_frontend_bind(&self) -> Result<String> {
        self.with_broker(|b| b.service.frontend_bind.clone())
    }

    #[napi(getter)]
    pub fn service_backend_bind(&self) -> Result<String> {
        self.with_broker(|b| b.service.backend_bind.clone())
    }

    #[napi(getter)]
    pub fn action_frontend_bind(&self) -> Result<String> {
        self.with_broker(|b| b.action.frontend_bind.clone())
    }

    #[napi(getter)]
    pub fn action_backend_bind(&self) -> Result<String> {
        self.with_broker(|b| b.action.backend_bind.clone())
    }

    #[napi(getter)]
    pub fn api_listen(&self) -> Result<String> {
        self.with_broker(|b| b.api_listen().to_string())
    }

    #[napi(getter)]
    pub fn console_listen(&self) -> Result<Option<String>> {
        self.with_broker(|b| b.console_listen().map(|a| a.to_string()))
    }
}

/// Blocking CLI entry: start broker and wait for Ctrl+C.
///
/// Used by `npx robot-bus` after `npm install robot-bus`.
#[napi]
pub fn run_broker() -> Result<()> {
    let args = binding_broker_cli_args();
    let config = match parse_robot_bus_config(&args).map_err(anyhow_err)? {
        None => {
            print!("{}", robot_bus_broker_help());
            return Ok(());
        }
        Some(config) => config,
    };

    let flag = Arc::new(AtomicBool::new(false));
    shutdown::install(flag.clone());

    println!("robot-bus broker starting message + service + action buses + WebSocket + console…");
    let broker = RustRobotBusBroker::start(config).map_err(anyhow_err)?;
    let mut broker = RobotBusBroker {
        inner: Some(broker),
    };

    while !flag.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(50));
    }

    broker.stop()?;
    println!("robot-bus broker stopped");
    Ok(())
}

#[napi]
pub fn get_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}
