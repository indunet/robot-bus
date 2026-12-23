//! Broker startup options shared by the CLI and native language bindings.

use anyhow::{Context, Result, bail};

use super::RobotBusConfig;
use std::net::SocketAddr;
use std::str::FromStr;

fn normalize_tcp_bind(addr: &str) -> String {
    if addr.contains("://") {
        addr.to_string()
    } else {
        format!("tcp://{addr}")
    }
}

/// Flat input shared by the language bindings. The runtime uses [`RobotBusConfig`].
#[doc(hidden)]
#[derive(Default)]
pub struct BrokerOptions {
    pub message_xsub_bind: Option<String>,
    pub message_xpub_bind: Option<String>,
    pub message_fed_bind: Option<String>,
    pub message_snd_hwm: Option<i32>,
    pub message_rcv_hwm: Option<i32>,
    pub service_frontend_bind: Option<String>,
    pub service_backend_bind: Option<String>,
    pub service_snd_hwm: Option<i32>,
    pub service_rcv_hwm: Option<i32>,
    pub service_heartbeat_interval_ms: Option<u64>,
    pub service_heartbeat_timeout_ms: Option<u64>,
    pub service_pending_timeout_ms: Option<u64>,
    pub service_call_timeout_ms: Option<u64>,
    pub service_max_pending: Option<u64>,
    pub action_frontend_bind: Option<String>,
    pub action_backend_bind: Option<String>,
    pub action_snd_hwm: Option<i32>,
    pub action_rcv_hwm: Option<i32>,
    pub action_heartbeat_interval_ms: Option<u64>,
    pub action_heartbeat_timeout_ms: Option<u64>,
    pub action_pending_timeout_ms: Option<u64>,
    pub action_goal_timeout_ms: Option<u64>,
    pub snd_hwm: Option<i32>,
    pub rcv_hwm: Option<i32>,
    pub heartbeat_interval_ms: Option<u64>,
    pub heartbeat_timeout_ms: Option<u64>,
    pub tcp_only: bool,
    pub api_listen: Option<String>,
    pub cors_origins: Vec<String>,
    pub console_cors_origins: Vec<String>,
    pub console_listen: Option<String>,
    pub no_console: bool,
    pub no_docs: bool,
    pub broker_id: Option<String>,
    pub domain_id: u32,
    pub advertise_host: Option<String>,
    pub ipc_dir: Option<String>,
    pub peers: Vec<String>,
}

impl BrokerOptions {
    /// Bindings supply unordered keyword options. Preserve their existing
    /// precedence by applying shared HWM and heartbeat values last.
    pub fn into_config(mut self) -> Result<RobotBusConfig> {
        let mut listen = None;
        if let Some(addr) = self.console_listen.as_deref() {
            listen = Some(parse_value("console_listen", addr)?);
            self.no_console = false;
        }
        if let Some(addr) = self.api_listen.as_deref().filter(|v| !v.is_empty()) {
            listen = Some(parse_value("api_listen", addr)?);
        }
        self.finish(listen)
    }

