# Changelog

This changelog records user-visible additions, changes, fixes, and breaking changes. It follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

Record changes under the applicable version. Explain what changed, why it changed, and how to migrate when needed.

## [Unreleased]

This release is due as 3.6.0 because of the first entry below.

### Breaking

- Broker federation now requires Join. Upgrade the target first and enable its message federation port. Replace `--message-peer`, `--service-peer` and `--action-peer` with `--peer HOST:API_PORT` or the SDK `peers` list. The target must advertise `join` and a nonzero `messageFedPort`. Both one-sided and mutual configuration still work. Embedded Rust callers can use `apply_api_peers` in place of `apply_federation_opts`. Rebuild bindings together.

- The tank simulator and browser controls moved to [examples/tank_simulator](examples/tank_simulator/README.md). Remove `--no-tank`, the `demo-tank` feature and the corresponding SDK options. Run `just tank` separately. The demo now uses `/tank/*` and no longer needs the broker's session API. The console flags response now contains only `docsEnabled`.

- An empty topic filter is now an error. Before, the broker's WebSocket server treated `""` as "every topic", while native nodes and the TypeScript client accepted it and silently delivered nothing. A native, Rust WebSocket or TypeScript node now returns an error when you subscribe with `""`, and the broker answers a raw WebSocket subscribe with `INVALID_ARGUMENT`. To receive every topic, subscribe to `/`, which selects every absolute topic.

- Federation links apply the same topic filter rule. Before, a broker sent a peer every topic whose name started with one of the peer's subscription filters, so a subscription to `/imu` also pulled `/imu_raw` and `/imu/data` across the link (the receiving node dropped them, after they had used the bandwidth), and a raw ZeroMQ subscriber with the filter `""` or a bare prefix such as `fleet` was served across brokers. Now a filter selects its exact topic, or a namespace when it ends in `/`, and `""` selects nothing. A raw ZeroMQ subscriber on the same broker as the publisher is unchanged; one that needs topics from another broker must subscribe to the exact name, or to a namespace ending in `/`.

- Action servers in Rust, Python, C++, Java, Android and Node.js now take `handler(goal, ctx)` and return a single result. Publish feedback through the context as work progresses and poll it for cancellation. Remove Python’s `streaming` argument and replace phase lists or feedback/result pairs with calls to `publish_feedback` or `publishFeedback`. Rust raw servers use `create_action_server_raw`, including for handlers previously registered with the `_live` suffix. C callers must use `robot_bus_node_create_action_server_live` or its QoS variant. Rebuild native bindings together. The wire protocol and client collection helpers are unchanged.

- The Rust broker no longer exports `broker::service_bus::run_loop` or `broker::action_bus::run_loop`. Each bus now uses the same routing loop for standalone and federated brokers. Use the bus's `run_with_shutdown` or `run_with_shutdown_ctx_bound` with configured bind addresses and an `Arc<AtomicBool>`. The broker now owns the sockets, so callers that supplied bound sockets must release them first.

- Removed the obsolete UDP discovery options and packet codec. Drop `--no-discovery`, `--discovery-addr`, `--discovery-port`, Rust's `DiscoveryConfig.enabled`, and the SDK arguments `no_discovery` / `noDiscovery`. Java callers using the old address and port constructor should pass the HTTP endpoint as `apiListen`. Recompile Java and Kotlin callers. C callers should zero-initialize `RobotBusBrokerOptions` and leave the reserved slot untouched. Use `GET /api/v1/discover` or `discovery::wait` instead of the removed protobuf `BrokerAnnounce`, datagram helpers, and multicast constants. HTTP discovery still returns the same data.

### Fixed

