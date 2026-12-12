[English](../en/python-api.md) | 中文

# Python API

```bash
pip install robot-bus
# 本地：just python-dev
# ROS2桥（rclpy）：source ROS后 just python-dev-ros2；见 docs/zh/ros2-bridge.md
```

## Broker启动

与 Rust相同：**更鼓励在程序里启动 broker**，再跑业务代码。CLI 适合演示、多进程联调，或单独拉起常驻 broker。

进程内（关键字参数覆盖默认 bind / HWM / 心跳 / API）：

```python
import robot_bus

with robot_bus.RobotBusBroker.start(
    message_xsub_bind="tcp://127.0.0.1:15580",
    message_xpub_bind="tcp://127.0.0.1:15581",
    api_listen="0.0.0.0:15560",
    tcp_only=True,
) as broker:
    # broker.message_xsub_bind / message_xpub_bind / api_listen / console_listen
    # Web console: http://127.0.0.1:15560（no_console=True可关；no_tank / no_docs可隐藏侧栏菜单）
    pass
```

需要独立进程时再用 CLI：

```bash
python -m robot_bus.broker
python -m robot_bus.broker --help
python -m robot_bus.broker --api-listen 0.0.0.0:15560 --tcp-only
```

跨 broker（federation）与 CLI同款字符串约定：

```python
with robot_bus.RobotBusBroker.start(
    broker_id="broker-a",
    message_peers=["tcp://10.0.0.2:15581"],          # peer XPUB；XSUB = 端口 - 1
    service_peers=["broker-b=tcp://10.0.0.2:15663"],  # 可选 id=
    action_peers=["broker-b=tcp://10.0.0.2:15665"],
    tcp_only=True,
    no_console=True,
) as broker:
    pass
```

### HTTP发现（填地址，不选传输）

对已知 API口请求 `GET /api/v1/discover`。默认 `transport="auto"`：本机 Broker 且探测通过时用 `ipc`，其余用 `tcp`；也可显式指定 `tcp` / `ipc` / `inproc` / `ws`。发现负责填充位置：

```python
node = robot_bus.Node.discover(
    "talker", transport="tcp", api_url="http://127.0.0.1:15560")
# 可选：broker_id=...、timeout=...；UDP组播发现已移除
```

多 broker时可用 `broker_id=...`过滤。

`Node(...)` **不会**等 broker。构造在 broker未启动时也不抛错；TCP/WS节点在后台重试 `GET /api/v1/discover`。可查 `node.connection_state`（`created` / `discovering` / `connecting` / `connected` / `reconnecting` / `shutdown`），或显式等待：

```python
node = robot_bus.Node("pilot")
if not node.wait_for_broker(timeout=5.0):
    raise SystemExit("broker not reachable")
node.add_on_connection_event(lambda old, new, reason: print(old, "->", new, reason))
```

`spin()` / `start()`期间 broker重启会自动重连。`create_*`会短等 discover，仍未连上则报错。WebSocket节点使用同一套 `connection_state`；Connected表示 `/ws-rpc`套接字已连通（不只是 HTTP discover）。

同进程 **inproc** 时必须共享 `Context`：

```python
ctx = robot_bus.Context()
with robot_bus.RobotBusBroker.start(context=ctx) as broker:
    node = robot_bus.Node.inproc_with_context(ctx, "pilot")
```

tcp / ipc / ws不要求共享 Context。
独立进程：`python -m robot_bus.broker --help`。默认端口与完整 CLI选项见 [rust-api.md](rust-api.md)「Broker启动」。

---

## 本地参数（Node）

本节点参数表（不经总线）。值类型为 Python `bool` / `int` / `float` / `str`；须先 `declare`，`set`时类型须与声明一致。`get_parameter` / `declare_parameter`返回 `{"name", "value"}`（对齐 ROS2 Parameter，取值用 `["value"]`）。`list_parameters()`返回 `{"names", "prefixes"}`；需要带值列表用 `list_all_parameters()`。支持 YAML启动加载（扁平或 `ros__parameters` / `"/**"`通配）。