    fn finish(self, listen: Option<SocketAddr>) -> Result<RobotBusConfig> {
        let mut config = RobotBusConfig::default();
        if let Some(value) = self.message_xsub_bind {
            config.message.xsub_bind = normalize_tcp_bind(&value);
        }
        if let Some(value) = self.message_xpub_bind {
            config.message.xpub_bind = normalize_tcp_bind(&value);
        }
        if let Some(value) = self.snd_hwm.or(self.message_snd_hwm) {
            config.message.snd_hwm = value;
        }
        if let Some(value) = self.rcv_hwm.or(self.message_rcv_hwm) {
            config.message.rcv_hwm = value;
        }
        if let Some(value) = self.message_fed_bind {
            config.message.fed_bind = if value.is_empty() || value == "none" {
                String::new()
            } else {
                normalize_tcp_bind(&value)
            };
        }

        if let Some(value) = self.service_frontend_bind {
            config.service.frontend_bind = normalize_tcp_bind(&value);
        }
        if let Some(value) = self.service_backend_bind {
            config.service.backend_bind = normalize_tcp_bind(&value);
        }
        if let Some(value) = self.snd_hwm.or(self.service_snd_hwm) {
            config.service.snd_hwm = value;
        }
        if let Some(value) = self.rcv_hwm.or(self.service_rcv_hwm) {
            config.service.rcv_hwm = value;
        }
        if let Some(value) = self
            .heartbeat_interval_ms
            .or(self.service_heartbeat_interval_ms)
        {
            config.service.heartbeat_interval_ms = value;
        }
        if let Some(value) = self
            .heartbeat_timeout_ms
            .or(self.service_heartbeat_timeout_ms)
        {
            config.service.heartbeat_timeout_ms = value;
        }
        if let Some(value) = self.service_pending_timeout_ms {
            config.service.pending_timeout_ms = value;
        }
        if let Some(value) = self.service_max_pending {
            config.service.max_pending =
                usize::try_from(value).context("service_max_pending exceeds platform limit")?;
        }
        if let Some(value) = self.service_call_timeout_ms {
            config.service.call_timeout_ms = value;
        }

        if let Some(value) = self.action_frontend_bind {
            config.action.frontend_bind = normalize_tcp_bind(&value);
        }
        if let Some(value) = self.action_backend_bind {
            config.action.backend_bind = normalize_tcp_bind(&value);
        }
        if let Some(value) = self.snd_hwm.or(self.action_snd_hwm) {
            config.action.snd_hwm = value;
        }
        if let Some(value) = self.rcv_hwm.or(self.action_rcv_hwm) {
            config.action.rcv_hwm = value;
        }
        if let Some(value) = self
            .heartbeat_interval_ms
            .or(self.action_heartbeat_interval_ms)
        {
            config.action.heartbeat_interval_ms = value;
        }
        if let Some(value) = self
            .heartbeat_timeout_ms
            .or(self.action_heartbeat_timeout_ms)
        {
            config.action.heartbeat_timeout_ms = value;
        }
        if let Some(value) = self.action_pending_timeout_ms {
            config.action.pending_timeout_ms = value;
        }
        if let Some(value) = self.action_goal_timeout_ms {
            config.action.goal_timeout_ms = value;
        }

        if self.tcp_only {
            config.message.bind_all_transports = false;
            config.service.bind_all_transports = false;
            config.action.bind_all_transports = false;
        }
        config.discovery.domain_id = self.domain_id;
        config.discovery.advertise_host = self.advertise_host.filter(|v| !v.is_empty());
        config.discovery.ipc_dir = self.ipc_dir;

        #[cfg(feature = "console-api")]
        {
            config.console.enabled = !self.no_console;
            config.console.docs_enabled = !self.no_docs;
            config.console.cors_origins = self.console_cors_origins;
        }
        if let Some(addr) = listen {
            #[cfg(feature = "ws")]
            {
                config.ws.listen = addr;
            }
            #[cfg(feature = "console-api")]
            {
                config.console.listen = addr;
            }
            #[cfg(not(any(feature = "ws", feature = "console-api")))]
            bail!("API listen {addr} requires the `ws` or `console-api` feature");
        }
        #[cfg(feature = "ws")]
        {
            config.ws.cors_origins = self.cors_origins;
        }
        #[cfg(all(not(feature = "ws"), feature = "console-api"))]
        config.console.cors_origins.extend(self.cors_origins);

        if let Some(id) = self.broker_id.filter(|id| !id.is_empty()) {
            super::validate_broker_id(&id)?;
            config.message.broker_id = id.clone();
            config.service.broker_id = id.clone();
            config.action.broker_id = id;
        }
        super::federation::apply_api_peers(&mut config, &self.peers)?;
        Ok(config)
    }
}