- Embedded brokers started through Python, Node.js or the C ABI (including C++, Java and Android) now honor `console_listen` / `consoleListen` as the shared HTTP and WebSocket address when `api_listen` / `apiListen` is omitted. Previously the broker could listen on the default interface and port. An explicit API address still takes precedence.
- The C binding defers symbol stripping to release packaging. On macOS, stripping during the Cargo release build could misalign the Mach-O string table and prevent C++ and JVM clients from loading the library.
- The native executor, the broker's WebSocket fan-out and the TypeScript client apply one topic filter rule, defined in `robot_bus_core::message_bus::topic_filter_matches` and mirrored by `topicFilterMatches`. The TypeScript `qosDepthForFilter` no longer counts topics that merely share a text prefix with the filter, such as `/imu_raw` for `/imu`.
- A topic message was delivered twice when brokers were linked in a cycle, for example A→B, B→C and C→A. A message published on A reached C directly and again through B, so a subscriber on C saw it twice. The hop path stops a message from returning to a broker it has visited but cannot recognise two copies that arrived over different paths. The broker that first forwards a message now stamps it with its id, a per-start epoch and a sequence number, carried in the first element of the existing hop path (`id#epoch#seq`), and every broker drops later copies of a stamp it has already handled. The wire format has no new frame. Older brokers read the stamp as an unknown broker id and keep working, so a mixed cycle still delivers each message once to every upgraded broker, but an older broker does not deduplicate for its own subscribers. Each broker keeps an 8192-message window for up to 256 origins; a restarted origin starts a new window. Services and actions were not affected: a call or goal is routed to one worker, and the new tests confirm each runs once in a cycle.
- A broker disconnecting during a service or action exchange could abort a peer inside libzmq. Upgraded brokers now pack messages destined for a federation DEALER into a single frame, keeping `IMMEDIATE` enabled. A disconnect may still lose an in-flight call. Client, worker and topic protocols are unchanged. Mixed-version links fall back to multipart; upgrade both ends for the fix. Builds no longer patch libzmq in the Cargo registry. If you built the earlier development snapshot, use a fresh `CARGO_HOME` and target directory to avoid reusing modified sources or artifacts.
- `RobotBusBroker::stop` could hang forever. The service and action brokers read their sockets with a blocking `recv` after `poll` reported them readable. When that readiness was stale, the broker thread blocked inside `recv`, never saw the shutdown flag, and `stop` waited for it indefinitely. It showed up in the new cycle tests as a test run that never finished (once in twelve runs), in a federated loop with a joined peer. These reads are now non-blocking, matching the `EAGAIN` case the code already handled, so a stale wake-up costs one extra poll.

### Testing

- A filter table in `tests/topic_filter/cases.json` is run against a native node, a WebSocket node, the broker's fan-out and the TypeScript client. It covers exact names, namespace filters, overlapping filters on one node, case, and empty filters.
- `tests/federation/triangle.rs` links three brokers in a cycle, once as a ring of one-sided joins and once as a full mesh listed on both sides, and checks that every topic message reaches every subscriber once, every service call runs on the worker once, and every action goal runs once. A further test restarts the publishing broker, whose sequence numbers begin again, and checks that its messages are still delivered. The topic tests fail on the previous code with every message delivered twice.

### Process

- `scripts/check_versions.py` fails when a patch release newer than 3.5.1 lists a `### Breaking` section. The rule is in the new "Versioning" section of `CONTRIBUTING.md`.

## [3.5.1]

> **Release error.** The first entry below is a breaking change and was published in a patch release. Treat 3.5.1 as the boundary: a program that relied on prefix matching must change when it moves from 3.5.0 to 3.5.1. Breaking changes now wait for the next minor release (see `CONTRIBUTING.md`).

### Breaking

- Broker federation now requires Join. Upgrade the target first and enable its message federation port. Replace `--message-peer`, `--service-peer` and `--action-peer` with `--peer HOST:API_PORT` or the SDK `peers` list. The target must advertise `join` and a nonzero `messageFedPort`. Both one-sided and mutual configuration still work. Embedded Rust callers can use `apply_api_peers` in place of `apply_federation_opts`. Rebuild bindings together.

- The tank simulator and browser controls moved to [examples/tank_simulator](examples/tank_simulator/README.md). Remove `--no-tank`, the `demo-tank` feature and the corresponding SDK options. Run `just tank` separately. The demo now uses `/tank/*` and no longer needs the broker's session API. The console flags response now contains only `docsEnabled`.

- Topic subscriptions match exact names. A filter ending in `/` (such as `/robot/`) still selects every topic under it. Before, any filter matched by raw prefix, so a subscription to `/imu` also received `/imu_raw` and `/imu/data`, and typed callbacks decoded the wrong messages. This applies to native nodes and to broker WebSocket subscriptions, and matches what the TypeScript WebSocket client already did. To keep receiving a whole namespace, subscribe with a trailing `/`.

### Added

- `--service-call-timeout-ms` (default 600000) and `--action-goal-timeout-ms` (default 3600000), also `ServiceBusConfig::call_timeout_ms` and `ActionBusConfig::goal_timeout_ms`; `0` turns the limit off. A request or goal that the broker has handed to a worker and that gets no answer in that time now ends with `RPC_TIMEOUT` (a `Timeout` error in the SDKs). For a goal the broker also sends `CANCEL` to the worker, and a late answer is dropped. Before, such an entry stayed in the broker for as long as the worker kept its heartbeat, and enough of them filled the 1024-goal table. Set the goal limit above your longest goal.

### Fixed

