# 按需构建

Rust 工作区拆成三个 crate，都建立在 `robot-bus-msgs`（protobuf 消息）之上：

| Crate | 内容 |
| --- | --- |
| `robot-bus-core` | 客户端 SDK：`Node`、executor、topic / service / action 客户端、WebSocket RPC 客户端、发现，以及 ZeroMQ 传输层。内置 libzmq。 |
| `robot-bus-broker` | `RobotBusBroker`、联邦、WebSocket RPC 服务端、监控 API、内嵌控制台和 tank 演示。可选部分由 feature 选择。 |
| `robot-bus` | 门面。用原有路径（`robot_bus::Node`、`robot_bus::RobotBusBroker` 等）重新导出上面两个 crate 的全部内容，并提供 `robot_bus_broker` 和 `rbus` 可执行文件。它没有 feature：装上它就是全部功能。 |

大多数程序只需写 `robot-bus = "3.5.0"`。只创建 `Node`、不托管 broker 的程序可以改为依赖 `robot-bus-core`，这样不会引入 broker 和网页控制台。

## Broker 的 feature

`robot-bus-broker` 的 feature 是叠加关系。要构建精简版本，必须加 `--no-default-features`；只加 feature 不会移除默认功能。`robot-bus` 门面始终启用默认功能。

| 构建版本 | Cargo 参数（`-p robot-bus-broker`） | 包含内容 |
| --- | --- | --- |
| Broker | `--no-default-features` | `RobotBusBroker` 和联邦 |
| WebSocket 通信 | `--no-default-features --features ws` | Broker + WebSocket RPC 服务端 |
| 监控 API | `--no-default-features --features ws,console-api` | WebSocket 通信 + 监控 REST API 和总线控制服务 |
| 内嵌控制台 | `--no-default-features --features ws,console` | 监控 + 内嵌网页，不含坦克仿真 |
| 完整版（默认） | 不加参数 | WebSocket 通信 + 控制台 + 坦克演示 |

`console-api` 也可独立使用，不启用 `ws` 时通过 `ConsoleBrokerConfig.listen` 提供 HTTP 监控。`console` 自动启用 `console-api`，并嵌入 `crates/robot-bus-broker/assets/console`；`demo-tank` 自动启用 `console-api`，并包含 Rust 坦克仿真代码。不带 `demo-tank` 时，界面隐藏坦克入口，申请会话返回 403，即使运行配置显式打开坦克也不会启动。启用 `console` 时，共用网页资源仍包含坦克视图代码。

从源码构建，先运行 `just gen-rust` 生成 protobuf 文件。带 `console` feature 的构建（包括 `robot-bus` 和 `robot_bus_broker` 可执行文件）需要 `just console`（Node/npm/pnpm 及 TypeScript 代码生成）。`robot-bus-core` 和不带 `console` 的 `robot-bus-broker` 无需网页资源或前端构建工具。Cargo 使用原生 C/C++ 工具链编译并静态链接随构建提供的 libzmq 源码。已发布的 Rust 包包含生成文件。

快捷命令：`just build-sdk`、`just build-ws`、`just build-monitoring`、`just build-full`。均为 release 构建：前三个构建库（`robot-bus-core`，以及带 `ws` 或 `ws,console-api` 的 `robot-bus-broker`），`build-full` 构建 `robot_bus_broker` 可执行文件。

精简 Rust 依赖示例：

```toml
# 全部功能：SDK + broker + WebSocket + 控制台 + tank 演示
robot-bus = "3.5.0"
# 只用客户端 SDK
# robot-bus-core = "3.5.0"
# Broker 库，不含控制台和 tank 演示
# robot-bus-broker = { version = "3.5.0", default-features = false, features = ["ws"] }
```

官方 Python、Node、C++/Java/Android 发行包继续保留完整功能。运行参数 `--no-console`、`--no-tank` 用于关闭行为，编译 feature 用于移除组件。