fn parse_value<T: FromStr>(flag: &str, value: &str) -> Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    value
        .parse()
        .with_context(|| format!("invalid {flag}: {value}"))
}

/// Drop leading non-flag tokens (Node script path, `tsx`, etc.).
pub fn strip_runtime_argv(mut args: Vec<String>) -> Vec<String> {
    while args.first().is_some_and(|a| !a.starts_with('-')) {
        args.remove(0);
    }
    args
}

/// CLI args for language-binding `run_broker` entrypoints.
///
/// Drops argv0 and any leading non-flag tokens so [`parse_robot_bus_config`]
/// only sees `--flags`.
pub fn binding_broker_cli_args() -> Vec<String> {
    strip_runtime_argv(std::env::args().skip(1).collect())
}

/// Parse broker startup flags into a [`RobotBusConfig`].
///
/// Returns `Ok(None)` when `--help` / `-h` was requested (caller should print help and exit).
pub fn parse_robot_bus_config(args: &[String]) -> Result<Option<RobotBusConfig>> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(None);
    }

    let mut opts = BrokerOptions::default();
    #[cfg(any(feature = "ws", feature = "console-api"))]
    let mut listen = None;
    #[cfg(not(any(feature = "ws", feature = "console-api")))]
    let listen = None;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .with_context(|| format!("{arg} requires a value"))
        };
        match arg {
            "--message-xsub-bind" | "--xsub-bind" | "--pub-bind" => {
                opts.message_xsub_bind = Some(value()?.to_owned())
            }
            "--message-xpub-bind" | "--xpub-bind" | "--sub-bind" => {
                opts.message_xpub_bind = Some(value()?.to_owned())
            }
            "--message-snd-hwm" => opts.message_snd_hwm = Some(parse_value(arg, value()?)?),
            "--message-rcv-hwm" => opts.message_rcv_hwm = Some(parse_value(arg, value()?)?),
            "--service-frontend-bind" => opts.service_frontend_bind = Some(value()?.to_owned()),
            "--service-backend-bind" => opts.service_backend_bind = Some(value()?.to_owned()),
            "--service-snd-hwm" => opts.service_snd_hwm = Some(parse_value(arg, value()?)?),
            "--service-rcv-hwm" => opts.service_rcv_hwm = Some(parse_value(arg, value()?)?),
            "--service-heartbeat-interval-ms" => {
                opts.service_heartbeat_interval_ms = Some(parse_value(arg, value()?)?)
            }
            "--service-heartbeat-timeout-ms" => {
                opts.service_heartbeat_timeout_ms = Some(parse_value(arg, value()?)?)
            }
            "--service-pending-timeout-ms" => {
                opts.service_pending_timeout_ms = Some(parse_value(arg, value()?)?)
            }
            "--service-max-pending" => opts.service_max_pending = Some(parse_value(arg, value()?)?),
            "--action-frontend-bind" => opts.action_frontend_bind = Some(value()?.to_owned()),
            "--action-backend-bind" => opts.action_backend_bind = Some(value()?.to_owned()),
            "--action-snd-hwm" => opts.action_snd_hwm = Some(parse_value(arg, value()?)?),
            "--action-rcv-hwm" => opts.action_rcv_hwm = Some(parse_value(arg, value()?)?),
            "--action-heartbeat-interval-ms" => {
                opts.action_heartbeat_interval_ms = Some(parse_value(arg, value()?)?)
            }
            "--action-heartbeat-timeout-ms" => {
                opts.action_heartbeat_timeout_ms = Some(parse_value(arg, value()?)?)
            }
            "--action-pending-timeout-ms" => {
                opts.action_pending_timeout_ms = Some(parse_value(arg, value()?)?)
            }
            "--tcp-only" => opts.tcp_only = true,
            "--broker-id" => opts.broker_id = Some(value()?.to_owned()),
            "--domain-id" => opts.domain_id = parse_value(arg, value()?)?,
            "--advertise-host" => opts.advertise_host = Some(value()?.to_owned()),
            "--message-peer" | "--service-peer" | "--action-peer" => {
                bail!("{arg} was removed. Use --peer HOST:API_PORT to join all three buses")
            }
            "--no-tank" => {
                bail!("--no-tank was removed. The simulator is now a standalone example")
            }
            "--peer" => opts.peers.push(value()?.to_owned()),
            "--message-fed-bind" => opts.message_fed_bind = Some(value()?.to_owned()),
            "--service-call-timeout-ms" => {
                opts.service_call_timeout_ms = Some(parse_value(arg, value()?)?)
            }
            "--action-goal-timeout-ms" => {
                opts.action_goal_timeout_ms = Some(parse_value(arg, value()?)?)
            }
            "--ipc-dir" => opts.ipc_dir = Some(value()?.to_owned()),
            // CLI flags apply in argv order. Expand shared values here so a
            // later per-bus flag can override one of them.
            "--snd-hwm" => {
                let v = Some(parse_value(arg, value()?)?);
                opts.message_snd_hwm = v;
                opts.service_snd_hwm = v;
                opts.action_snd_hwm = v;
            }
            "--rcv-hwm" => {
                let v = Some(parse_value(arg, value()?)?);
                opts.message_rcv_hwm = v;
                opts.service_rcv_hwm = v;
                opts.action_rcv_hwm = v;
            }
            "--heartbeat-interval-ms" => {
                let v = Some(parse_value(arg, value()?)?);
                opts.service_heartbeat_interval_ms = v;
                opts.action_heartbeat_interval_ms = v;
            }
            "--heartbeat-timeout-ms" => {
                let v = Some(parse_value(arg, value()?)?);
                opts.service_heartbeat_timeout_ms = v;
                opts.action_heartbeat_timeout_ms = v;
            }
            #[cfg(any(feature = "ws", feature = "console-api"))]
            "--api-listen" | "--listen" => {
                listen = Some(parse_value(arg, value()?)?);
            }
            #[cfg(feature = "ws")]
            "--cors-origin" => opts.cors_origins.push(value()?.to_owned()),
            #[cfg(all(not(feature = "ws"), feature = "console-api"))]
            "--cors-origin" => opts.console_cors_origins.push(value()?.to_owned()),
            #[cfg(not(any(feature = "ws", feature = "console-api")))]
            "--api-listen" | "--listen" | "--cors-origin" => {
                bail!("{arg} requires the `ws` or `console-api` feature");
            }
            #[cfg(feature = "console-api")]
            "--console-listen" => {
                listen = Some(parse_value(arg, value()?)?);
                opts.no_console = false;
            }
            #[cfg(feature = "console-api")]
            "--no-console" => opts.no_console = true,
            #[cfg(feature = "console-api")]
            "--no-docs" => opts.no_docs = true,
            #[cfg(feature = "console-api")]
            "--console-cors-origin" => opts.console_cors_origins.push(value()?.to_owned()),
            #[cfg(not(feature = "console-api"))]
            "--console-listen" | "--no-console" | "--no-docs" | "--console-cors-origin" => {
                bail!("{arg} requires the `console-api` feature");
            }
            other => bail!("unknown argument: {other} (try --help)"),
        }
    }
    opts.finish(listen).map(Some)
}