- A service call that went through another broker failed with `NO_WORKER` after the 5 second pending timeout, even though a worker was already running it. That timeout now only covers the wait for a worker; a call is bounded by `--service-call-timeout-ms`.
- A broker that joined and left no longer leaves a dead link behind. Its slot is reused by the next joiner, and the requests, goals and routes that pointed at it are dropped or failed (`WORKER_DIED`) when it is found gone. Before, the list of links grew with every restart of a joining broker.
- The action broker rejects a goal with `NO_GOAL` when its `goal_id` is already in flight or queued, or when the goal table is full. Before, the federated loop that runs in production forwarded the goal anyway, so the earlier goal's feedback and result could reach the new client.
- Only the client that sent a goal can cancel it. A cancel from another client gets `NO_GOAL`.
- Service and action replies from a worker that was not given the request or goal are dropped, and so are late replies after `WORKER_DIED`. Before, the service broker and the federated action broker forwarded them to whatever client id the worker named.
- The service broker no longer keeps a per-client entry for every client identity it has seen. Service and action metrics keep at most 1024 names and forget the least recently seen idle ones, so calls to arbitrary names cannot grow broker memory.
- The action bus integration tests run against the production federated loop instead of the legacy single-broker loop.

## [3.5.0]

### Breaking

- Broker federation now requires Join. Upgrade the target first and enable its message federation port. Replace `--message-peer`, `--service-peer` and `--action-peer` with `--peer HOST:API_PORT` or the SDK `peers` list. The target must advertise `join` and a nonzero `messageFedPort`. Both one-sided and mutual configuration still work. Embedded Rust callers can use `apply_api_peers` in place of `apply_federation_opts`. Rebuild bindings together.

- The tank simulator and browser controls moved to [examples/tank_simulator](examples/tank_simulator/README.md). Remove `--no-tank`, the `demo-tank` feature and the corresponding SDK options. Run `just tank` separately. The demo now uses `/tank/*` and no longer needs the broker's session API. The console flags response now contains only `docsEnabled`.

- The Rust `robot-bus` crate is now a facade over two new crates: `robot-bus-core` (client SDK, WebSocket RPC client, discovery, bundled libzmq) and `robot-bus-broker` (broker, federation, WebSocket server, monitoring API, console, tank demo). Every existing path still resolves (`robot_bus::Node`, `robot_bus::RobotBusBroker`, `robot_bus::broker::...`), and `robot_bus_broker` / `rbus` still install from `robot-bus`. `robot-bus` no longer has Cargo features, so `default-features = false` and `features = [...]` selections on it stop building. Migrate client-only programs to `robot-bus-core`. Select a smaller broker with `robot-bus-broker` and its `ws`, `console-api`, `console`, and `demo-tank` features (see [Build profiles](docs/en/build-profiles.md)). The WebSocket RPC client is always compiled into `robot-bus-core`. The `broker` feature is gone because `robot-bus-broker` is the broker, and `demo-tank` now implies `console-api`. The embedded console assets move to `crates/robot-bus-broker/assets/console/`; run `just console` as before. The `rbus` and `robot_bus_broker` binaries always include the console, so building them needs those assets.
- `NodeOptions::console_url`, `Node::console_url()`, and the discovery announce field `console_url` are now `api_url`. The protobuf field number is still 10. TypeScript `WsNodeOptions.consoleUrl` is `apiUrl`; passing `null` still turns off topology registration. Readiness (`wait_for_service`, `wait_for_action_server`, and the TypeScript equivalents) no longer polls `GET /api/v1/services|actions`. It calls `/robot_bus/graph/lookup` and listens on `/robot_bus/graph/availability`. Topic-type registration replies with `TopicTypeRegisterResult` (`created`, `unchanged`, `conflict`, `replaced`).

### Changed

- The tank demo moved to `console/tank` inside the broker crate. `robot_bus::tank` and the root re-exports of its constants (`CMD_VEL_TOPIC`, `POSE_TOPIC`, ...) still work.
- Topology, topic types, topic demand, and worker readiness start with the broker. They no longer require `console.enabled` or the `console-api` feature. `--no-console` still publishes `/robot_bus/topic_demand`, so a lazy ROS 2 route stays lazy. It falls back to eager only when those topics stay silent. The console still serves `/api/v1/*` and the web UI from that same graph.

### Fixed

- A joinable broker now tracks topic subscriptions from startup. It previously used the plain proxy until the first peer connected, and that handoff dropped subscriptions already in place. User topics subscribed alongside `/robot_bus/*`, and `transient_local` state, then failed to cross a one-sided join.

## [3.4.2]

### Breaking

- Broker federation now requires Join. Upgrade the target first and enable its message federation port. Replace `--message-peer`, `--service-peer` and `--action-peer` with `--peer HOST:API_PORT` or the SDK `peers` list. The target must advertise `join` and a nonzero `messageFedPort`. Both one-sided and mutual configuration still work. Embedded Rust callers can use `apply_api_peers` in place of `apply_federation_opts`. Rebuild bindings together.