```python
import robot_bus

node = robot_bus.Node("pilot")
node.declare_parameter("max_speed", 1.5)
node.declare_parameter("frame_id", "base_link")

print(node.get_parameter("max_speed")["value"])  # 1.5
node.set_parameter("max_speed", 2.0)
assert node.has_parameter("frame_id")
print(node.list_parameters())  # {"names": [...], "prefixes": [...]}
print(node.list_all_parameters())  # [{"name": "...", "value": ...}, ...]

node.load_parameters_from_yaml_str("""
ros__parameters:
  max_speed: 3.0
  enabled: true
""")
node.load_parameters_from_yaml_file("config/pilot.yaml")
```

---

## Message bus（Node + spin）

接近 ROS2：`Node(...)` → `create_publisher` / `create_subscription` → `node.spin()`。单节点时无需手写 Executor（内部自动挂 `SingleThreadedExecutor`）。

使用 WebSocket 通信时用 `Node.ws` / `Node.ws_at`（或 `transport="ws"`）：可订阅、publish、调 service / action，不能当 server；见下文「WebSocket RPC模式 Node」。

Python主推 **typed**（创建时传入 protobuf类，自动 `SerializeToString` / `ParseFromString`）；不传类型则仍为 raw bytes。底层与 Rust一样走 opaque bytes（纯 Python薄封装，因 PyO3无法映射 Rust泛型）。

先按 [README 快速开始](../../README-zh.md) 启动 broker。下面是可独立运行的完整程序；`start()` 在 Rust 后台线程驱动回调，请勿把 Python Node 移交给另一个 Python 线程。

<!-- runnable: topic -->
```python
import os
import time
from threading import Event

import robot_bus
from robot_bus.sensor_msgs.msg.v1 import Imu
from robot_bus.geometry_msgs.msg.v1 import Vector3

api_url = os.environ.get("ROBOT_BUS_API_URL", "http://127.0.0.1:15560")
node = robot_bus.Node.discover("pilot", transport="tcp", api_url=api_url)
received = Event()

def on_imu(imu: Imu):
    if not received.is_set():
        print(f"acceleration.z: {imu.linear_acceleration.z}")
    received.set()

try:
    node.create_subscription("/robot1/imu", on_imu, msg_type=Imu)
    pub = node.create_publisher("/robot1/imu", Imu)
    node.start()
    deadline = time.monotonic() + 5.0
    while not received.is_set() and time.monotonic() < deadline:
        pub.publish(Imu(linear_acceleration=Vector3(z=9.8)))
        received.wait(0.05)
    if not received.is_set():
        raise TimeoutError("No IMU received within 5 seconds")
finally:
    node.shutdown()
    node.stop()
    node.wait()
```

预期输出包含：`acceleration.z: 9.8`。


完整可运行程序：[`examples/topic_imu/`](../../examples/topic_imu/)。

Raw bytes 接口片段（另建尚未关闭的节点，并驱动其回调循环；不要复用上面已退出的节点）：

```python
node = robot_bus.Node("raw-pilot")
imu = Imu(linear_acceleration=Vector3(z=9.8))
imu_pub = node.create_publisher("/robot1/imu")  # → TopicPublisher
imu_pub.publish(imu.SerializeToString())

def on_raw(payload: bytes):
    imu = Imu()
    imu.ParseFromString(payload)

node.create_subscription("/robot1/imu", on_raw)
```

### WebSocket RPC模式 Node（客户端）

`Node.ws` / `Node.ws_at`（或 `Node(..., transport="ws", ws_url=...)`）经 broker WebSocket RPC服务端接入，不创建 ZMQ socket。

| 支持 | 不支持 |
|------|--------|
| `create_subscription` | `create_service` |
| `create_publisher` | `create_action_server` |
| `create_client` | 挂到 ZMQ Executor |
| `create_action_client` | |
| `create_timer`、`spin` / `shutdown` | |

