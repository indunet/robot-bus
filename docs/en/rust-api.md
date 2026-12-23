English | [中文](../zh/rust-api.md)

# Rust API

`Cargo.toml`:

```toml
robot-bus = "3.7.0"
# Local: robot-bus = { path = "../crates/robot-bus" }
# `robot-bus` is a facade over `robot-bus-core` (SDK) and `robot-bus-broker` (broker,
# WebSocket server, embedded console). It has no features: you get everything.
# Client-only programs can depend on the SDK crate alone: robot-bus-core = "3.7.0"
```

## Broker startup

**Prefer starting the broker from your program** (`RobotBusBroker::start`) so it shares a process with the application. The CLI is for demos, multi-process examples, or a standalone long-running broker. By default one startup brings up **message / service / action** buses; each TCP bind defaults to `…:0` (OS assigns a free port), plus **API** (WebSocket RPC `/ws-rpc` / `GET /api/v1/discover` / console http), default `0.0.0.0:15560`.

```rust
use robot_bus::{RobotBusBroker, RobotBusConfig};

let broker = RobotBusBroker::start(RobotBusConfig::default())?;
// Default endpoints in the table below; set RobotBusConfig fields when you need different ports / addresses
broker.stop()?;
```

Use the CLI when you need a standalone process:

```bash
cargo run --bin robot_bus_broker
# See options: cargo run --bin robot_bus_broker -- --help
# TCP only: add --tcp-only
# API port: --api-listen 0.0.0.0:15560 (alias --console-listen)
# Override the discovered TCP host if it differs from the API host: --advertise-host HOST
# Federation: --peer 10.0.0.2:15560 (peer API port; repeatable)
# Console sidebar: --no-docs (docs shown by default)
```

**Default endpoints:**

| Role | tcp | ipc | inproc |
|------|-----|-----|--------|
| message XSUB / XPUB | `tcp://0.0.0.0:0` (resolved to actual port after startup) | broker-specific temp directory (see discovery `ipcDir`) | `inproc://robot_bus/…` |
| service FE / BE | `tcp://0.0.0.0:0` | same as above | same as above |
| action FE / BE | `tcp://0.0.0.0:0` | same as above | same as above |
| API (WebSocket RPC + discover + console) | `0.0.0.0:15560` | — | — |

The broker creates its own IPC subdirectory in the system temp directory and removes it on shutdown. Use `RobotBusBroker::start_with_context_in` to supply a writable parent directory. IPC requires support from both the ZeroMQ build and the operating system. Local clients should discover the actual directory instead of constructing it.

You can still manually pin bus ports with `--message-xsub-bind` and similar flags. On the SDK side, **prefer** `Context::new` → `Node::with_context` (auto transport); convenience `Node::new` still works (private Context). When endpoints are unset it auto-discovers against `http://127.0.0.1:15560`; `Node::tcp` / `Node::ipc` / `Node::inproc` / `Node::ws` use the named transport only.

#### Default transport: `auto`

When you do not name a transport (`Node::new`, `Node::with_context`, `NodeOptions::default()`, or `transport="auto"`), the node chooses once, after its first successful discover:

1. `inproc`: the broker runs in the node's own `Context` (embedded broker started with `RobotBusBroker::start_with_context`).
2. `ipc`: the API host is this machine (`localhost`, `127.x`, `::1`) and the broker's service and action sockets answer an instance probe for the `brokerInstance` returned by discover. The other IPC socket files must exist in the same private directory.
3. `tcp`: everything else — remote hosts, `--tcp-only`, older brokers without `brokerInstance`, or a failed probe (350 ms budget). One failed socket sends the whole node to TCP.

`Node::options().transport` holds the resolved value; the connection event reason names it (`discover ok, transport=ipc`). The choice is sticky for the life of the node. `ws` is never chosen automatically: browsers use WebSocket only, and native code selects it with `Node::ws`. Pass `Node::tcp` to opt out of the selection. Language bindings run discovery without a shared `Context`, so they pick `ipc` or `tcp`.

### HTTP discovery (fill addresses, not transport)

Request `GET /api/v1/discover` on a known API port to obtain the ZMQ data ports. By default, TCP discovery and `--peer` combine those ports with the host in the discovery URL. Set `--advertise-host HOST` when native TCP uses a different host. WebSocket discovery keeps the HTTP API entry point as its base URL. You still choose the transport; discovery only fills in locations:

For IPC discovery, use `NodeOptions::for_discovery("ipc")` instead of `NodeOptions::ipc()`, which pre-fills fixed paths.

If you fetch the raw `DiscoverResponse`, pass the URL you contacted to `response.to_announcement(api_base)` to resolve the data endpoints.

```rust
use robot_bus::{DiscoverOpts, Node, NodeOptions};

let opts = NodeOptions::tcp().discover(DiscoverOpts {
    api_url: "http://127.0.0.1:15560".into(),
    broker_id: None, // optional filter
    ..Default::default()
})?;
let mut node = Node::with_options("talker", opts);
```

Or in two steps for WS: `discovery::wait(opts)?` → `ann.apply(NodeOptions::for_discovery("ws"))?`.

`Node::new` / `Node::tcp` do **not** block on the broker. Construction never fails if the broker is down; the session retries HTTP discover in the background. Use [`ConnectionState`](../../crates/robot-bus-core/src/runtime/session.rs) and `wait_for_broker`:

```rust
use std::time::Duration;
use robot_bus::Node;

let mut node = Node::new("pilot");
if !node.wait_for_broker(Some(Duration::from_secs(5))) {
    anyhow::bail!("broker not reachable (state={})", node.connection_state());
}
node.add_on_connection_event(|old, new, reason| {
    eprintln!("{old} -> {new} ({reason})");
});
```

`spin` / `start` keep retrying after a broker restart. `create_*` waits a few seconds for discover, then returns an error that names the current state. WebSocket nodes share this session contract; Connected means the `/ws-rpc` socket is up.

**Same-process inproc:** ZeroMQ `inproc://` is context-local. An embedded broker and Node must share the same [`Context`](../../crates/robot-bus-core/src/runtime/context.rs):

```rust
use robot_bus::{Context, Node, RobotBusBroker, RobotBusConfig};

let ctx = Context::new();
let broker = RobotBusBroker::start_with_context(&ctx, RobotBusConfig::default())?;
let mut node = Node::inproc_with_context(&ctx, "pilot");
// …
broker.stop()?;
```

`RobotBusBroker::start(config)` still works (creates its own Context internally); cross-process tcp/ipc does not require sharing.

**I/O threads:** libzmq copies every message between its sockets and the kernel on its I/O threads, and a context has one by default. `RobotBusBroker::start` therefore gives its private context up to 4 I/O threads (fewer on a machine with fewer CPUs), so the broker can write one large frame to several subscribers in parallel. Set `ROBOT_BUS_IO_THREADS` (1–64) to override; an invalid value falls back to the default. `start_with_context` uses the context you pass, which has one I/O thread unless you create it with `Context::with_io_threads(n)`. Nodes and publishers need no setting for ordinary traffic.