- The tank simulator and browser controls moved to [examples/tank_simulator](examples/tank_simulator/README.md). Remove `--no-tank`, the `demo-tank` feature and the corresponding SDK options. Run `just tank` separately. The demo now uses `/tank/*` and no longer needs the broker's session API. The console flags response now contains only `docsEnabled`.

- Removed the unused C ABI `robot_bus_ros2_available()` (it always returned 0) and the `robot-bus-cpp` Cargo feature `ros2`. The C++ bridge stays native rclcpp; check `robot_bus::ros2_available()`.

## [3.4.1]

### Breaking

- Broker federation now requires Join. Upgrade the target first and enable its message federation port. Replace `--message-peer`, `--service-peer` and `--action-peer` with `--peer HOST:API_PORT` or the SDK `peers` list. The target must advertise `join` and a nonzero `messageFedPort`. Both one-sided and mutual configuration still work. Embedded Rust callers can use `apply_api_peers` in place of `apply_federation_opts`. Rebuild bindings together.

- The tank simulator and browser controls moved to [examples/tank_simulator](examples/tank_simulator/README.md). Remove `--no-tank`, the `demo-tank` feature and the corresponding SDK options. Run `just tank` separately. The demo now uses `/tank/*` and no longer needs the broker's session API. The console flags response now contains only `docsEnabled`.

- ROS 2 bridge actions replace `.timeout()` with `.accept_timeout()` and `.result_timeout()`. Acceptance defaults to 30s and is one shared deadline for discovering the server and accepting the goal, in Rust, Python, and C++. The result timeout defaults to unlimited, so a goal such as Nav2 navigation is not cancelled at 30s. Set `.result_timeout(...)` to cap execution; on expiry the bridge cancels the goal. `ACTION_CALL_TIMEOUT` is now `ACTION_ACCEPT_TIMEOUT` (`kActionAcceptTimeoutSecs` in C++). `ActionWireContext.timeout` / `timeout_secs` is now `accept_timeout` and `result_timeout`.

### Changed

- A topic is removed from the console once it has no publisher, no subscriber, and no traffic for 30 seconds. It leaves both the rate table and the type registry. Bus-wide message and byte totals are unchanged. Service and action endpoints do not keep a topic. A restart is no longer required to drop a renamed or exited topic.
- A topic type is no longer kept forever. The first name still wins while one of its publishers is connected, and for 10 seconds after the first registration so two nodes starting together do not flip the type. After that, a later name replaces the kept type once those publishers are gone, and the conflict list is cleared. A publisher that appears with the new registration is part of the new claim. Subscribers alone do not pin the type. While an older publisher is still connected, a different name stays a conflict, as before.
- `TopicStats` field 13 is `status`: `active` (a publisher and recent traffic), `idle` (a publisher, traffic quiet), `no_publisher` (subscribers only), or `orphan` (no publisher or subscriber). The existing `idle` bool stays the traffic bit. `GET /api/v1/topics`, the `/robot_bus/topics` snapshot, `rbus`, and the web console all use this field. Older decoders ignore the new field.

### Fixed

- Bridged action goals longer than the accept budget are no longer aborted. C++ bus→ROS no longer applies that budget separately to the server wait, acceptance, and the result.
- On Jazzy, the `sensor_msgs/Range` mapper fills `variance` with the ROS default. The bus message has no variance field, and 0 means unknown. Humble has no such field and is unchanged.

## [3.4.0]

### Breaking

- Broker federation now requires Join. Upgrade the target first and enable its message federation port. Replace `--message-peer`, `--service-peer` and `--action-peer` with `--peer HOST:API_PORT` or the SDK `peers` list. The target must advertise `join` and a nonzero `messageFedPort`. Both one-sided and mutual configuration still work. Embedded Rust callers can use `apply_api_peers` in place of `apply_federation_opts`. Rebuild bindings together.

- The tank simulator and browser controls moved to [examples/tank_simulator](examples/tank_simulator/README.md). Remove `--no-tank`, the `demo-tank` feature and the corresponding SDK options. Run `just tank` separately. The demo now uses `/tank/*` and no longer needs the broker's session API. The console flags response now contains only `docsEnabled`.