```python
import robot_bus

node = robot_bus.Node.ws("web-client")
# 或 robot_bus.Node.ws_at("web-client", "http://127.0.0.1:15560")

pub = node.create_publisher("/robot1/cmd")
pub.publish(b"go")

def on_imu(payload: bytes):
    print(len(payload))

node.create_subscription("/robot1/imu", on_imu)

client = node.create_client("svc.echo")
reply = client.call(b"ping", timeout=2.0)

action = node.create_action_client("act.navigate")
goal = action.send_goal(
    b"goal",
    feedback_callback=lambda feedback: print("feedback", len(feedback)),
)  # GoalHandle立即返回
result = goal.result(timeout=10.0)
# goal.cancel()  # best-effort，不表示服务端已确认

# 订阅回调需要 spin；action result通过 GoalHandle独立等待
# node.spin()
```

多节点共享或需多线程回调时再显式用 Executor：

```python
executor = robot_bus.MultiThreadedExecutor(num_threads=4)
executor.add_node(node)
# executor.spin()
```

### Callback group

```python
group = node.create_callback_group(robot_bus.CallbackGroupType.Reentrant)
node.create_subscription("/robot1/imu", on_imu, callback_group=group)
node.create_timer(0.1, on_tick, callback_group=group)
node.create_service("echo", on_echo, callback_group=group)
node.create_action_server("navigate", on_goal, callback_group=group)
```

默认不传 `callback_group`时使用节点自带的互斥组。`Reentrant`需配合 `MultiThreadedExecutor`才有实际并行。

### Service / Action（Node）

与 topic / timer一样挂在 Node上。可传 protobuf类型做自动编解码，或省略走 raw bytes。Action client采用 ROS2风格 `GoalHandle`：`send_goal`立即返回，feedback到达时实时调用回调，result由 handle独立等待。

Python Action 服务端统一使用流式接口 `handler(goal, ctx) -> result`。注册时同时指定 `goal_type`、`feedback_type` 和 `result_type`，即可直接使用 protobuf 消息。通过 `ctx.goal_id()` 获取当前目标 ID，执行中每次调用 `ctx.publish_feedback(feedback)` 就发送一条反馈，最后直接返回一个 Result。即使不需要反馈，处理函数也要接收 `ctx`。

取消是协作式的。客户端调用 `goal.cancel()` 发出请求；服务端应在各步之间检查 `ctx.cancel_requested()`，自行停止工作、清理资源并返回 Result。检查频率决定了任务能多快响应，长时间阻塞的操作不会被自动打断。

省略三种类型时，处理函数签名为 `handler(payload: bytes, ctx) -> bytes`，反馈也使用 bytes。若处理函数抛出未捕获的异常，服务端打印错误，客户端 `goal.result()` 抛出 `RuntimeError`，不会把空消息当作成功结果。

以下两个程序分别运行，均需先启动 broker。先启动服务端回调循环，再在主线程等待结果；仅把 `spin()` 放在阻塞调用之后无法推进服务端。

<!-- runnable: service -->
```python
import os
import robot_bus
from robot_bus.std_srvs.srv.v1 import SetBoolRequest, SetBoolResponse

api_url = os.environ.get("ROBOT_BUS_API_URL", "http://127.0.0.1:15560")
server = robot_bus.Node.discover("worker", transport="tcp", api_url=api_url)
client = robot_bus.Node.discover("caller", transport="tcp", api_url=api_url)

def on_set_bool(req: SetBoolRequest) -> SetBoolResponse:
    return SetBoolResponse(success=True, message=f"set:{req.data}")

try:
    server.create_service(
        "/set_bool", on_set_bool,
        request_type=SetBoolRequest, response_type=SetBoolResponse,
    )
    server.start()
    svc = client.create_client(
        "/set_bool", request_type=SetBoolRequest, response_type=SetBoolResponse,
    )
    if not svc.wait_for_service(timeout=5.0):
        raise TimeoutError("Service /set_bool is not ready")
    reply = svc.call(SetBoolRequest(data=True), timeout=5.0)
    assert reply.success and reply.message == "set:True"
    print(f"service: {reply.success}, {reply.message}")
finally:
    client.shutdown()
    server.shutdown()
    server.stop()
    server.wait()
```

预期输出包含：`service: True, set:True`。