For [broker federation](architecture.md#broker-federation), start the target broker, then give the joining broker `--peer HOST:PORT` using the target’s HTTP API port. A target that advertises `federation: ["join", "rbf2"]` accepts a one-sided join for bidirectional topic, service, and action traffic. Plain `--peer` uses TCP, `--peer ipc+HOST:PORT` requires IPC, and `--peer auto+HOST:PORT` selects a transport at startup. In embedded Rust, add the peer API address without `auto+` to `RobotBusConfig::auto_peers`.

The target must support both `join` and `rbf2` and enable its topic federation port. Embedded applications can pass the same addresses to `apply_api_peers`. For fixed IPC directories, set a distinct `--ipc-dir DIR` per broker. Reserved `/robot_bus` topics stay local.

Typical flow: `Context` → `Node::with_context` → `create_*` → `node.spin()` (or convenience `Node::new`). For multiple nodes or parallelism, use `executor.add_node` + `executor.spin`. For WebSocket communication, use `Node::ws` / `Node::ws_at` (see “WebSocket RPC mode Node” below).

---

## Local parameters (Node)

ROS 2–style local parameter table for this node (not over the bus; no remote parameter service / CLI `-p`). Scalar types: `bool` / `i64` / `f64` / `String`.

Aligned with ROS 2: `declare_parameter` / `get_parameter` return a `Parameter` (`name` + `value`), `set_parameter(Parameter::new(...))`, plus `get_parameters` / `set_parameters` / `list_parameters(prefixes, depth)` / `undeclare_parameter`. Use `as_bool` / `as_int` / `as_double` / `as_string` to extract values.

Load at startup from YAML (undeclared keys are declared; declared keys are set):

- Flat: `max_speed: 1.5`
- ROS 2 style: `ros__parameters: { … }`
- Wildcard: `"/**": { ros__parameters: { … } }`

```rust
use robot_bus::{Context, Node, Parameter};

fn main() -> robot_bus::Result<()> {
    let ctx = Context::new();
    let mut node = Node::with_context(&ctx, "pilot");
    node.declare_parameter("max_speed", 1.5)?;
    node.declare_parameter("frame_id", "base_link")?;

    let max_speed = node.get_parameter("max_speed")?.as_double()?;
    println!("max_speed={max_speed}");
    node.set_parameter(Parameter::new("max_speed", 2.0))?;
    assert!(node.has_parameter("frame_id"));

    let listed = node.list_parameters(&[], 0); // depth 0 = recursive
    println!("names={:?}", listed.names);

    for p in node.list_all_parameters() {
        println!("{} = {:?}", p.name, p.value);
    }

    node.load_parameters_from_yaml_str(
        r#"
ros__parameters:
  max_speed: 3.0
  enabled: true
"#,
    )?;
    node.load_parameters_from_yaml_file("config/pilot.yaml")?;
    Ok(())
}
```

---

## Message bus (Node + spin)

Close to ROS 2: `Context` → `Node::with_context` → typed `create_publisher` / `create_subscription` (message type bound at creation, auto encode/decode) → `node.spin()`. Under the hood, gRPC still carries opaque bytes.

Typed `create_publisher::<M>` **best-effort** registers `topic → M::full_name()` (e.g. `sensor_msgs.msg.v1.Imu`) with the broker control plane (service bus service `/robot_bus/topic_type/register`). Registration failure is logged only and does not block publish. `create_publisher_raw` does not register. Inspect with `rbus topic list` / `rbus topic info /path` (HTTP default `http://127.0.0.1:15560`).

```rust
use std::sync::Arc;
use std::time::Duration;
use robot_bus::geometry_msgs::msg::v1::Vector3;
use robot_bus::sensor_msgs::msg::v1::Imu;
use robot_bus::{Context, Node};

fn main() -> robot_bus::Result<()> {
    let ctx = Context::new();
    let mut node = Node::with_context(&ctx, "pilot");
    // In-process / custom address: Node::with_context_options(&ctx, "pilot", NodeOptions { ... })

    let imu_pub = node.create_publisher::<Imu>("/robot1/imu")?;
    let _sub = node.create_subscription::<Imu, _>(
        "/robot1/imu",
        |imu| {
            println!("angular_z={:?}", imu.angular_velocity);
        },
        None,
    )?;

    let imu = Imu {
        angular_velocity: Some(Vector3 {
            x: 0.0,
            y: 0.0,
            z: 0.1,
        }),
        linear_acceleration: Some(Vector3 {
            x: 0.0,
            y: 0.0,
            z: 9.8,
        }),
        ..Default::default()
    };
    imu_pub.publish(&imu)?;

    let _timer = node.create_wall_timer(
        Duration::from_millis(100),
        Arc::new(|| {
            // Periodic task (alias of create_timer)
        }),
        None,
    )?;

    // destroy_subscription / destroy_service / destroy_action_server
    // reject while executor start() is active (same as cancel_timer).
    // wait_for_broker / connection_state / add_on_connection_event
    // wait_for_message / client.wait_for_service / wait_for_action_server available.
    // create_*_with_qos(..., QosProfile::keep_last(n), ...) sets KeepLast depth.

    let handle = node.shutdown_handle()?;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        handle.shutdown();
    });

    node.spin()?; // blocking
    Ok(())
}
```

Full runnable programs: [`examples/topic_imu/`](../../examples/topic_imu/).

Raw bytes: `create_publisher_raw` / `create_subscription_raw`.

Topic / service / action names are used as passed (use full paths yourself).

Explicit Executor (shared across nodes / multithreaded):

```rust
use robot_bus::{MultiThreadedExecutor, Node, SingleThreadedExecutor};

let mut node = Node::new("pilot");
let executor = SingleThreadedExecutor::new();
executor.add_node(&mut node)?;
// Or MultiThreadedExecutor::new(4) — n resident workers pulling from a queue;
// with Reentrant callback groups, subscriptions / timers / services / actions
// can run in parallel. With a pool, callbacks do not run on the poll thread.
executor.spin()?;
```

Callbacks within a `MutuallyExclusive` group remain serial (at most one in flight, occupying one worker).

### Topic filters

A subscription names one topic, or a namespace. A filter that ends in `/` (such as `/robot/`) selects every topic under it. Any other filter selects only the topic with exactly that name, so `/imu` does not receive `/imu_raw` or `/imu/data`. Names are case-sensitive, and an empty filter is an error. The rule is the same for native nodes, WebSocket nodes and the TypeScript browser client; `tests/topic_filter/cases.json` is the table they are all tested against.

### Topic buffers and ownership

- `TopicPublisherRaw::publish(&buf)` borrows the bytes only for the call. The native ZeroMQ path uses `zmq_send` to copy the bytes for asynchronous delivery. You can modify or reuse `buf` when the call returns.
- `TopicPublisherRaw::publish_owned(buf)` consumes the `Vec<u8>`; the caller can no longer use it. For ordinary native ZeroMQ topics, a payload of **64 KiB (65,536 bytes)** or more is handed to ZeroMQ with its release callback through `zmq_msg_init_data`, without copying the payload. ZeroMQ releases the buffer when it no longer needs it; successful publication does not mean a subscriber received it. Smaller payloads, stateful topics, and WebSocket use the existing send path.
- Typed `publish(&msg)` still serializes the message first. It transfers the resulting buffer automatically only for ordinary native `inproc` topics with a **serialized payload** of at least 64 KiB. The caller still owns `msg` and can modify it after the call returns. TCP, IPC, and WebSocket do not switch automatically.

This saves one user-space payload copy at the ZeroMQ send boundary. It is not end-to-end zero-copy across processes: TCP and IPC still use kernel sockets. Native Node raw subscription callbacks read the received frame directly. The `&[u8]` is valid only during the callback; copy it if you need to keep it.

### Callback group

Close to ROS 2: `MutuallyExclusive` (exclusive within the group — at most one callback in flight, extras queued per group) and `Reentrant` (parallel within the group, with `MultiThreadedExecutor`'s resident worker pool). The node has a default mutually exclusive group; when `callback_group` is `None`, the default group is used (same as ROS 2 passing the group as a parameter). On `SingleThreadedExecutor` both group types run serially on the poll thread.

```rust
use robot_bus::{CallbackGroupType, MultiThreadedExecutor, Node};

let mut node = Node::new("pilot");
let executor = MultiThreadedExecutor::new(4);
executor.add_node(&mut node)?;

let reentrant = node.create_callback_group(CallbackGroupType::Reentrant);
node.create_subscription_raw(
    "/robot1/imu",
    Arc::new(|_| { /* may run in parallel with other callbacks in the same group */ }),
    Some(&reentrant),
)?;
node.create_timer(
    Duration::from_millis(100),
    Arc::new(|| {}),
    Some(&reentrant),
)?;
```


### Callback failures, overload and shutdown

Callback panics are logged and isolated when Rust panic unwinding is enabled. A panicking subscription or timer does not remove a worker or strand its callback group. Service and action handlers return `BusError::HandlerPanicked` over the native bus (`HANDLER_PANICKED\0name`); the WebSocket server reports Internal status.

The resident worker pool admits up to 1,024 waiting jobs and reserves one continuation slot per worker. Each mutually exclusive group also defaults to 1,024 waiting jobs. Set `CallbackGroup::with_queue_capacity(kind, capacity)` to change the group limit. During saturation, native subscriptions retain their newest pending samples in their KeepLast queues and retry submission. Timer callbacks can be dropped and logged. Service and action requests return `BusError::Busy`. Accepted callbacks in a group keep their FIFO order.

While `spin()` or `start()` drives a native multi-threaded executor, the receive thread submits subscription callbacks directly to the worker pool through the existing callback group and queue limits. The caller drives `spin_once()` and `spin_some()`. The Linux executor prefers `eventfd` for poll wake-ups. Other platforms use an in-process ZeroMQ PAIR.

`CallbackGroup::queue_stats()` reports its pending and rejected counts; `Executor::worker_queue_stats()` reports the resident pool queue. `executor.shutdown()` and `executor.shutdown_handle()` do not need the spin-loop lock and can be called while another thread is spinning. Shutdown requests stop polling; it does not forcibly terminate a user callback already running.

### High water mark (HWM) and QoS

For native topics, **transport limits apply per connection in each direction, and each subscription has its own queue for pending callbacks**. Suppose one Node publishes `/camera` and `/imu`, and another Node subscribes to each topic separately.

| Stage | Which messages share a queue? |
|---|---|
| Publisher sends | Ordinary publishers on one Node share a PUB socket. Both topics share its send HWM (default 256). Creating another ordinary publisher with explicit QoS updates the shared HWM. Each `transient_local` publisher opens a separate connection. |
| Broker receives | Each publishing connection has its own receive queue (default HWM 256). Both topics share that queue when they arrive over one connection. |
| Broker sends | Each subscribing connection has its own send queue (default HWM 256). Both topics share a queue when sent over one connection. Other subscribing connections have separate queues. |
| Subscriber receives | One executor uses a single SUB socket for the same broker subscription endpoint. Both topics share its receive HWM (default 256). |
| Waiting for callbacks | Two separate subscriptions have two queues. You can use `keep_last(1)` for `/camera` and `keep_last(20)` for `/imu`. |

Heavy camera traffic can still affect IMU messages on the shared connection even with separate callback queues. Increasing subscription depth cannot recover messages lost in transit. Dedicated broker federation connections have a separate minimum HWM of 1024 in each direction, shared by all topics forwarded over that connection in that direction. A TCP federation link uses a second connection for topics whose payloads reach 16 KiB, so there `/camera` does not delay `/imu`.

`QosProfile::keep_last(N)` bounds each native Node subscription to its newest N pending samples. When full, it evicts the oldest before adding the new sample. The receive thread keeps going while a user callback runs. `keep_last(1)` keeps one pending sample. Each subscription defaults to 8 pending samples. Changing the receive HWM leaves the depth of existing and new subscriptions unchanged. A prefix filter shares one queue across its matching topics.

Native clients, workers and brokers default to 16 messages per direction for services and 32 for actions. These limits also apply to federation traffic arriving on the shared broker backends. Each service client still admits up to 64 concurrent requests.

Use `set_stream_hwm` to configure transport queues. SUB sends only subscription control commands and keeps an unlimited send HWM (0). Native topic publishers, services, and actions apply their respective QoS depths to socket HWM. Running callbacks continue, transport buffers have their own capacity, and topic delivery is best effort. The low-level `Subscriber` reads directly from its socket with HWM.

On WebSocket subscriptions, KeepLast bounds unsent server messages and messages awaiting callback dispatch on a Rust WS Node. Omitted depth or depth ≤ 0 uses 64, capped at 1,048,576. Callbacks sharing a filter use the same effective depth. WS publish and RPC ignore depth. Current WS clients request drop-oldest explicitly with opcode 5. Upgrade an older broker before using those clients.

`GET /api/v1/subscriptions` and the console Topics tab report WS server queue depth and drops. The API's `dequeued` counts items removed for sending. `totalDropped` includes closed subscriptions and resets on broker restart. See [build profiles](build-profiles.md).

#### Stateful topics with `transient_local`

Set `QosProfile::keep_last(N).transient_local()` on both the native publisher and subscriber. The publisher keeps its latest sample for its lifetime, even when nobody is subscribed. Late joiners and reconnecting subscribers can receive it, then continue receiving live updates. Match the full topic name on both ends. Ordinary subscribers can still receive future samples from a stateful publisher. A reconnect can replay the same sample again.

Each publisher holds one sample in memory irrespective of the subscription's KeepLast depth. This fits device configuration, map metadata, and low-rate localization state. The sample is released when the publisher closes. Native TCP, IPC, and inproc nodes support the option. WebSocket nodes receive live updates.

```rust
use robot_bus::{Node, QosProfile, Publisher, HighWaterMark};

let mut node = Node::new("pilot");
let state_qos = QosProfile::keep_last(1).transient_local();
let publisher = node.create_publisher_raw_with_qos("/robot1/map_state", state_qos)?;
publisher.publish(b"map-ready")?;
node.create_subscription_raw_with_qos(
    "/robot1/map_state", state_qos, std::sync::Arc::new(|_state| {}), None,
)?;

let pub_ = node.create_publisher_with_qos::<robot_bus::sensor_msgs::msg::v1::Imu>(
    "/robot1/imu",
    QosProfile::keep_last(10),
)?;
node.create_subscription_with_qos::<robot_bus::sensor_msgs::msg::v1::Imu, _>(
    "/robot1/imu",
    QosProfile::keep_last(10),
    |_imu| {},
    None,
)?;

// Service / action: same KeepLast → DEALER HWM
// node.create_service_with_qos::<SetBool, _>("/reset", QosProfile::keep_last(16), handler, None)?;
// let client = node.create_client_with_qos::<SetBool>("/reset", QosProfile::keep_last(16))?;
// node.create_action_server_with_qos::<Fibonacci, _>("/fib", QosProfile::keep_last(16), handler, None)?;
// let act = node.create_action_client_with_qos::<Fibonacci>("/fib", QosProfile::keep_last(16))?;

// Lower-level HWM still available:
let raw = Publisher::with_hwm(None, HighWaterMark::new(10, 10))?;
raw.set_high_water_mark(HighWaterMark { snd: 10, rcv: 10 })?;
```

---

## Service bus

Each native service client reuses one DEALER. The first client starts an I/O thread shared by the Node's service clients. Calls progress without spinning the client Node. You can call `call` from multiple threads or await several `call_async` futures together. This example uses Tokio and a raw echo service.

```rust
let client = node.create_client_raw("/echo")?;
let timeout = Some(std::time::Duration::from_secs(2));
let (a, b) = tokio::join!(
    client.call_async(b"one", timeout),
    client.call_async(b"two", timeout),
);
assert_eq!(a?, b"one");
assert_eq!(b?, b"two");
```

A native client admits up to 64 queued and outstanding calls combined. Further calls return `BusError::Busy`. This limit is independent of the socket HWM. Every call gets a fresh UUID. Native `call_with_id` prefixes the supplied ID with that UUID on the wire so late replies cannot match a later request.

Keep the owning Node alive. Closing a native client with `close()`, shutting down its Node or dropping the Node wakes outstanding callers with `BusError::Closed`. Standalone low-level `ServiceClient` instances own their I/O threads. WebSocket clients share the Node connection and close with the Node.

Same as topics: `Node` → typed `create_service` / `create_client` → `server_node.spin()`.

```rust
use std::time::Duration;
use robot_bus::std_srvs::srv::v1::{SetBool, SetBoolRequest, SetBoolResponse};
use robot_bus::Node;

fn main() -> robot_bus::Result<()> {
    let mut server_node = Node::new("svc_server");
    let mut cli_node = Node::new("svc_client");

    server_node.create_service::<SetBool, _>(
        "/set_bool",
        |req: SetBoolRequest| SetBoolResponse {
            success: true,
            message: format!("set:{}", req.data),
        },
        None,
    )?;

    let client = cli_node.create_client::<SetBool>("/set_bool")?;
    let handle = server_node.shutdown_handle()?;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        let resp = client
            .call(&SetBoolRequest { data: true }, Some(Duration::from_secs(5)))
            .expect("call");
        assert!(resp.success);
        handle.shutdown();
    });

    server_node.spin()?;
    Ok(())
}
```

Raw bytes: `create_service_raw` / `create_client_raw`. KeepLast: `create_service_with_qos` / `create_client_with_qos` (and `*_raw_with_qos`). Endpoints come from `NodeOptions` (`service_frontend` / `service_backend`).

---

## Action bus

Use `Node::create_action_server::<A, _>` to register `handler(goal, ctx) -> A::Result`. Publish updates with `ctx.publish_feedback(&feedback)`, check `ctx.cancel_requested()` while working and return one result. See the [Fibonacci server](../../examples/action_fibonacci/rust/server.rs).

On the client, `send_goal` returns a `GoalHandle` immediately. The callback receives updates as they arrive. Call `wait_result()` to wait for the final result.

```rust
use std::sync::Arc;
use std::time::Duration;
use robot_bus::example_interfaces::action::v1::{Fibonacci, FibonacciGoal};
use robot_bus::Node;

fn main() -> robot_bus::Result<()> {
    let mut node = Node::new("act_client");
    let client = node.create_action_client::<Fibonacci>("/examples/fibonacci")?;
    let goal = client.send_goal(
        &FibonacciGoal { order: 5 },
        None,
        Some(Duration::from_secs(10)),
        Some(Arc::new(|feedback| println!("feedback: {:?}", feedback.sequence))),
    )?; // GoalHandle returns immediately

    // Callable from other control paths; this is a best-effort request, not server confirmation.
    // goal.cancel()?;
    let result = goal.wait_result()?;
    assert_eq!(result.sequence, vec![0, 1, 1, 2, 3]);
    Ok(())
}
```

Full runnable programs: [`examples/service_set_bool/`](../../examples/service_set_bool/), [`examples/action_fibonacci/`](../../examples/action_fibonacci/).

Raw servers registered through `create_action_server_raw`, `Executor::register_action` or a standalone `ActionWorker` use `ActionGoalHandler`. It takes `&[u8]` and `&ActionGoalContext` and returns one `Vec<u8>`. If you drive a worker with `serve_once`, keep polling during the goal to deliver feedback and receive cancellation. Both typed and raw Node APIs have `_with_qos` variants. Cancellation is best effort. The handler decides when to stop.

---

## In-process broker

No need to run the `robot_bus_broker` binary separately; fill bind addresses from the broker into `NodeOptions`:

```rust
use std::sync::Arc;
use robot_bus::{Node, NodeOptions, RobotBusBroker, RobotBusConfig};

fn main() -> anyhow::Result<()> {
    let broker = RobotBusBroker::start(RobotBusConfig::default())?;

    let options = NodeOptions {
        message_xsub: Some(broker.message.xsub_bind.clone()),
        message_xpub: Some(broker.message.xpub_bind.clone()),
        ..NodeOptions::default()
    };
    let mut node = Node::with_options("demo", options);
    let imu_pub = node.create_publisher_raw("/robot1/imu")?;
    node.create_subscription_raw(
        "/robot1/imu",
        Arc::new(|payload| println!("{} bytes", payload.len())),
        None,
    )?;
    imu_pub.publish(b"hello")?;
    node.spin_once(None)?;

    broker.stop()?;
    Ok(())
}
```

---

## Protobuf messages (`robot_bus::<pkg>`)

The bus and WebSocket RPC server carry opaque bytes without interpreting business message schemas. The Node SDK binds types at create time and auto encode/decodes, e.g. `create_publisher::<Imu>` / `create_subscription::<Imu, _>`. Message types live under the crate namespace: `robot_bus::sensor_msgs::msg::v1::Imu`. Other messages likewise, for example:

Type names follow the protobuf full name (`prost::Name::full_name()`, e.g. `sensor_msgs.msg.v1.Imu`), registered via the console control plane—not written into every message frame.

```rust
use robot_bus::geometry_msgs::msg::v1::{Twist, Vector3};

let twist = Twist {
    linear: Some(Vector3 { x: 1.0, y: 0.0, z: 0.0 }),
    angular: Some(Vector3::default()),
};
let pub_ = node.create_publisher::<Twist>("cmd_vel")?;
pub_.publish(&twist)?;
```

Service / Action likewise (e.g. `create_client::<SetBool>`, `create_action_client::<Fibonacci>`).

### Payload encoding

`create_publisher::<M>` encodes with protobuf when `M` is a generated message. The same methods accept any [`WireMessage`](../../crates/robot-bus-msgs/src/typed.rs): implement `to_wire` / `from_wire` for a codec you already have. `create_publisher_raw` / `create_subscription_raw` skip encoding entirely. The broker does not look at the bytes.

The first type name registered for a topic is kept. A different name later is a warning (`conflictTypes` on the console topics API, one `WARN` event per pair) and does not drop the publisher or subscriber. The warning exists only while the console API is enabled.

---

## WebSocket RPC mode Node (client)

`Node::ws` / `NodeOptions::ws` reach the bus through the broker WebSocket RPC server and **do not create ZMQ sockets**. The API is still `create_subscription` / `create_publisher` / `create_client` / `create_action_client` + `spin`, transparent to callers.

| Supported | Not supported |
|-----------|---------------|
| `create_subscription` / `_raw` | `create_service` / `_raw` |
| `create_publisher` / `_raw` | `create_action_server` / `_raw` |
| `create_client` / `_raw` | Attach to ZMQ `SingleThreadedExecutor` |
| `create_action_client` / `_raw` | |
| `create_timer`, `spin` / `shutdown` | |

```rust
use std::sync::Arc;
use std::time::Duration;
use robot_bus::Node;

let mut node = Node::ws("web-client");
// Or Node::ws_at("web-client", "http://127.0.0.1:15560");

let pub_ = node.create_publisher_raw("/robot1/cmd")?;
pub_.publish(b"go")?;

node.create_subscription_raw(
    "/robot1/imu",
    Arc::new(|payload| {
        println!("{} bytes", payload.len());
    }),
    None,
)?;

let client = node.create_client_raw("svc.echo")?;
let reply = client.call(b"ping", Some(Duration::from_secs(2)))?;

let action = node.create_action_client_raw("act.navigate")?;
let goal = action.send_goal(
    b"goal",
    None,
    Some(Duration::from_secs(10)),
    Some(Arc::new(|feedback| println!("feedback: {} bytes", feedback.body.len()))),
)?;
let result = goal.wait_result()?;

// Drive subscription callbacks.
node.spin()?;
```

Under the hood this is multiplexed WebSocket RPC (V3 opcodes: Subscribe / Publish / Call / SendGoal). Prefer `Node::ws` rather than speaking the frame protocol directly.

---

## WebSocket RPC server

The Rust WebSocket module is `robot_bus::ws`. Broker listen options use `robot_bus::WsConfig`; standalone server setup uses `robot_bus::ws::WsServerConfig`. Request handling types are `WsMessageService`, `WsServiceHandler`, and `WsActionHandler`. When updating existing Rust integrations, update imports and type names to these names. The `/ws-rpc` endpoint, frame format, `ws` feature, and client APIs are unchanged.

Started together by `RobotBusBroker` / `robot_bus_broker` (feature `ws`, on by default). Native and browser clients share **`/ws-rpc`** on the API port (default `0.0.0.0:15560`). **Breaking:** V3 framing; V2 method-string + `TopicMessage` envelopes are not accepted.

| Opcode | RPC | Request header | DATA payload |
|--------|-----|----------------|--------------|
| 1 | Subscribe | topic prefix + `qos_depth` | `u16 topic_len` + topic + raw bus bytes |
| 5 | SubscribeWithPolicy | topic prefix + `qos_depth` + overflow policy byte; current KeepLast uses 1 (drop oldest) | Same as Subscribe |
| 2 | Publish | topic; body = raw bus bytes | none (success is TRAILER only) |
| 3 | Call | service name + timeout + request id; body = raw request | raw response |
| 4 | SendGoal | action name + goal id + timeout; body = raw goal | `u8 kind` + raw body (`FEEDBACK` then `RESULT`) |

`CANCEL` / `TRAILER` / `PING` / `PONG` are unchanged (`stream_id`; clients use odd ids). Action cancel: WebSocket sends an explicit `CANCEL` frame and still waits for `RESULT`; disconnect still submits cancel. ZMQ transport sends an explicit `CANCEL` frame via GoalHandle. None imply server acknowledgment.

Clients fetch the broker endpoints as JSON with `GET /api/v1/discover`.

---

## Transports and endpoints

Usually derived from `NodeOptions`; when assembling addresses by hand:

```rust
use robot_bus::transports::{
    message_xsub_endpoint, message_xpub_endpoint,
    service_frontend_endpoint, service_backend_endpoint,
    action_frontend_endpoint, action_backend_endpoint,
};

// transport: "tcp" | "ipc" | "inproc" (WebSocket RPC mode uses Node::ws, not these endpoints)
let ep = message_xpub_endpoint("localhost", "tcp")?;
```

---

One deadline covers queuing, sending and receiving. The WebSocket gateway multiplexes up to 8 active calls over one DEALER and admits 256 additional waiting calls. Overload returns ResourceExhausted. Requests that expire before dispatch are skipped. Already sent operations may execute after a timeout or after a future is dropped.

## Error types

```rust
use robot_bus::{BusError, Result};

match result {
    Err(BusError::Timeout(_)) => { /* the client remains usable */ }
    Err(BusError::NoWorker { name }) => { /* no worker / pending queue timeout */ }
    Err(BusError::WorkerDied { name }) => { /* in-flight worker/peer died, broker synthesized error */ }
    Err(BusError::Cancelled { name }) => { /* action: CANCELED */ }
    Err(BusError::ActionAborted(_)) => { /* action: ABORTED */ }
    Err(BusError::ActionRejected(_)) => { /* action: goal rejected before execute */ }
    Err(BusError::NoGoal { goal_id }) => { /* action: unknown goal / duplicate goal_id */ }
    Err(e) => eprintln!("{e}"),
    Ok(v) => { /* ... */ }
}
```

**Reliability semantics (current release):**

- Service / action **do not** survive broker restart; retries must use new `request_id` / `goal_id`.
- A service timeout expires only that request. Other calls keep waiting and late replies are discarded.
- Action `send_goal` returns GoalHandle immediately; feedback callbacks and `result()` wait independently.
- Action `cancel()` / cleanup after result timeout are best-effort: WebSocket sends explicit CANCEL frame (disconnect still cancels); WebSocket RPC cancels response stream; ZMQ sends explicit `CANCEL` frame; no server acknowledgment guaranteed.
- Topic pub/sub remains best-effort (no ACK).