- ROS 2 bridge (Rust, Python, C++): `TopicQos` is split into `RosQos` (ROS endpoints) and `BusQos` (bus endpoints, depth only). `.add()` no longer fails; `build()` validates every route and reports all problems together, including duplicate routes, a topic bridged in both directions, and a service or action served twice.
- Bridge service and action mappers are protobuf-typed: the bridge owns the byte encoding. Rust `TypedServiceMapper` / `TypedActionMapper` gain `BusReq` / `BusResp` and `BusGoal` / `BusFeedback` / `BusResultMsg`, Python mappers subclass `ServiceMapper` / `ActionMapper`, C++ mappers declare `using BusReq = ...`. The string-dispatching default `attach`, `lookup_topic_mapper*`, `dynamic_rpc`, `typed_rpc`, `spin`, `RefTopicMapper` and the Rust `DropStats` type are removed. `drop_stats()` sums per-route health.
- A ROS service call whose bus call fails sends no reply unless the mapper provides `error_response`, so the client times out instead of reading a default-valued response.
- Python `Ros2Bridge.__del__` is removed; use `with`, `shutdown()` or `run()`. Rust `bus_discover` takes `DiscoverOpts` and runs in `build()`.
- C++ `FibonacciActionMapper` and the `example_interfaces` dependency are behind the CMake option `ROBOT_BUS_ROS2_DEMO` (default `ON`).
- Migration: see [ROS 2 bridge migration](docs/en/ros2-bridge-migration.md).

### Added

- `.concurrency(n)` on bridged services and actions, with a bus client pool per route. Rust and C++ `run()`. `RosContextPolicy` in all three languages. Python `.topic()` route builder.
- Cross-language conformance scenarios and generated shared constants in `tests/ros2_bridge_conformance` (`just test-ros2-conformance`, `just gen-ros2-constants`).

### Fixed

- A bus array with the wrong length for a fixed-size ROS array is an error instead of being padded or truncated.
- The bridge no longer spins when the bus has nothing registered, a lazy bridge falls back to eager subscriptions without a console, and the Rust deadline wait blocks instead of polling.
- `bridge_id` is a hyphenated UUID v4 in Rust, Python and C++.

## [3.3.2]

### Changed

- The default transport of `Node::new`, `Node::with_context`, `NodeOptions::default()` and every language SDK is now `auto` (was `tcp`). When no transport is named, the node picks the fastest one that provably reaches the broker on its first discover: `inproc` when the broker runs in the node's own `Context`, `ipc` when the broker is on this host (verified by probing its service and action sockets for the advertised broker instance), otherwise `tcp`. Remote hosts, `--tcp-only` brokers, older brokers without an instance id, and any failed probe use `tcp`. The probe is bounded to 350 ms and runs in the background session thread; steady-state throughput is that of the chosen transport. The choice is made once per node; `Node::options().transport` then holds `inproc`, `ipc` or `tcp`, and the connection event reason reads `discover ok, transport=ipc`.
- WebSocket is never chosen automatically. Browser clients (TypeScript `index.browser`) stay WebSocket-only; native clients select `ws` explicitly (`Node::ws`, `transport="ws"`).
- Migration: on the same host, default nodes now use IPC or inproc instead of TCP, so tools that watch the TCP data ports see less traffic. Name `Node::tcp` / `NodeOptions::tcp()` / `transport="tcp"` to restore the previous behavior. Explicit `tcp`, `ipc`, `inproc` and `ws` are unchanged. Language bindings choose between `ipc` and `tcp` only, because `inproc` needs a shared `Context`.
- Topic type registration now uses the node's `Context`, so nodes using `inproc` register against an embedded broker instead of timing out.

### Added

- `NodeOptions::auto()`, `NodeOptions::auto_at(host)`, `Node::auto` and `Node::auto_at`.
- Discover returns `brokerInstance` (renamed from the unreleased `federationInstance`); service and action frontends answer a three-frame instance probe.

- `--peer auto+HOST:PORT` selects one broker federation transport for topics, services, and actions at startup: inproc with a shared ZeroMQ context, IPC after verifying all three peer sockets, or TCP as a fallback. The peer API address is still required. Plain `--peer` and `--peer ipc+` keep their existing behavior.

## [3.3.1]

### Changed

- `RobotBusBroker::start` now creates its private ZeroMQ context with up to four I/O threads so it can send large frames to multiple subscribers in parallel. In an IPC probe at 1080p and 30 fps with eight subscribers, p50 delivery to all subscribers fell from 13.3 ms to 6.9 ms when switching from one to four I/O threads. The standalone broker used three more threads and nine more file descriptors. Set `ROBOT_BUS_IO_THREADS=1` to restore the previous default, or use `Context::with_io_threads(n)` to configure a context passed to `start_with_context`.

## [3.3.0]

### Added

- `rbus discover` shows advertised Broker endpoints even when the Web console is disabled and HTTP discovery is available. All `rbus` queries support `--json` for scripts and `--timeout-ms` to override the default 3-second HTTP timeout.
- Topic type conflicts are warnings. The console keeps the first registered type, records later names, emits one `WARN` event per pair, and shows them as `conflictTypes` in the topics API and in `rbus`. Connections are not rejected. This check runs only while the console API is enabled.
- Rust typed publish, subscribe, service, and action accept any `WireMessage`. Protobuf messages still implement it. A custom codec can be used without changing the broker.

### Changed

