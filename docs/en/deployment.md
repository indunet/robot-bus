English | [中文](../zh/deployment.md)

# Deployment and troubleshooting

First run the [three README quick starts](../../README.md#1-quick-start). Then configure connections for your deployment.

## Choose processes and transport

| Scenario | Suggested setup | Requirement |
| --- | --- | --- |
| One application owns the bus lifecycle | Embed `RobotBusBroker.start()` | Keep the broker alive until business nodes stop; do not start a broker in every node process |
| Multiple processes or a daemon | One standalone broker with connecting clients | Use a service manager for lifecycle and logs; clients wait for readiness |
| Native SDK across processes/hosts | TCP plus HTTP discover | Default ZMQ data ports are dynamically assigned; opening only HTTP is insufficient |
| Same-process communication | inproc with shared `Context` | Broker and nodes must share a Context; inproc cannot cross processes |
| Browser or clients needing one entry point | WS `/ws-rpc` | Shares the HTTP port; can call services/actions, but cannot register servers |

Embedded lifecycle example (runnable after installing the Python package; it sends no business messages):

```python
import robot_bus

ctx = robot_bus.Context()
with robot_bus.RobotBusBroker.start(context=ctx, api_listen="127.0.0.1:0"):
    node = robot_bus.Node.inproc_with_context(ctx, "application")
    try:
        # Register publishers/subscriptions/services/actions before starting callbacks.
        node.start()
        print("broker and node started")
    finally:
        node.shutdown()
        node.stop()
        node.wait()
# Exiting with stops the broker. Real applications wait for business work inside with.
```

## Local startup and checks

```bash
python -m robot_bus.broker --api-listen 127.0.0.1:15560 --tcp-only
```

In another terminal:

```bash
curl --fail http://127.0.0.1:15560/api/v1/discover
```

Expect JSON containing the broker's advertised connection information. Open `http://127.0.0.1:15560` for the console. HTTP success only establishes API reachability; native clients also need the returned data endpoints. `0.0.0.0` binds all interfaces and is not a client destination.

The shared API defaults to port `15560`. If the requested port is in use, the broker tries up to 32 following ports in order; `:0` lets the OS allocate a port. WebSocket, HTTP discovery, and the console share the resulting port. Use the actual port from the startup log or the SDK's `api_listen` for clients and container port mappings; clients do not scan for it.

In Python, Node.js and the C API, use `api_listen` (`apiListen` in Node.js) to set the shared address. Supplying only `console_listen` / `consoleListen` enables the console and sets that same listener. If you supply both, the API address wins. On the command line, the last of `--api-listen`, `--listen` and `--console-listen` sets the address.

### Diagnose from a terminal with `rbus`

From a source checkout with the [Rust build prerequisites](../../CONTRIBUTING.md#python-and-rust-setup), install the CLI with `cargo install --path crates/robot-bus --bin rbus`.

```bash
rbus --url 192.168.1.20:15560 discover
rbus status --json
rbus peer list
rbus topic list
rbus topic echo /examples/imu --once
rbus topic echo /g1/joint_states --once --json
rbus topic hz /g1/joint_states --once
```

Run `discover` on the client machine to find the TCP host and ports the broker advertises. Replace the example address with the broker's API address. The command works with `--no-console` when HTTP discovery is available. A successful query confirms the HTTP endpoint is reachable. Check reachability of the advertised TCP data ports separately from the client machine.

`status`, `peer list`, `topic list`, `topic info`, `service list`, and `action list` require the monitoring API. All commands accept `--json`. `--url` takes precedence over `ROBOT_BUS_BROKER_URL`. The default is `http://127.0.0.1:15560`.

- `peer list` queries `GET /api/v1/peers` for the local broker and direct topic federation links. The joining side (`out`) estimates RTT from HELLO/WELCOME heartbeats. On a TCP link these share the connection used by small messages, so RTT does not show a backlog of large messages such as images. The receiving side (`in`) shows `-` for unknown transport and RTT. Link status follows heartbeat expiry. Check service and action readiness separately.
- `topic list` prints name, type, the most recent message's originating broker (`lastSource`), broker rate, and any type conflicts. `topic info` also shows the last source. Remote topics may be absent before the first subscription because federation forwards on demand. The initial broker rate can be zero while sampling starts. The terminal shows `-` for unseen topics or a zero rate on a non-idle topic. Use `topic hz` to measure local arrivals.
- `topic echo` and `topic hz` discover the TCP XPUB port and subscribe to an exact topic even with monitoring off. After subscribing, `echo` queries the local monitoring API to decode built-in Protobuf messages from local or federated publishers. Streaming mode refreshes the type at most once per second. If monitoring is off on the receiving broker or a broker on the path is older, use `--type sensor_msgs.msg.v1.JointState`. Unknown types and `--raw` display hex. Resolve conflicts explicitly with `--type` or `--raw`.
- `hz` measures local inter-arrival times over at least one second and two messages. Both commands stream by default, with one object per line for `--json`. Use `--once` to exit after one message or measurement. Each HTTP request and each wait for the next matching message times out after 3 seconds by default. Adjust with `--timeout-ms`.

## Multiple hosts and fixed ports

This example uses `10.0.0.2` as the broker's reachable address; replace it with your address. These ports are explicitly configured here, not broker defaults.

```bash
python -m robot_bus.broker --tcp-only \
  --api-listen 0.0.0.0:15560 \
  --message-xsub-bind tcp://0.0.0.0:15580 \
  --message-xpub-bind tcp://0.0.0.0:15581 \
  --service-frontend-bind tcp://0.0.0.0:15662 \
  --service-backend-bind tcp://0.0.0.0:15663 \
  --action-frontend-bind tcp://0.0.0.0:15664 \
  --action-backend-bind tcp://0.0.0.0:15665
```

| Example port | Purpose | Connecting participants |
| --- | --- | --- |
| 15560 | HTTP discover, console, WS | Discovery and WS clients |
| 15580 / 15581 | Topic XSUB / XPUB | Native publishers / subscribers |
| 15662 / 15663 | Service frontend / backend | Native clients / servers |
| 15664 / 15665 | Action frontend / backend | Native clients / servers |

Native clients use the IP address or DNS name they contacted at `/discover` and take the six numeric data ports from the response. A broker using `--peer` requires the target to advertise both `join` and `rbf2` and provide a nonzero `messageFedPort`. The broker does not infer or report a host by default. From the client machine, check that the data ports are reachable on the discovery host. Upgrade discovery clients and brokers together; the previous endpoint-string response format is not supported.

Choose a `--broker-id` without commas. Commas separate brokers in federation hop paths. Omit the option to generate a UUID.

The JSON fields are `messageXsubPort`, `messageXpubPort`, `serviceFrontendPort`, `serviceBackendPort`, `actionFrontendPort`, and `actionBackendPort`.

If the HTTP entry point and native TCP listeners use different hosts (for example with a reverse proxy, NAT, or an interface-specific bind), set `--advertise-host HOST`. The response then includes `advertiseHost` for TCP, without changing listening interfaces or creating port mappings. Published NAT or container ports must match the data ports in the response.

Native Python node:

```python
import robot_bus
node = robot_bus.Node.discover(
    "remote", transport="tcp", api_url="http://10.0.0.2:15560",
)
```

WS clients use `robot_bus.Node.ws_at("remote", "http://10.0.0.2:15560")`. HTTPS pages need a `wss://` entry point providing TLS termination and WebSocket upgrade. Restrict bus/control interfaces with network access controls and add proxy authentication where needed; CORS is not authentication. `--no-console` disables console components but leaves WS/discover available and is not access control.

## Readiness, callbacks and shutdown

- Successful `Node(...)` construction does not establish a connection. Use `wait_for_broker(timeout=5.0)` or explicit `Node.discover(...)`.
- After registering subscriptions/servers, run `spin()`, `spin_once()` or native Node `start()` to drive callbacks. Do not move a Python Node to another Python thread; use `start()` for background execution.
- Use `wait_for_service` / `wait_for_action_server` before requests. These helpers depend on broker monitoring information and are best-effort; check that minimal builds include that capability.
- Before blocking for results on the main thread, the server must run in the background or another process. Calling `spin()` after `call()` / `result()` cannot resolve that wait.
- Stop nodes and wait for background execution before exiting the broker context. Running user callbacks are not forcibly terminated and must cooperate with shutdown.
- Reconnection after broker restart does not restore in-flight RPCs. Timeout does not revoke an operation; design idempotency keys or result queries before retrying side effects.

## Troubleshoot by symptom

| Symptom | First check | Next action |
| --- | --- | --- |
| API is not on port 15560 | Actual port in the startup log | Connect using the actual port; only reuse an existing broker if intended |
| Console works; native node cannot connect | Discovery host and data ports, explicit override, port mappings | Allow the TCP ports; set `--advertise-host` only when the data host differs |
| No topic output | Matching topic/type and active callback loop | Use repeated publication to accommodate asynchronous subscriptions; inspect Topics/Topology |
| Service/action timeout | Server process and `start()`/`spin()`, route names, available workers | Run standard examples first; inspect blocking business callbacks rather than retrying indefinitely |
| No inproc messages | Same process and shared Context | Pair `Node.inproc_with_context` with `RobotBusBroker.start(context=ctx)` |
| WS disconnect or unknown opcode 5 | Broker/SDK compatibility | Upgrade broker first; do not mix V2/V3; check proxy WebSocket upgrade |
| Latency of large frames grows with the number of subscribers | Broker CPU, `ROBOT_BUS_IO_THREADS` | The broker defaults to up to 4 I/O threads; raise `ROBOT_BUS_IO_THREADS` (up to 64) for many subscribers of multi-MB frames. An embedded broker started with `start_with_context` needs `Context::with_io_threads` |
| Slow subscriptions or drops | Pending/dropped counters and callback duration | Size queues for load; WS KeepLast controls server pending messages only, native HWM does not guarantee oldest-message replacement |
| ROS bridge unavailable or fails to compile | Sourced environment, rclpy/rclcpp, Rust IDL/typesupport | Read the bridge troubleshooting guide; retain environment details and full errors |

When reporting an issue, include version/commit, OS/architecture, language, transport, broker/node commands, expected and actual output. For ROS add distribution, RMW and source/overlay details. Remove credentials from logs. See [build profiles](build-profiles.md) and [Rust API](rust-api.md) for build, queue and error semantics.