/// Help text for `python -m robot_bus.broker` / `npx robot-bus` / `cargo run --bin robot_bus_broker` / `robot_bus_broker`.
pub fn robot_bus_broker_help() -> &'static str {
    "robot-bus broker — start all ZeroMQ buses + WebSocket server + Web console in one process\n\n\
Usage:\n  \
python -m robot_bus.broker [options]\n  \
npx robot-bus [options]\n  \
cargo run --bin robot_bus_broker -- [options]\n  \
robot_bus_broker [options]\n\n\
Defaults:\n  \
send and receive HWM per connection: message 256, service 16, action 32\n  \
message / service / action TCP binds: 0.0.0.0:0 (OS assigns free ports)\n  \
API listen 0.0.0.0:15560 (WS /ws-rpc + discover REST + embedded Web UI)\n  \
console  same port as API (use --no-console to disable UI; discover still on API)\n\n\
Message options:\n  \
--message-xsub-bind ADDR       Publisher bind (default tcp://0.0.0.0:0; alias: --xsub-bind)\n  \
--message-xpub-bind ADDR       Subscriber bind (default tcp://0.0.0.0:0; alias: --xpub-bind)\n  \
--message-fed-bind ADDR        Where other brokers join this one (default tcp://0.0.0.0:0; none = off)\n  \
--message-snd-hwm N            Message send HWM\n  \
--message-rcv-hwm N            Message receive HWM\n  \
--broker-id ID                 Federation hop ID without commas (default: random UUID)\n  \
--peer HOST:PORT               Join the broker at HOST:PORT's API listen (GET /api/v1/discover; repeatable).\n  \
                               One-sided: only this broker needs --peer; the running peer needs no\n  \
                               config or restart. Topics, services and actions work in both directions.\n  \
                               Listing each other on both sides still works (one link, no duplicates).\n  \
--peer ipc+HOST:PORT           Same as --peer, but require the peer's IPC endpoints (same host only)\n\
--peer auto+HOST:PORT          Select a federation transport automatically at startup\n\n\
Service options:\n  \
--service-frontend-bind ADDR   Client (DEALER/REQ) bind (default :0)\n  \
--service-backend-bind ADDR    Worker (DEALER) bind (default :0)\n  \
--service-snd-hwm / --service-rcv-hwm N\n  \
--service-heartbeat-interval-ms N\n  \
--service-heartbeat-timeout-ms N\n  \
--service-pending-timeout-ms N     NO_WORKER timeout for queued requests\n  \
--service-call-timeout-ms N        RPC_TIMEOUT for a request no worker answers (default 600000, 0 = off)\n  \
--service-max-pending N            Max queued requests before NO_WORKER\n\n\
Action options:\n  \
--action-frontend-bind ADDR    Client (DEALER) bind (default :0)\n  \
--action-backend-bind ADDR     Worker (DEALER) bind (default :0)\n  \
--action-snd-hwm / --action-rcv-hwm N\n  \
--action-heartbeat-interval-ms N\n  \
--action-heartbeat-timeout-ms N\n  \
--action-pending-timeout-ms N  NO_WORKER timeout for queued goals\n  \
--action-goal-timeout-ms N     RPC_TIMEOUT and cancel for a goal that never finishes (default 3600000, 0 = off)\n\n\
Shared bus options:\n  \
--snd-hwm / --rcv-hwm N        Apply HWM to message + service + action\n  \
--heartbeat-interval-ms N      Apply to service + action\n  \
--heartbeat-timeout-ms N       Apply to service + action\n  \
--tcp-only                     Bind TCP only (skip inproc/ipc aliases)\n  \
--ipc-dir DIR                  Fixed IPC socket directory, one per broker (default: fresh temp dir)\n\n\
Discovery / advertise:\n  \
--domain-id N                  Soft label returned in /api/v1/discover (default: 0)\n  \
--advertise-host HOST          Override TCP discovery host (default: use the API URL host)\n\n\
API options (feature `ws`, default on):\n  \
--api-listen HOST:PORT         API listen (aliases: --listen, --console-listen)\n  \
                               If busy, try the next 32 ports; :0 lets the OS choose.\n  \
--cors-origin ORIGIN           Allowed browser origin (repeatable)\n\n\
Console options (feature `console`, default on):\n  \
--console-listen HOST:PORT     Alias of --api-listen (single-port UI + API)\n  \
--no-console                   Do not start the Web console UI\n  \
--no-docs                      Hide docs sidebar in console (shown by default)\n  \
--console-cors-origin ORIGIN   Allow browser origin (repeatable)\n\n\
--help, -h                     Show this help\n\n\
Embed in code: robot_bus::RobotBusBroker::start(RobotBusConfig { ... }).\n\
Clients: GET /api/v1/discover on the actual API port shown at startup to obtain the ZMQ data ports.\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn broker_and_native_endpoints_share_transport_defaults() {
        use crate::zmq_helpers::HighWaterMark;

        let config = parse_robot_bus_config(&[]).unwrap().unwrap();
        for (snd, rcv, native, expected) in [
            (
                config.message.snd_hwm,
                config.message.rcv_hwm,
                HighWaterMark::STREAM,
                256,
            ),
            (
                config.service.snd_hwm,
                config.service.rcv_hwm,
                HighWaterMark::RPC,
                16,
            ),
            (
                config.action.snd_hwm,
                config.action.rcv_hwm,
                HighWaterMark::ACTION,
                32,
            ),
        ] {
            assert_eq!(native, HighWaterMark::new(expected, expected));
            assert_eq!(HighWaterMark::new(snd, rcv), native);
        }
    }

    #[test]
    fn help_returns_none() {
        assert!(
            parse_robot_bus_config(&args(&["--help"]))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn auto_peers_are_deferred_until_broker_start() {
        let config = parse_robot_bus_config(&args(&[
            "--peer",
            "auto+localhost:15560",
            "--peer",
            "auto+http://example.invalid:15561",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(
            config.auto_peers,
            ["localhost:15560", "http://example.invalid:15561"]
        );
        assert!(config.message.peers.is_empty());
        assert!(config.service.peers.is_empty());
        assert!(config.action.peers.is_empty());
        assert!(parse_robot_bus_config(&args(&["--peer", "auto+"])).is_err());
    }

    #[test]
    fn strip_runtime_argv_drops_node_script_path() {
        assert_eq!(
            strip_runtime_argv(args(&["/tmp/start.mjs", "--tcp-only", "--no-console"])),
            args(&["--tcp-only", "--no-console"])
        );
        assert_eq!(
            strip_runtime_argv(args(&[
                "tsx",
                "broker.ts",
                "--api-listen",
                "127.0.0.1:15560"
            ])),
            args(&["--api-listen", "127.0.0.1:15560"])
        );
        assert_eq!(
            strip_runtime_argv(args(&["--tcp-only"])),
            args(&["--tcp-only"])
        );
    }

    #[test]
    fn cli_and_bindings_apply_the_same_bus_settings() {
        let sdk = BrokerOptions {
            message_xsub_bind: Some("127.0.0.1:9100".into()),
            service_snd_hwm: Some(12),
            snd_hwm: Some(30),
            action_heartbeat_timeout_ms: Some(7),
            heartbeat_timeout_ms: Some(40),
            service_max_pending: Some(0),
            tcp_only: true,
            peers: args(&["auto+localhost:1234"]),
            ..Default::default()
        }
        .into_config()
        .unwrap();
        let cli = parse_robot_bus_config(&args(&[
            "--pub-bind",
            "127.0.0.1:9100",
            "--service-snd-hwm",
            "12",
            "--snd-hwm",
            "30",
            "--action-heartbeat-timeout-ms",
            "7",
            "--heartbeat-timeout-ms",
            "40",
            "--service-max-pending",
            "0",
            "--tcp-only",
            "--peer",
            "auto+localhost:1234",
        ]))
        .unwrap()
        .unwrap();
        for config in [cli, sdk] {
            assert_eq!(config.message.xsub_bind, "tcp://127.0.0.1:9100");
            assert_eq!(config.service.snd_hwm, 30);
            assert_eq!(config.action.heartbeat_timeout_ms, 40);
            assert_eq!(config.service.max_pending, 0);
            assert!(!config.action.bind_all_transports);
            assert_eq!(config.auto_peers, ["localhost:1234"]);
        }
    }

    #[test]
    fn later_cli_flags_override_only_the_selected_bus() {
        let config = parse_robot_bus_config(&args(&[
            "--snd-hwm",
            "30",
            "--service-snd-hwm",
            "12",
            "--heartbeat-timeout-ms",
            "40",
            "--action-heartbeat-timeout-ms",
            "7",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(config.message.snd_hwm, 30);
        assert_eq!(config.service.snd_hwm, 12);
        assert_eq!(config.service.heartbeat_timeout_ms, 40);
        assert_eq!(config.action.heartbeat_timeout_ms, 7);
    }

    #[cfg(feature = "console-api")]
    #[test]
    fn console_alias_sets_the_shared_listener_and_preserves_precedence() {
        let addr = "127.0.0.1:0";
        let config = BrokerOptions {
            console_listen: Some(addr.into()),
            no_console: true,
            ..Default::default()
        }
        .into_config()
        .unwrap();
        assert!(config.console.enabled);
        assert_eq!(config.console.listen.to_string(), addr);
        #[cfg(feature = "ws")]
        assert_eq!(config.ws.listen, config.console.listen);

        let config = BrokerOptions {
            console_listen: Some("127.0.0.1:8000".into()),
            api_listen: Some(addr.into()),
            ..Default::default()
        }
        .into_config()
        .unwrap();
        assert_eq!(config.console.listen.to_string(), addr);
        #[cfg(feature = "ws")]
        assert_eq!(config.ws.listen, config.console.listen);

        let cli = parse_robot_bus_config(&args(&[
            "--listen",
            "127.0.0.1:8000",
            "--console-listen",
            addr,
            "--no-console",
        ]))
        .unwrap()
        .unwrap();
        assert!(!cli.console.enabled);
        assert_eq!(cli.console.listen.to_string(), addr);
        #[cfg(feature = "ws")]
        assert_eq!(cli.ws.listen, cli.console.listen);
        assert!(parse_robot_bus_config(&args(&["--listen", "bad", "--listen", addr])).is_err());
    }

    #[test]
    fn parses_prefixed_binds_and_shared_hwm() {
        #[allow(unused_mut)] // mutated only when feature `ws` is enabled
        let mut argv = args(&[
            "--message-xsub-bind",
            "127.0.0.1:20001",
            "--service-frontend-bind",
            "tcp://0.0.0.0:20002",
            "--action-backend-bind",
            "tcp://127.0.0.1:20003",
            "--snd-hwm",
            "16",
            "--tcp-only",
        ]);
        #[cfg(feature = "ws")]
        {
            argv.extend(args(&[
                "--api-listen",
                "127.0.0.1:20070",
                "--cors-origin",
                "http://localhost:3000",
            ]));
        }
        let config = parse_robot_bus_config(&argv).unwrap().expect("config");

        assert_eq!(config.message.xsub_bind, "tcp://127.0.0.1:20001");
        assert_eq!(config.service.frontend_bind, "tcp://0.0.0.0:20002");
        assert_eq!(config.action.backend_bind, "tcp://127.0.0.1:20003");
        assert_eq!(config.message.snd_hwm, 16);
        assert_eq!(config.service.snd_hwm, 16);
        assert_eq!(config.action.snd_hwm, 16);
        assert!(!config.message.bind_all_transports);
        assert!(!config.service.bind_all_transports);
        assert!(!config.action.bind_all_transports);
        #[cfg(feature = "ws")]
        {
            assert_eq!(config.ws.listen.to_string(), "127.0.0.1:20070");
            assert_eq!(config.ws.cors_origins, vec!["http://localhost:3000"]);
        }
    }

    #[cfg(feature = "console-api")]
    #[test]
    fn parses_console_flags() {
        let config = parse_robot_bus_config(&args(&["--console-listen", "127.0.0.1:25771"]))
            .unwrap()
            .expect("config");
        assert!(config.console.enabled);
        assert_eq!(config.console.listen.to_string(), "127.0.0.1:25771");
        #[cfg(feature = "ws")]
        assert_eq!(config.ws.listen.to_string(), "127.0.0.1:25771");

        let config = parse_robot_bus_config(&args(&["--no-console"]))
            .unwrap()
            .expect("config");
        assert!(!config.console.enabled);

        let config = parse_robot_bus_config(&args(&["--no-docs"]))
            .unwrap()
            .expect("config");
        assert!(config.console.enabled);
        assert!(!config.console.docs_enabled);
    }

    #[test]
    fn parses_message_fed_bind() {
        let config = parse_robot_bus_config(&args(&["--message-fed-bind", "127.0.0.1:22000"]))
            .unwrap()
            .expect("config");
        assert_eq!(config.message.fed_bind, "tcp://127.0.0.1:22000");
        let config = parse_robot_bus_config(&args(&["--message-fed-bind", "none"]))
            .unwrap()
            .expect("config");
        assert!(config.message.fed_bind.is_empty());
    }

    #[test]
    fn rejects_comma_in_broker_id() {
        let err = parse_robot_bus_config(&args(&["--broker-id", "rack,a"]))
            .err()
            .unwrap();
        assert!(err.to_string().contains("comma"));
    }

    #[test]
    fn parses_broker_id() {
        let config = parse_robot_bus_config(&args(&["--broker-id", "broker-a"]))
            .unwrap()
            .unwrap();
        assert_eq!(config.message.broker_id, "broker-a");
        assert_eq!(config.service.broker_id, "broker-a");
        assert_eq!(config.action.broker_id, "broker-a");
    }

    #[test]
    fn parses_discovery_flags() {
        let config =
            parse_robot_bus_config(&args(&["--domain-id", "3", "--advertise-host", "10.0.0.5"]))
                .unwrap()
                .expect("config");
        assert_eq!(config.discovery.domain_id, 3);
        assert_eq!(config.discovery.advertise_host.as_deref(), Some("10.0.0.5"));
    }

    #[test]
    fn rejects_removed_discovery_flags() {
        for flag in ["--no-discovery", "--discovery-port", "--discovery-addr"] {
            let err = parse_robot_bus_config(&args(&[flag, "1"])).unwrap_err();
            assert!(
                err.to_string()
                    .contains(&format!("unknown argument: {flag}"))
            );
            assert!(!robot_bus_broker_help().contains(flag));
        }
    }

    #[test]
    fn parses_api_listen_alias() {
        let result = parse_robot_bus_config(&args(&["--api-listen", "127.0.0.1:15771"]));
        #[cfg(feature = "ws")]
        {
            let config = result.unwrap().expect("config");
            assert_eq!(config.ws.listen.to_string(), "127.0.0.1:15771");
        }
        #[cfg(all(not(feature = "ws"), feature = "console-api"))]
        {
            let config = result.unwrap().expect("config");
            assert_eq!(config.console.listen.to_string(), "127.0.0.1:15771");
        }
        #[cfg(not(any(feature = "ws", feature = "console-api")))]
        {
            let err = result.expect_err("--api-listen requires an HTTP feature");
            assert!(
                err.to_string()
                    .contains("requires the `ws` or `console-api` feature")
            );
        }
    }

    #[test]
    fn rejects_retired_peer_flags_with_migration_hint() {
        for flag in ["--message-peer", "--service-peer", "--action-peer"] {
            let err = parse_robot_bus_config(&args(&[flag, "localhost"])).unwrap_err();
            assert!(err.to_string().contains("--peer HOST:API_PORT"));
        }
    }

    #[test]
    fn parses_ipc_dir() {
        let config = parse_robot_bus_config(&args(&["--ipc-dir", "/tmp/rb"]))
            .unwrap()
            .unwrap();
        assert_eq!(config.discovery.ipc_dir.as_deref(), Some("/tmp/rb"));
    }
}