- Robot Bus uses an internal Rust binding to the libzmq C API. Native builds statically link libzmq 4.3.5.
- Python depends on `protobuf>=5.29.3,<9`. Java uses `protobuf-java` 4.29.3 or newer. Generated Python and Java stubs come from protoc 29.3. The prebuilt C++ SDK, Rust, and TypeScript stay on protoc 35.1.
- A C++ source build regenerates message stubs with the protobuf it finds when that runtime does not match the pregenerated 35.1 headers (`ROBOT_BUS_GENERATE_MSGS=AUTO`). The compiler must be 3.15 or newer. Ubuntu 22.04's protobuf 3.12 is not supported for this path. Ubuntu 24.04's system protobuf is.
- When a multi-threaded executor cannot admit a topic callback, it waits for a worker to finish instead of polling every 1 ms. A 10 ms timeout remains as a fallback.
- The callback worker queue uses `crossbeam-channel`. A local comparison with 8 workers was about 22–30% faster than `Mutex<Receiver>` on five runs (one run was 14%).

### Breaking

- Broker federation now requires Join. Upgrade the target first and enable its message federation port. Replace `--message-peer`, `--service-peer` and `--action-peer` with `--peer HOST:API_PORT` or the SDK `peers` list. The target must advertise `join` and a nonzero `messageFedPort`. Both one-sided and mutual configuration still work. Embedded Rust callers can use `apply_api_peers` in place of `apply_federation_opts`. Rebuild bindings together.

- The tank simulator and browser controls moved to [examples/tank_simulator](examples/tank_simulator/README.md). Remove `--no-tank`, the `demo-tank` feature and the corresponding SDK options. Run `just tank` separately. The demo now uses `/tank/*` and no longer needs the broker's session API. The console flags response now contains only `docsEnabled`.

- `BusError::Zmq` now carries `robot_bus::ZmqError`. Replace `zmq::Error::EAGAIN` with `robot_bus::ZmqError::EAGAIN` in matches. Use `raw_code()` for the libzmq error code. For `Context::clone_zmq()`, low-level transport helpers, and socket options, use the context and socket types under `robot_bus::zmq_helpers`.
- Android links `protobuf-javalite` instead of `protobuf-java`, and its generated messages are lite. Code that used descriptors, JSON conversion, or other full-runtime APIs on those classes needs to change. The Java (non-Android) SDK still uses the full runtime.

## [3.2.1]

### Fixed

- ZeroMQ subscriptions at `qos_depth=1` no longer silently lose subscription commands when registering multiple topics on a node. Subscription depth still sets the shared receive high-water mark; it no longer limits the outbound control queue.

## [3.2.0]

## [3.1.0]

### Breaking

- Broker federation now requires Join. Upgrade the target first and enable its message federation port. Replace `--message-peer`, `--service-peer` and `--action-peer` with `--peer HOST:API_PORT` or the SDK `peers` list. The target must advertise `join` and a nonzero `messageFedPort`. Both one-sided and mutual configuration still work. Embedded Rust callers can use `apply_api_peers` in place of `apply_federation_opts`. Rebuild bindings together.

- The tank simulator and browser controls moved to [examples/tank_simulator](examples/tank_simulator/README.md). Remove `--no-tank`, the `demo-tank` feature and the corresponding SDK options. Run `just tank` separately. The demo now uses `/tank/*` and no longer needs the broker's session API. The console flags response now contains only `docsEnabled`.

- HTTP discovery now returns six numeric TCP data ports instead of endpoint strings or API URLs. Clients and `--peer` reuse the host they contacted. Only an explicit `--advertise-host` adds a TCP host override. WebSocket discovery reuses the requested API URL. Upgrade brokers and discovery clients together.

### Changed

- `robot-bus-ros2` no longer needs `example_interfaces` by default. The `FibonacciActionMapper`, the `ros2_bridge_builtin` and `ros2_bridge_custom_add_two_ints` examples, and the AddTwoInts service test now sit behind a new `demo` feature. `example_interfaces` is not part of `ros_core` or `ros_base`, so a default build now only needs interface packages those variants already ship. To run the demos, install `ros-<distro>-example-interfaces` (with its Rust bindings) and build with `--features demo`.

## [3.0.0] - 2026-11-23

### Breaking

- Broker federation now requires Join. Upgrade the target first and enable its message federation port. Replace `--message-peer`, `--service-peer` and `--action-peer` with `--peer HOST:API_PORT` or the SDK `peers` list. The target must advertise `join` and a nonzero `messageFedPort`. Both one-sided and mutual configuration still work. Embedded Rust callers can use `apply_api_peers` in place of `apply_federation_opts`. Rebuild bindings together.

