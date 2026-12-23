[English](../en/architecture.md) | 中文

# 架构

Robot Bus 通过 ROS 2 风格的 Node API 提供话题、服务和 Action。各语言 SDK 共用 Protobuf 消息定义，Broker 负责跨语言转发载荷。如需接入已有的 ROS 2 通信图，可选用 [ROS 2 桥接](#ros-2-桥接)。

## 系统概览

![原生节点通过 ZeroMQ 接入 Broker，浏览器 SDK 走 WebSocket，运维人员通过 HTTP 打开控制台](../images/architecture-overview-zh.svg)

- 原生 SDK 通过 ZeroMQ 收发业务消息。使用 TCP 时，节点通过 `GET /api/v1/discover` 获取通信端口，默认沿用访问发现接口时使用的主机地址，也可由 Broker 指定通信地址。
- [TypeScript 浏览器 SDK](typescript-api.md#浏览器websocket-rpc) 通过 `/ws-rpc` 发布和订阅话题、调用服务、发送 Action 目标。服务和 Action 的服务端运行在原生 ZeroMQ 节点上。
- [Web 控制台](../../README-zh.md#2-web控制台)用于查看运行状态。控制台页面 `/`、HTTP 发现接口和 WebSocket RPC 共用 Broker 的 HTTP 监听端口，默认为 `15560`。

## Broker 与传输方式

![话题、服务和 Action 经过 Broker 的原生套接字路径](../images/architecture-broker-zh.svg)

Broker 可以在应用内启动，也可以作为独立进程运行。话题用 XSUB/XPUB 代理分发，服务按服务名分派请求并关联响应，Action 按目标跟踪反馈、结果和取消请求。Broker 根据名称和协议元数据路由，Protobuf 载荷原样传递。传输选择和端口配置见[部署与排障](deployment.md)。

不指定传输的节点使用 `auto`：discover 后，Broker 与节点共用 ZeroMQ `Context` 时用 inproc；Broker 在同一主机，且其 service 与 action socket 能就公布的 `brokerInstance` 应答探测时用 IPC；其余用 TCP。浏览器始终使用 WebSocket，原生代码不会自动回退到它。见[默认传输](rust-api.md#默认传输auto)。

原生订阅在收包与用户回调之间维护独立的 KeepLast 队列。状态话题由发布者保存当前样本，Broker 沿同一套 Topic 路由转发针对晚加入者的补发请求和响应。见 [Topic QoS 与状态保留](rust-api.md#高水位hwm与-qos)。

## 节点模型

![Node 的连接配置、实体注册与回调执行](../images/architecture-node-zh.svg)

仅创建 `Node` 时还未建立连接。可以显式发现 Broker，或用 `wait_for_broker` 等待就绪。注册发布者、订阅、服务端等实体后，用 `spin()` 或 SDK 支持的后台 `start()` 执行回调。同一进程内走 inproc 时，Broker 和节点共用 ZeroMQ `Context`。

## Broker 联邦

![Broker B 先通过 HTTP 发现 Broker A，再用 ZeroMQ 双向转发话题、服务和 Action](../images/architecture-federation-zh.svg)

两个 Broker 都使用当前版本时，先启动 A，再在启动 B 时传入 `--peer A:15560`。A 在发现响应中返回 `federation: ["join", "rbf2"]` 和 `messageFedPort`，B 使用公布的端点加入 A。只需在 B 上配置，业务流量就可以双向转发，客户端仍连接各自的 Broker。话题联邦会交换订阅需求，保留的 `/robot_bus` 话题仍留在本地。

客户端向本地 Broker 查询服务和 Action 的就绪状态。只要还有本地 worker 或可用的远端路由，查询就会返回就绪。负责拓扑注册、注销、话题类型注册和就绪查询的四个内置服务只在本地运行。

Broker 之间可以连成环，例如 A→B、B→C、C→A。此时话题消息会经多条路径到达同一个 Broker：第一个转发它的 Broker 会给消息打上戳记，其他 Broker 丢弃已处理过的副本，订阅者只收到一份。服务调用和 Action 目标只会路由到一个 worker，只执行一次。对端只有在自己的某个订阅过滤器按节点规则选中该话题时才会收到它：精确名称，或以 `/` 结尾的命名空间。过滤器不是原始前缀。

`--peer auto+A:15560` 仍需提供对端 HTTP API 地址，不会扫描局域网。启动时，话题、服务和 Action 整组选择一种传输：仅嵌入式 Broker 共享同一个 ZeroMQ `Context` 时优先用 inproc；否则三路 IPC 套接字都验证为该对端实例时用 IPC；其余情况走 TCP。Rust 嵌入式启动可将 API 地址加入 `RobotBusConfig::auto_peers`。运行中不会重新选传输；如果对端重启后端点变了，重启发起连接的 Broker 可重新选择。

不带前缀的 `--peer A:15560` 固定走 TCP；`--peer ipc+A:15560` 强制走 IPC，不回退。对端必须同时声明 `join` 和 `rbf2` 能力并提供非零的 `messageFedPort`。`rbf2` 是联邦协议版本，版本不同的对端会被拒绝，因此所有互联的 Broker 要使用同一版 robot-bus，并开启联邦端口。双方都配置时，每条总线仍只使用一条有效链路。TCP 话题链路包含两条连接：载荷达到 16 KiB 的话题会改走第二条，避免大消息堵住小消息。IPC 和 inproc 链路只用一条。显式端点和固定 IPC 目录见 [Broker 启动选项](rust-api.md#broker启动)。

## 载荷编码

Protobuf 是各 SDK 的默认编码，不是线协议的一部分。Broker 原样转发载荷，不解析内容。不带消息类型的发布者，或使用 raw bytes 接口的发布者，可以发送任何编码。同一话题的订阅方需要自己约定编码。

带类型的发布者向本地 Broker 登记 Protobuf 全名。本地发布者仍在使用某个类型时，其他类型的登记会被记为冲突。控制台和 `rbus topic` 通过话题 API 的 `conflictTypes` 显示冲突。

联邦复用已有连接，通过 `TYPES` 控制帧按订阅同步类型名。订阅变化、类型更新和重连会触发同步。订阅需求消失或链路失效后，Broker 会移除对应的远端记录。本地登记优先，远端同名话题的不同类型会列为冲突。链路上的每台 Broker 都需要支持这项功能。消息帧保持原样，联邦不分发 `.proto` 文件或描述符。自定义类型仍需由应用提供定义。

Android lite 消息没有 descriptor；生成的类去掉 `org.indunet.robot.bus.` 前缀后登记，这就是 protobuf 全名。不在这个包里的自定义 lite 类型不会登记。

## ROS 2 桥接

![桥接进程通过 Bus Node、类型映射器和原生 ROS 客户端连接 Robot Bus 与 ROS 2](../images/architecture-ros2-bridge-zh.svg)

桥接可运行在 Python、Rust 或 C++ 应用中，在 Robot Bus 的 Protobuf 消息与 Humble 或 Jazzy 通信图的 ROS 2 类型之间转换。每条路由都要为话题数据、服务请求或 Action 目标选择一个方向。服务响应以及 Action 的反馈和结果沿反方向返回调用端。映射器和示例见 [ROS 2 桥接指南](ros2-bridge.md)。
