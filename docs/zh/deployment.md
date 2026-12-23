[English](../en/deployment.md) | 中文

# 部署与排障

先完成 [README 的三个上手示例](../../README-zh.md#1-快速开始)，再按部署方式配置连接。

## 选择进程与传输

| 场景 | 建议 | 要点 |
| --- | --- | --- |
| 一个应用管理总线生命周期 | 内嵌 `RobotBusBroker.start()` | broker 必须活到所有业务节点停止之后；不要在每个节点进程里都启动一个 broker |
| 多进程联调或独立守护进程 | 一个独立 broker，其他进程连接它 | 由服务管理器负责启动、退出和日志；应用等待 broker 就绪 |
| 跨进程/跨机器原生 SDK | TCP + HTTP discover | 默认 ZMQ 数据端口由系统动态分配，不能只开放 HTTP 端口 |
| 同进程通信 | inproc + 共享 `Context` | broker 与节点必须共享同一 Context；不同进程不能用 inproc |
| 浏览器或单一入口的客户端 | WS `/ws-rpc` | 与 HTTP 共用端口；能调用 service/action，不能注册服务端 |

内嵌 broker 的生命周期示例（安装 Python 包后可直接运行；它不发送业务消息）：

```python
import robot_bus

ctx = robot_bus.Context()
with robot_bus.RobotBusBroker.start(context=ctx, api_listen="127.0.0.1:0"):
    node = robot_bus.Node.inproc_with_context(ctx, "application")
    try:
        # 在这里创建 publisher/subscription/service/action，再启动回调循环。
        node.start()
        print("broker and node started")
    finally:
        node.shutdown()
        node.stop()
        node.wait()
# 离开 with 后 broker 停止；实际应用应在 with 内等待业务结束。
```

## 单机启动与检查

```bash
python -m robot_bus.broker --api-listen 127.0.0.1:15560 --tcp-only
```

另一个终端运行：

```bash
curl --fail http://127.0.0.1:15560/api/v1/discover
```

应返回 JSON，其中包含 broker 宣告的连接信息。浏览器访问 `http://127.0.0.1:15560` 应显示控制台。HTTP 正常仅证明 API 可达，原生 TCP 节点还需要连通返回的数据端点。`0.0.0.0` 用来监听所有网卡，不应填成客户端目标地址。

默认共享 API 端口是 `15560`。如果请求的端口已被占用，broker 会逐个尝试接下来的最多 32 个端口；`:0` 则直接由操作系统分配。WebSocket、HTTP 发现和控制台共用最终的端口。客户端与容器端口映射应使用启动日志或 SDK `api_listen` 给出的实际端口，不会自动扫描。

在 Python、Node.js 和 C 接口中，建议用 `api_listen`（Node.js 为 `apiListen`）设置共享地址。若只传 `console_listen` / `consoleListen`，它会启用控制台并设置同一个监听地址。两个地址都传时，API 地址优先。命令行的 `--api-listen`、`--listen` 和 `--console-listen` 则按出现顺序生效，最后一个地址优先。

### 用 `rbus` 在终端排障

在源码仓库准备好 [Rust 构建环境](../../CONTRIBUTING.md#python-and-rust-setup)后，可用 `cargo install --path crates/robot-bus --bin rbus` 安装命令行工具。

```bash
rbus --url 192.168.1.20:15560 discover
rbus status --json
rbus peer list
rbus topic list
rbus topic echo /examples/imu --once
rbus topic echo /g1/joint_states --once --json
rbus topic hz /g1/joint_states --once
```

在客户端机器运行 `discover`，查看 Broker 公布的 TCP 主机和端口。把示例地址换成实际的 Broker API 地址。使用 `--no-console` 启动时，只要保留 HTTP 发现接口就能查询。查询成功确认 HTTP 入口可达，公布的 TCP 数据端口仍需在客户端机器上另行验证。

`status`、`peer list`、`topic list`、`topic info`、`service list` 和 `action list` 依赖监控 API。所有命令都支持 `--json`。`--url` 优先于 `ROBOT_BUS_BROKER_URL`，默认地址是 `http://127.0.0.1:15560`。

- `peer list` 查询 `GET /api/v1/peers`，显示本地 Broker 和直连的 Topic 联邦链路。发起端（`out`）根据 HELLO/WELCOME 心跳估算 RTT。TCP 链路的心跳与小消息共用一条连接，因此 RTT 不反映图像等大消息的积压。接收端（`in`）无法确认的传输和 RTT 显示为 `-`。链路状态受心跳超时影响，Service 和 Action 的可用性需单独检查。
- `topic list` 依次显示话题、类型、最近一条消息的源 Broker（`lastSource`）、Broker 统计频率和可能的类型冲突。`topic info` 也显示最近来源。联邦按需转发，尚无订阅时远端话题可能不会出现在列表中。Broker 刚开始采样时频率可能为零，终端对尚未见过消息或仍活跃但速率为零的话题显示 `-`。用 `topic hz` 查看本机实际接收频率。
- `topic echo` 和 `topic hz` 通过发现接口获取 TCP XPUB 端口，按完整名称订阅实时消息，关闭监控时仍可用。`echo` 订阅后从本机监控 API 查询类型，自动解码本地和联邦的内置 Protobuf 消息。持续输出时最多每秒刷新一次类型。接收端关闭监控或链路中有旧版 Broker 时，可加 `--type sensor_msgs.msg.v1.JointState`。类型未知或使用 `--raw` 时显示十六进制。遇到冲突须指定 `--type` 或 `--raw`。
- `hz` 用本机连续收到的消息间隔测量频率，每次统计至少 1 秒、至少两条消息。加 `--once` 后，`echo` 打印一条消息，`hz` 打印一轮测量，随后退出。默认持续输出，`--json` 每行一个对象。每次 HTTP 请求和等待下一条匹配消息的超时默认均为 3 秒，可用 `--timeout-ms` 调整。

## 多机与固定端口

以下以 broker 的可达地址 `10.0.0.2` 为例；替换成实际地址。端口是本例显式配置，不是 broker 默认值。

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

| 本例端口 | 用途 | 需要连接的参与者 |
| --- | --- | --- |
| 15560 | HTTP discover、控制台、WS | 所有发现客户端及 WS 客户端 |
| 15580 / 15581 | Topic XSUB / XPUB | 原生发布端 / 订阅端 |
| 15662 / 15663 | Service frontend / backend | 原生调用端 / 服务端 |
| 15664 / 15665 | Action frontend / backend | 原生调用端 / 服务端 |

原生客户端沿用访问 `/discover` 的 IP 或域名，从响应中取六个数字数据端口。使用 `--peer` 的 Broker 要求对端同时声明 `join` 和 `rbf2` 能力并提供非零的 `messageFedPort`。broker 默认不推断也不返回主机地址。排查时请从客户端检查**入口主机加数据端口**是否可达。broker 与使用发现功能的客户端要一起升级；旧版端点字符串格式不再受支持。

指定 `--broker-id` 时请避开英文逗号。联邦路由用英文逗号分隔经过的 Broker ID。省略该参数时会自动生成 UUID。

JSON 端口字段为 `messageXsubPort`、`messageXpubPort`、`serviceFrontendPort`、`serviceBackendPort`、`actionFrontendPort` 和 `actionBackendPort`。

如果 HTTP 入口和原生 TCP 入口不是同一个主机（例如反向代理、NAT 或指定网卡绑定），使用 `--advertise-host HOST`，响应才包含用于 TCP 的 `advertiseHost`。它不限制监听网卡，也不创建端口映射；NAT 或容器发布端口须与响应里的数据端口匹配。

Python 原生节点：

```python
import robot_bus
node = robot_bus.Node.discover(
    "remote", transport="tcp", api_url="http://10.0.0.2:15560",
)
```

WS 客户端使用 `robot_bus.Node.ws_at("remote", "http://10.0.0.2:15560")`。HTTPS 页面应使用提供 TLS 终止和 WebSocket upgrade 的 `wss://` 入口。部署时用网络访问控制限制总线与控制接口，按需要在代理处认证；CORS 不是身份认证。`--no-console` 关闭控制台组件，不会关闭 WS/discover，也不能充当访问控制。

## 就绪、回调和退出

- `Node(...)` 构造成功不代表已连接；调用 `wait_for_broker(timeout=5.0)` 或使用显式 `Node.discover(...)`。
- 创建 subscription/server 后必须运行 `spin()`、`spin_once()` 或原生 Node 的 `start()`，否则业务回调不会执行。Python Node 不应移交到另一个 Python 线程；后台执行用 `start()`。
- Service/action 先等待 `wait_for_service` / `wait_for_action_server`，再调用。等待辅助方法依赖 broker 的监控信息，属于尽力检查；精简构建中需注意监控能力是否存在。
- 同一线程阻塞等待结果前，服务端必须已在后台或另一个进程运行。`spin()` 放在 `call()` / `result()` 之后不会解决等待问题。
- 退出时停止节点并等待后台执行结束，再退出 broker 上下文。已经运行的用户回调不会被强制杀死，业务回调应能合作退出。
- broker 重启后可重连，但进行中的 RPC 不会自动恢复。超时不等于操作被撤销；重试有副作用的操作前，先设计幂等键或结果查询。

## 按现象排查

| 现象 | 先检查 | 下一步 |
| --- | --- | --- |
| API 不在 15560 | 启动日志中的实际端口 | 用实际端口连接；确认已有 broker 后再决定是否复用 |
| 控制台能打开，原生节点连不上 | discover 入口和数据端口、显式宣告地址、端口映射 | 开放相应 TCP 端口；仅在数据主机与入口不同时设置 `--advertise-host` |
| Topic 无输出 | 发布订阅的 topic/type 是否一致，回调循环是否启动 | 用持续发布验证异步订阅建立；在 Topics/Topology 查看节点与类型 |
| Service/action 等待超时 | 服务端进程及 `start()`/`spin()`、路由名、是否已有 worker | 先跑仓库标准示例；再检查业务回调是否阻塞，避免直接无限重试 |
| inproc 收不到消息 | 是否同一进程、同一 Context | 使用 `Node.inproc_with_context` 与 `RobotBusBroker.start(context=ctx)` |
| WS 断连或 unknown opcode 5 | broker/SDK 版本是否匹配 | 先升级 broker；V2/V3 不可混用；检查代理 WebSocket upgrade |
| 大帧延迟随订阅者数增长 | Broker 的 CPU、`ROBOT_BUS_IO_THREADS` | Broker 默认最多 4 个 I/O 线程；订阅者很多且帧为数 MB 时可调大 `ROBOT_BUS_IO_THREADS`（最大 64）。用 `start_with_context` 内嵌的 Broker 需要用 `Context::with_io_threads` 创建 Context |
| 慢订阅、丢消息 | Topics 中待发送队列与 dropped，回调耗时 | 按负载调队列；原生 KeepLast 对待处理回调丢旧留新，传输 HWM 独立配置。控制台 dropped 统计 WS 服务端队列 |
| ROS 桥不可用或编译失败 | source、rclpy/rclcpp、Rust IDL 与 typesupport | 查[桥接常见问题](ros2-bridge.md#常见问题)，保留完整环境和错误 |

提交问题时附版本/commit、系统和架构、语言、传输方式、broker 与节点命令、预期与实际输出；ROS 问题另附发行版、RMW 和 source/overlay 情况。移除日志中的凭据。完整构建选项见[按需构建](build-profiles.md)，队列与错误语义见 [Rust API](rust-api.md)。