- The tank simulator and browser controls moved to [examples/tank_simulator](examples/tank_simulator/README.md). Remove `--no-tank`, the `demo-tank` feature and the corresponding SDK options. Run `just tank` separately. The demo now uses `/tank/*` and no longer needs the broker's session API. The console flags response now contains only `docsEnabled`.

- The Rust crate is now a workspace. `robot-bus` stays the one crate users install: it holds the client SDK (Node, executors, topic / service / action, discovery) and the broker, WebSocket server, console, tank demo, and `rbus` CLI. `robot-bus-msgs` holds the generated messages and is re-exported by `robot-bus`. `robot-bus-ros2` is the ROS 2 bridge and is not published.
- `robot_bus::ros2_bridge` moved to the separate `robot-bus-ros2` crate. Programs that use the bridge depend on `robot-bus-ros2`. Other Rust code keeps its imports, including `robot_bus::RobotBusBroker`.
- `robot-bus` has a new `broker` feature for the broker, federation, and the `robot_bus_broker` / `rbus` binaries. `ws`, `console-api`, and `demo-tank` imply it. The default set `full` is unchanged (`broker`, `ws`, `console`, `demo-tank`). Client-only programs can use `default-features = false` to leave out the broker and its dependencies (`clap`, `axum`, `rust-embed`).
- Low-level modules (`message_bus`, `service_bus`, `action_bus`, `transports`, `wire`) stay public but are `#[doc(hidden)]`.

### Changed

- Splitting the crates does not change the Protobuf runtime range for Python, C++, Java, or Android.
- The Android AAR (`org.indunet:robot-bus-android`) now compiles the Java SDK sources instead of keeping a second Kotlin copy. `RobotBusAndroid.init` is unchanged: call it before `Node` or `Broker`, and an in-process broker still puts IPC sockets under the app cache directory. Do not depend on `org.indunet:robot-bus` and `org.indunet:robot-bus-android` in the same app; the classes would be duplicated.
- Kotlin code on Android can no longer pass named arguments to `BrokerOptions`, `NodeOptions`, or `DiscoverOpts`, and cannot use named arguments on the Java methods (for example `createPublisher(topic, qosDepth = 5)`). Use `brokerOptions`, `nodeOptions`, and `discoverOpts` when you want default arguments. Pass other arguments by position, or pick an overload.

## [2.4.3] - 2026-11-21

### Fixed

- The prebuilt C++ SDK includes the libraries and tools referenced by Protobuf's CMake package, so a standalone CMake project can configure and link after fetching the archive.
- Linux ROS 2 Humble and Jazzy SDKs link the bridge to the bundled robot-bus library by name and use the system ROS 2 libraries. FetchContent supports CMake 3.22, the version shipped with Ubuntu 22.04.
- The release workflow builds and runs a FetchContent consumer against each Linux core and ROS 2 SDK before uploading it.

## [2.4.2] - 2026-11-21

### Added

- C++ releases now include a prebuilt SDK archive alongside the existing installers. CMake `FetchContent` downloads `robot-bus-sdk_<version>_<platform>_<arch>.tar.gz` (Windows: `.zip`) and links it from the build directory. The archive bundles Protobuf 35.1 and, on Linux, libzmq. Linux ROS 2 Humble and Jazzy archives are published separately. `FetchRobotBus.cmake` selects the archive for the current platform. See the C++ API guide.

## [2.4.1] - 2026-11-20

### Added

- Brokers on the same host can now federate over IPC. Use `--peer ipc+HOST:PORT` to fetch the peer's discover data over HTTP and link through its `ipc://` sockets. `--message-peer`, `--service-peer`, and `--action-peer` also accept explicit `ipc://` endpoints. If the peer was started with `--tcp-only`, or its socket files are not visible from this host (for example, from another container), startup fails with an explanation instead of silently failing to connect.
- The new `--ipc-dir DIR` option (`DiscoveryConfig::ipc_dir` in Rust) pins a broker's IPC socket directory. By default, each start creates a new temporary directory. Topic federation requires each broker to peer the other. The broker that starts second therefore needs a fixed directory, so that the first broker can name its sockets in its `*-peer` flags. Use one directory per broker.

### Fixed