<!-- runnable: action -->
```python
import os
import robot_bus
from robot_bus.example_interfaces.action.v1 import (
    FibonacciGoal, FibonacciFeedback, FibonacciResult,
)

api_url = os.environ.get("ROBOT_BUS_API_URL", "http://127.0.0.1:15560")
server = robot_bus.Node.discover("worker", transport="tcp", api_url=api_url)
client = robot_bus.Node.discover("caller", transport="tcp", api_url=api_url)

def on_fibonacci(
    goal: FibonacciGoal, ctx: robot_bus.TypedActionGoalContext[FibonacciFeedback]
) -> FibonacciResult:
    seq = []
    for i in range(max(0, goal.order)):
        if ctx.cancel_requested():
            break
        seq.append(i if i < 2 else seq[-1] + seq[-2])
        ctx.publish_feedback(FibonacciFeedback(sequence=seq))
    return FibonacciResult(sequence=seq)

try:
    server.create_action_server(
        "/fibonacci", on_fibonacci,
        goal_type=FibonacciGoal,
        feedback_type=FibonacciFeedback,
        result_type=FibonacciResult,
    )
    server.start()
    act = client.create_action_client(
        "/fibonacci", goal_type=FibonacciGoal,
        feedback_type=FibonacciFeedback, result_type=FibonacciResult,
    )
    if not act.wait_for_action_server(timeout=5.0):
        raise TimeoutError("Action /fibonacci is not ready")
    goal = act.send_goal(
        FibonacciGoal(order=5),
        feedback_callback=lambda fb: print(f"feedback: {list(fb.sequence)}"),
    )
    result = goal.result(timeout=10.0)
    assert list(result.sequence) == [0, 1, 1, 2, 3]
    print(f"result: {list(result.sequence)}")
finally:
    client.shutdown()
    server.shutdown()
    server.stop()
    server.wait()
```

预期依次收到 5 条反馈，最后输出 `result: [0, 1, 1, 2, 3]`。

要观察长任务，启动 broker 和 [Python 示例服务端](../../examples/action_fibonacci/python/server.py)，再运行 `python examples/action_fibonacci/python/client.py --order 30`。服务端每秒反馈一次，约每 50 毫秒检查一次取消请求。客户端加 `--cancel-after 3` 可在收到第 3 条反馈时请求取消，服务端返回已完成的部分序列。

完整可运行程序：[`examples/service_set_bool/`](../../examples/service_set_bool/)、[`examples/action_fibonacci/`](../../examples/action_fibonacci/)。

Raw action的 `feedback_callback(body: bytes)`、`ActionGoalHandle.result(timeout=None) -> bytes`；handle还提供只读 `goal_id` / `action_name`与 `cancel()`。`ActionClient.send_goal_and_wait(...)`保留旧的批量消息列表用法。
Raw service：`handler(body: bytes) -> bytes` / `call(bytes)`。
endpoint默认本机 broker；也可用 `Node(..., service_frontend=..., service_backend=..., action_backend=..., action_frontend=...)`覆盖。

取消语义随 transport不同：WebSocket 发送显式 CANCEL 帧；ZMQ 发送显式 `CANCEL` 帧。两者都不承诺服务端确认取消。

### 定时器

与 topic一样挂在 Node上；回调由 `spin` / `spin_once`驱动。

```python
import robot_bus

node = robot_bus.Node("timer_demo")

def on_tick():
    print("tick")

handle = node.create_timer(0.1, on_tick)  # 秒
# node.spin()

node.cancel_timer(handle)
```

### 非阻塞轮询

```python
import robot_bus

node = robot_bus.Node("poller")
node.create_subscription("/robot1/imu", lambda p: print(len(p)))

while True:
    node.spin_once(timeout=0.1)  # 秒
    # 其它逻辑…
    break

node.shutdown()
```

### 从其它线程停止 spin

```python
import threading
import time
import robot_bus

node = robot_bus.Node("worker")
handle = node.shutdown_handle()

def stop_later():
    time.sleep(5)
    handle.shutdown()

threading.Thread(target=stop_later, daemon=True).start()
# node.spin()
```

---

## 与 Protobuf配合

