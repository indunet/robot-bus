# Build profiles

The Rust workspace is split into three crates that build on `robot-bus-msgs` (protobuf messages):

| Crate | Contents |
| --- | --- |
| `robot-bus-core` | Client SDK: `Node`, executors, topic / service / action clients, the WebSocket RPC client, discovery, and the ZeroMQ transport layer. Bundles libzmq. |
| `robot-bus-broker` | `RobotBusBroker`, federation, the WebSocket RPC server, the monitoring API, the embedded console, and the tank demo. Features select the optional parts. |
| `robot-bus` | Facade. Re-exports everything from the two crates above under the original paths (`robot_bus::Node`, `robot_bus::RobotBusBroker`, ...) and ships the `robot_bus_broker` and `rbus` binaries. It has no features: installing it gives you everything. |

Most programs only need `robot-bus = "3.5.0"`. Programs that only create `Node`s and never host a broker can depend on `robot-bus-core` instead, which pulls in neither the broker nor the web console.

## Broker features

`robot-bus-broker` features are additive. Use `--no-default-features` to select a smaller build; adding features alone does not remove the default bundle. The `robot-bus` facade always enables the defaults.

| Build | Cargo selection (`-p robot-bus-broker`) | Includes |
| --- | --- | --- |
| Broker | `--no-default-features` | `RobotBusBroker` and federation |
| WebSocket communication | `--no-default-features --features ws` | Broker + WebSocket RPC server |
| Monitoring API | `--no-default-features --features ws,console-api` | WebSocket communication + monitoring REST API and bus control plane |
| Embedded console | `--no-default-features --features ws,console` | Monitoring + embedded web UI, without tank simulation |
| Full (default) | no feature flags | WebSocket communication + console + tank demo |

`console-api` also works without `ws`, serving HTTP monitoring on `ConsoleBrokerConfig.listen`. `console` enables `console-api` and embeds `crates/robot-bus-broker/assets/console`; `demo-tank` enables `console-api` and includes the Rust tank simulation code. Without `demo-tank`, the UI hides the tank entry and session acquisition returns 403, even if the runtime flag is true. Shared console assets still contain the tank view code when `console` is enabled.

From a source checkout, run `just gen-rust` once to generate protobuf stubs. Builds with the `console` feature, which includes `robot-bus` and the `robot_bus_broker` binary, require `just console` (Node/npm/pnpm and TypeScript code generation). `robot-bus-core` and `robot-bus-broker` without `console` need no web assets or frontend build tools. Cargo builds and statically links the bundled libzmq source using a native C/C++ toolchain. Published Rust packages include generated stubs.

Convenience commands: `just build-sdk`, `just build-ws`, `just build-monitoring`, and `just build-full`. These produce release builds: the first three build libraries (`robot-bus-core`, and `robot-bus-broker` with `ws` or `ws,console-api`), and `build-full` builds the `robot_bus_broker` binary.

For a small Rust dependency:

```toml
# Everything: SDK + broker + WebSocket + console + tank demo
robot-bus = "3.5.0"
# Client SDK only
# robot-bus-core = "3.5.0"
# Broker library without the console or tank demo
# robot-bus-broker = { version = "3.5.0", default-features = false, features = ["ws"] }
```

Official Python, Node, C++/Java/Android distributions retain the full bundle. Runtime `--no-console` and `--no-tank` flags disable behavior; compile-time features remove components from the build.