- WebSocket service calls and action goals no longer take about 44 ms each. Neither the broker's HTTP/WebSocket server nor the Rust WebSocket client set `TCP_NODELAY`, so each small frame waited on Nagle's algorithm and the peer's delayed ACK. Both ends now disable Nagle; the console HTTP server does too. On the single-host benchmark, the median WebSocket service call dropped from about 44 ms to 0.15 ms and the action from about 44 ms to 0.32 ms. The performance reports now carry these figures.
- A Rust WebSocket node now dispatches a subscribed message as soon as it arrives. `spin` used to sleep 5 ms between checks of the inbox, which added up to 5 ms (about 4.5 ms median) to every delivery. It now blocks until a message arrives, and `ShutdownHandle::shutdown` interrupts the wait, so stopping no longer waits out the poll timeout. Median WebSocket Subscribe latency dropped from about 4.6 ms to 0.2 ms.
- Known trade-off: the highest 64 B WebSocket Subscribe rate that is delivered without loss fell from about 233,000 to about 132,000 messages/s. With Nagle off, the server's per-frame write and flush sends each frame as its own TCP segment. A control build with only `TCP_NODELAY` shows the same ceiling. Batching frames per flush on the server would recover it and is not done yet.
- Creating a publisher, subscription, service, or action no longer waits on the console topology RPC. With the console disabled, or when the endpoint is `inproc` and the client cannot share the broker context, that call used to block until its 2 second timeout. Register and unregister now run in the background on the node's own ZeroMQ context. The native TypeScript in-process tests were hitting their own deadlines because of this wait.

## [2.4.0] - 2026-11-20

### Breaking Changes

- In Rust, `TypedServiceMapper::error_response` now returns `Option<Response>` and defaults to `None`, which suppresses the reply. Wrap the return value of an existing custom implementation in `Some(...)`. The built-in `Trigger` and `SetBool` mappers have been updated.
- In C++, the mapper base class's `error_response` method now returns `std::optional<Response>` and defaults to `std::nullopt`, which suppresses the reply. Derived mapper implementations can still return a `Response` directly.
- Rust, C++, and Python now handle failed ROS-to-bus service calls (`.from_ros → .to_bus`) the same way. Previously, a custom service without `error_response` could return default values such as `sum=0`, which made a failed call look successful. The bridge now sends the mapper's error response when provided. The built-in `Trigger` and `SetBool` mappers return `success=False` and include the reason. Without an error response, the ROS client times out. If a client expects a reply on failure, handle the timeout or implement `error_response` in the mapper.

### Added

- Python's `Ros2Bridge` now provides `run()`, which blocks, handles Ctrl+C and SIGTERM, and always cleans up on exit. It also provides a repeatable `shutdown()` that closes the internal bus node, a `close()` alias, and support for `with bridge:`. The examples and documentation now use `bridge.run()` in place of `spin()` with manual cleanup.
- Python bridge routes now accept either a mapper object or a type name, as in `.mapper("std_srvs/srv/Trigger")`. The bridge can also infer a type name from the ROS interface name.
- Python's `register_mapper(type_name, mapper)`, available from `robot_bus.ros2_bridge`, lets you register a custom mapper under a type name and reference it by string. Call it directly or use it as a decorator. Misspelled type names prompt suggestions for similar names.
- When a ROS-to-bus service call fails, the bridge logs a rate-limited message with the service name and failure reason. It logs `WARN` when it sends an `error_response` and `ERROR` when it leaves the call unanswered. The `ERROR` message suggests implementing `error_response`. The console failure count increments in both cases.
- Added the C++ `ros2_bridge_service_failure` integration test to verify service failure behavior against `rclcpp`. It builds when tests and `-DROBOT_BUS_ROS2=ON` are enabled.

### Fixed

- Python no longer prints a traceback for `ROS executor failed` when Ctrl+C is pressed or the ROS context shuts down.
- Python's `spin_once` now handles an empty route table without raising `nothing registered` and sleeps when idle to avoid busy-waiting.
- Fixed a crash in `examples/ros2_bridge/python/custom_add_two_ints.py` when spinning with no routes registered.
- Generic RPC warnings could consume the rate limit and suppress service-specific failure logs. In Rust, C++, and Python, `rpc_finish` now accepts a `log` flag so the bridge can suppress the generic warning when it logs the failure itself.

### Changed

- The Rust ROS 2 bridge now uses `rclrs` 0.8, `ros-env` 0.3, and `rosidl_runtime_rs` 0.7. On Jazzy, the `Range` mapper uses the ROS default for variance, since the bus message has no variance field.

### Testing

- Python tests cover the bridge lifecycle, context manager, `run()` exit, executor errors, idle spinning, type names, string mapper references, the mapper registry, unanswered service failures, `error_response` replies, and log rate limiting. The tests ran against ROS 2 in a Jazzy container.
- Two new Rust cases in `tests/ros2_bridge_service_smoke.rs` cover service failures with and without `error_response`. The tests ran against ROS 2 in a Humble container and confirmed that the old behavior, which returned `sum=0`, fails the regression check.
- The C++ `ros2_bridge_service_failure` test ran against ROS 2 in a Humble container and confirmed that the old behavior, which returned `sum=0`, fails the regression check.

### Known Limitations

- Rust service callbacks return a response through `rclrs`. To leave a call unanswered, the bridge keeps its response future pending until shutdown. Each unanswered call leaves one pending future. Implement `error_response` for services that fail frequently.