消息包挂在 `robot_bus.<pkg>.msg.v1`（与 Rust `robot_bus::<pkg>::msg::v1`对齐）：

```python
from robot_bus.sensor_msgs.msg.v1 import Imu
from robot_bus.geometry_msgs.msg.v1 import Vector3

imu = Imu(linear_acceleration=Vector3(x=0.0, y=0.0, z=9.8))
payload = imu.SerializeToString()

imu2 = Imu()
imu2.ParseFromString(payload)
```

### 载荷编码

`create_publisher` / `create_subscription` 传入 protobuf 类时，SDK 负责编码和解码。不传类型时回调收到 `bytes`。Broker 两种都不解析。运行时依赖是 `protobuf>=5.29.3,<9`。

带类型的发布者登记 protobuf 全名。话题上的第一个名字会保留。另一个名字记入 `conflictTypes`，并发一条控制台 `WARN` 事件，连接保持。只有打开控制台 API 时才做这项检查。

---

## ROS2桥（`rclpy`）

进程内 ROS ↔ bus桥在 **`robot_bus.ros2_bridge`**，使用系统 **`rclpy`**（不经 Rust FFI）。完整契约见 [`ros2-bridge.md`](ros2-bridge.md)。

```bash
source /opt/ros/humble/setup.bash
just python-dev-ros2   # 安装 robot_bus；需本机有 rclpy
```

```python
import robot_bus
from robot_bus.ros2_bridge import (
    Ros2Bridge,
    StdMsgsStringMapper,
    BusQos,
    RosQos,
    TriggerServiceMapper,
)

assert robot_bus.ros2_available()

bridge = (
    Ros2Bridge.new("ros_bridge")
    .bus_tcp("localhost")
    .from_ros("/chatter", RosQos.default())
    .to_bus("/chatter", BusQos.stream())
    .mapper(StdMsgsStringMapper())
    .add()
    .service()
    .from_ros("/reset", RosQos.default())
    .to_bus("/reset", BusQos.stream())
    .mapper(TriggerServiceMapper())
    .add()
    .build()
)
bridge.run()  # Ctrl+C / SIGTERM 退出
```

要点：

- 配置只走代码 `.mapper(具体对象)`；无 YAML、无类型名字符串挂路由
- 内置话题 mapper：Humble/Jazzy 核心目录（约 125 个类型，例如 `StdMsgsStringMapper`、`SensorMsgsImageMapper`、`GeometryMsgsPoseStampedMapper`）；从 `robot_bus.ros2_bridge` 导入。服务/动作内置仍为手写：`TriggerServiceMapper`、`SetBoolServiceMapper`、`FibonacciActionMapper`
- `ros2_available()`：能否 `import rclpy`
- **自定义 service/action：可以**——先写对齐 ROS的 bus `.proto`并 `protoc`，再写 duck-typed mapper（`ros_srv_type` + `ros_req_to_bus` / `bus_req_to_ros` …），`.mapper(MyFoo())`；示例见 [ros2-bridge.md](ros2-bridge.md#自定义服务-mapper)
- `bus_discover(api_url="", timeout=0.0, broker_id="")`与 C++/Rust对齐（空 url / `timeout<=0`用默认）

---

## 版本

```python
import robot_bus

print(robot_bus.__version__)
```

---

## 当前 Python API一览

| 符号 | 说明 |
|------|------|
| `Node(name, host=..., transport=..., ws_url=..., message_xsub=..., …)` | 建节点；首次 `create_*` / `spin`时自动挂 `SingleThreadedExecutor` |
| `Node.tcp` / `Node.ipc` / `Node.inproc` / `Node.inproc_with_context` / `Node.with_context` / `Node.ws` / `Node.ws_at` / `Node.discover` | 传输预设（`Node(...)` 默认 `transport="auto"`；推荐 `Context` + `with_context`；WebSocket Node 为客户端模式；同进程 inproc用 `inproc_with_context`；`discover`只填地址） |
| `Node.declare_parameter` / `get_parameter` / `set_parameter` / `has_parameter` / `list_parameters` | 本节点本地参数（`bool` / `int` / `float` / `str`） |
| `Node.load_parameters_from_yaml_str` / `load_parameters_from_yaml_file` | 从 YAML加载 / 覆盖参数 |
| `node.spin()` / `spin_once` / `shutdown` | 驱动回调（ROS2式简单路径） |
| `node.connection_state` / `wait_for_broker(timeout=None)` / `add_on_connection_event` | 与 broker的会话：构造不阻塞；等待或观察 `connected` / `reconnecting` |
| `node.wait_for_message(topic, timeout=None)` | 等到一条消息或超时（返回 `bytes` / `None`） |
| `Context()` | 共享 ZMQ context（同进程 inproc必需） |
| `SingleThreadedExecutor(context=None)` | 显式单线程执行器（多节点共享时用） |
| `MultiThreadedExecutor(num_threads=4, context=None)` | n条常驻 worker；订阅 / timer / service / action按 callback group调度 |
| `executor.add_node(node)` | 把节点挂到执行器（须在该节点尚未 auto-attach之前） |
| `node.create_publisher(topic, msg_type=None, qos_depth=None, *, transient_local=False)` | typed → `TypedTopicPublisher.publish(Message)`；省略类型 → raw；`qos_depth>0` → KeepLast HWM（WS发布忽略） |
| `node.create_timer(period, callback)` → `TimerHandle` | 定时器（与 topic一样挂在 Node） |
| `CallbackGroupType` / `create_callback_group` | `MutuallyExclusive` / `Reentrant` |
| `create_subscription(..., msg_type=, callback_group=, qos_depth=, transient_local=)` | typed：`callback(Message)`；省略类型：`callback(bytes)`；WS：`qos_depth`为服务端订阅队列深度 |
| `create_service(..., request_type=, response_type=, qos_depth=)` | typed：`handler(Request) -> Response`；否则 raw bytes；`qos_depth>0` → KeepLast DEALER HWM |
| `create_client(..., request_type=, response_type=, qos_depth=)` | typed → `TypedServiceClient`；`service_is_ready` / `wait_for_service`（console workers）；`qos_depth>0` → KeepLast DEALER HWM |
| `create_action_server(..., goal_type=, feedback_type=, result_type=, qos_depth=)` | `handler(goal, ctx)` 执行中发送反馈、检查取消，返回单个结果。支持 protobuf 或 bytes；`qos_depth>0` → KeepLast DEALER HWM |
| `create_action_client(..., goal_type=, feedback_type=, result_type=, qos_depth=)` | typed → `TypedActionClient`；`wait_for_action_server`；`send_goal` → GoalHandle；`qos_depth>0` → KeepLast DEALER HWM |
| `ActionGoalHandle` / `TypedActionGoalHandle` | goal标识、action名称、阻塞等待 result与 best-effort cancel |
| `Publisher(endpoint=None)` | 低层连 XSUB（不经 Node） |
| `ros2_available()` | 能否 `import rclpy`（Python原生桥） |
| `robot_bus.ros2_bridge.Ros2Bridge` / `Direction` / 内置 Mapper | 进程内 ROS桥（**rclpy**）；见 [ros2-bridge.md](ros2-bridge.md) |
| `RobotBusBroker.start(...)` / `python -m robot_bus.broker` | 进程内 `start`；独立进程 `python -m robot_bus.broker`（同款 CLI flags）；同进程 inproc传 `context`；peers为 CLI同款字符串列表 |
| `ShutdownHandle` / `TimerHandle` | spin与定时器控制 |

WebSocket RPC模式 Node见上一节；底层 WebSocket RPC 帧协议见 Rust 指南（[rust-api.md](rust-api.md)）。

原生 ZeroMQ 订阅的 `qos_depth` 限制每个订阅的待处理队列，队列满时丢旧留新。

在原生发布和订阅方法上同时传 `transient_local=True`，即可保留最近状态给晚加入或重连的订阅者。

```python
pub = node.create_publisher("/robot1/map_state", transient_local=True)
pub.publish(b"map-ready")
sub = node.create_subscription(
    "/robot1/map_state", print, qos_depth=1, transient_local=True
)
```
