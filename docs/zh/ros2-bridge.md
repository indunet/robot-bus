[English](../en/ros2-bridge.md) | 中文

# ROS2 Bridge（`ros2_bridge`）

> 从旧 API 升级？见[迁移指南](ros2-bridge-migration.md)。

用这个可选的进程内桥，把 Robot Bus 中选定的话题、服务和 Action 接入已有 **ROS 2** 系统。原生 Robot Bus 应用可以不启用桥，使用桥也不需要浏览器。想同时试用 WebSocket 客户端和桥，可参见[浏览器实验台](ros2-web.md)。

Python / C++ / Rust 各自用本语言 ROS 客户端（`rclpy` / `rclcpp` / `rclrs`），不经 FFI。

| 语言 | ROS客户端 | 入口 |
|------|------------|------|
| **Rust** | `rclrs` | `robot-bus-ros2` crate（`robot_bus_ros2`） |
| **Python** | `rclpy` | `robot_bus.ros2_bridge` |
| **C++** | `rclcpp` | `<robot_bus/ros2_bridge.hpp>` + `robot_bus_ros2_bridge` |

目标发行版：**Humble**、**Jazzy**。各语言的构建与运行覆盖范围见[支持与验证状态](support.md)。一条桥进程里可以同时挂多条话题 / 服务 / action，每条路由选择 `from_ros → to_bus` 或 `from_bus → to_ros`。

可运行示例：[`examples/ros2_bridge/`](../../examples/ros2_bridge/)（`builtin` 为内置 mapper，`custom_add_two_ints` 为自定义服务）。

---

## 前置条件

```bash
source /opt/ros/humble/setup.bash   # 或 jazzy
# 应用代码更鼓励进程内 RobotBusBroker.start()；下面 CLI 适合单独起 broker 再跑桥
cargo run --bin robot_bus_broker    # 或 python -m robot_bus.broker
```

| 语言 | 依赖 |
|------|------|
| 通用 | 可达的 broker（tcp / ipc / discover） |
| Rust | `robot-bus-ros2`（会一并依赖 `robot-bus`），见下文 Rust 构建步骤 |
| Python | `robot_bus` + 系统 **`rclpy`**（`just python-dev` / `python-dev-ros2`） |
| C++ | `robot-bus-ros2-humble` 或 `…-jazzy`，或 `just cpp-dev-ros2`（`-DROBOT_BUS_ROS2=ON`） |

`ros2_available()`：Python 看能否 `import rclpy`；C++ 看是否以 `ROBOT_BUS_HAS_ROS2` 链了 `robot_bus_ros2_bridge`；Rust FFI / 默认 C ABI 恒为 false（桥不在 FFI 里）。

两端都写 **名字 + QoS**：ROS 端用 `RosQos`，bus 端用 `BusQos`。`RosQos` 的命名预设：`default()`（C++ 为 `ros_default()`，因为 `default` 是关键字）、`sensor_data()`、`latched()`，自定义深度用 `RosQos.keep_last(n).reliable()` / `.best_effort()`。bus 端没有可靠性和持久性可选，`BusQos` 只有队列深度：`BusQos.stream()`（深度 8）或 `BusQos.depth(n)`；把 ROS 的 QoS 写到 bus 端会被直接拒绝（Rust / C++ 编译错误，Python 抛 `TypeError`）。`.add()` 不会失败，所有路由在 `build()` 时统一校验。`default()` 对应 ROS `qos_profile_default` / `ServicesQoS`，**不是** ROS `SystemDefaultsQoS`。

---

## 话题

ROS 在发、bus 侧要订：`.from_ros → .to_bus`。bus 在发、ROS 侧要订：`.from_bus → .to_ros`。挂上内置 mapper，`build()` 后 `spin()`。

```python
from robot_bus.ros2_bridge import BusQos, Ros2Bridge, RosQos, StdMsgsStringMapper

bridge = (
    Ros2Bridge.new("ros_bridge")
    .bus_tcp("localhost")
    .from_ros("/chatter", RosQos.default())
    .to_bus("/chatter", BusQos.stream())
    .mapper(StdMsgsStringMapper())
    .add()
    .build()
)
bridge.run()  # Ctrl+C / SIGTERM 退出
```

```rust
use robot_bus_ros2::{BusQos, Ros2Bridge, RosQos, StdMsgsStringMapper};

let mut bridge = Ros2Bridge::new("ros_bridge")
    .bus_tcp("localhost")
    .from_ros("/chatter", RosQos::default())
    .to_bus("/chatter", BusQos::stream())
    .mapper(StdMsgsStringMapper)
    .add()?
    .build()?;
bridge.spin()?;
```

```cpp
#include <robot_bus/ros2_bridge.hpp>

auto bridge = robot_bus::Ros2Bridge::New("ros_bridge")
    .bus_tcp("localhost")
    .from_ros("/chatter", robot_bus::RosQos::ros_default())
    .to_bus("/chatter", robot_bus::BusQos::stream())
    .mapper(robot_bus::StdMsgsStringMapper{})
    .add()
    .build();
bridge.spin();
```

反向（bus → ROS）把链改成 `.from_bus("/chatter", …).to_ros("/chatter", …)`，其余一样。两边名字可以相同，也可以不同。

一条桥里连续挂多条话题：每条各自 `.from_ros` / `.to_bus`（或反过来）→ `.mapper(...)` → `.add()`，再开下一条。第二条话题**不用** `.service()` / `.action()`（那是切种类）。方向可以混。

```python
.from_ros("/chatter", RosQos.default())
.to_bus("/chatter", BusQos.stream())
.mapper(StdMsgsStringMapper())
.add()
.from_ros("/pose", RosQos.default())
.to_bus("/pose", BusQos.stream())
.mapper(GeometryMsgsPoseStampedMapper())
.add()
```

```rust
.from_ros("/chatter", RosQos::default())
.to_bus("/chatter", BusQos::stream())
.mapper(StdMsgsStringMapper)
.add()?
.from_ros("/pose", RosQos::default())
.to_bus("/pose", BusQos::stream())
.mapper(GeometryMsgsPoseStampedMapper)
.add()?
```

```cpp
.from_ros("/chatter", robot_bus::RosQos::ros_default())
.to_bus("/chatter", robot_bus::BusQos::stream())
.mapper(robot_bus::StdMsgsStringMapper{})
.add()
.from_ros("/pose", robot_bus::RosQos::ros_default())
.to_bus("/pose", robot_bus::BusQos::stream())
.mapper(robot_bus::GeometryMsgsPoseStampedMapper{})
.add()
```

相机 / lidar 对上 ROS `SensorDataQoS` 时用 `RosQos.sensor_data()`（KeepLast 5, best effort）。bus 端写 `BusQos.stream()`，或用 `BusQos.depth(5)` 设置深度为 5。

`/tf_static` 这类 latch 话题用 `RosQos.latched()`（KeepLast 1, reliable, transient local），否则默认 volatile 订不到已经发过的样本：

```python
.from_ros("/tf_static", RosQos.latched())
.to_bus("/tf_static", BusQos.stream())
```

自定义深度仍可手写 `keep_last(n)…`，两端可以混用预设和手写。C++ 若要把 latch 改回 volatile，方法名是 `.durability_volatile()`（`volatile` 是关键字）。当前桥接路由只在 ROS 端应用 durability。原生应用可独立使用 [Topic 状态保留](rust-api.md#高水位hwm与-qos)。

Topic mapper 三语言同一套目录（Humble/Jazzy **发行版常见自带**接口包，约 125 个类型）：Rust `src/ros2_bridge/mappers/`，Python `from robot_bus.ros2_bridge import GeometryMsgsPoseStampedMapper`，C++ `#include <robot_bus/ros2_bridge.hpp>`（伞头文件 `ros2_bridge_topic_mappers.hpp`）。包集合见 `scripts/generate_topic_mappers.py` 的 `CORE_BRIDGE_PACKAGES`。改 proto 后跑 `just gen-topic-mappers`。挂路由直接 `.mapper(GeometryMsgsPoseStampedMapper())` / `.mapper(GeometryMsgsPoseStampedMapper{})`。

**不作为桥内置**：`nav2_msgs` / `control_msgs` / `foxglove_msgs` / `apriltag_msgs` 等扩展栈。仓库里仍可有对应 **proto**（bus 原生可用），但默认不提供 ROS↔bus mapper；需要时请自写 `TypedTopicMapper`。后装 apt 扩展包**不会**自动点亮桥能力。

| 示例 mapper | ROS 类型 |
|-------------|----------|
| `StdMsgsStringMapper` | `std_msgs/msg/String` |
| `SensorMsgsImageMapper` | `sensor_msgs/msg/Image` |
| `GeometryMsgsPoseStampedMapper` | `geometry_msgs/msg/PoseStamped` |

Rust 另有 `lookup_topic_mapper` / `registered_topic_types`（仅核心集）。

**Python 可以直接写 ROS 类型名**，不用记 mapper 类名。话题、服务、action 都一样；包名后的 `msg` / `srv` / `action` 可以省略，类型名不区分大小写。写错时报错会给出相近的类型名。

```python
.from_ros("/imu", RosQos.sensor_data()).to_bus("/imu", BusQos.stream())
.mapper("sensor_msgs/msg/Imu").add()
.service().from_bus("/reset", BusQos.stream()).to_ros("/reset", RosQos.default())
.mapper("std_srvs/srv/Trigger").add()
```

自定义类型注册一次也能这样用，见下文[自定义话题 mapper](#自定义话题-mapper)。传 mapper 对象的写法照旧可用。

### `.lazy()`（大流量 ROS → bus）

默认 eager：`build()` 立刻建 ROS subscription，ROS 图上能看到这座桥。相机、雷达等大流量才在 `from_ros → to_bus` 上加 `.lazy()`：没人订 bus 时，ROS 图上这座桥不是该 topic 的 subscriber。

```python
.from_ros("/camera/image", RosQos.sensor_data())
.to_bus("/camera/image", BusQos.stream())
.mapper(SensorMsgsImageMapper())
.lazy()
.add()
```

Rust / C++ 同样是无参 `.lazy()`。`from_bus → to_ros`、服务、action 都没有 `.lazy()`。`--no-console` 的 broker 没有 demand 信号，lazy 路由会降级成 eager。需求只数 `kind == subscriber`；裸 `Subscriber`（不经 `Node`）以及关掉 topology 的 WebSocket 打不开 lazy。C++ 只 override `attach` 的自定义 mapper 不支持 `.lazy()`，请用 `TypedTopicMapper`。

broker 在 subscriber register/unregister 时立刻往 `/robot_bus/topic_demand` 发 [`TopicDemand`](../../proto/robot_bus_interfaces/msg/v1/console_status.proto)，并以 1 Hz 往 `/robot_bus/topic_demand_snapshot` 发 [`TopicDemandSnapshot`](../../proto/robot_bus_interfaces/msg/v1/console_status.proto)，里面只有话题名和订阅数。两条消息都带拓扑 revision。桥丢掉比已应用版本更旧的消息；快照整表替换，快照里没有的话题回到 0。订阅数大于 0 时立刻建立 ROS subscription，连续 5 秒为 0 才拆掉。控制台曾经在线、但 5 秒没有需求信号（broker 重启或控制台循环退出）时，lazy 路由退回 eager，直到信号恢复。后启动的桥从快照得知已经存在的订阅者。

### 空闲监测

每条话题路由默认在启用后静默 15 秒发一次 WARN。时间从**这条路由变为启用**起算（lazy 重新打开会重新计），用单调时钟，不受 NTP 或系统时间跳变影响。`.idle_after(...)` 改这个时长（同时是启用后的宽限和断流阈值）。`.no_idle_watch()` 关掉监测。`cmd_vel` 这类偶发指令、以及没有发布者的 bus→ros，应关掉或把阈值放长。服务和 Action 不监测。transient-local 话题收到首帧后不再报断流。控制台会在两座桥把同一 bus 或 ROS 话题做成相反方向，或两座桥同时往同一 bus 话题写数据时再发一条 WARN。

### 自定义话题 mapper

先写对齐 ROS `.msg` 的 bus protobuf，`protoc` 生成本语言 stubs，再只写字段转换；库负责 `create_subscription` / `create_publisher`。不必把类型放进 robot-bus 仓库。

**Python**（duck-typed）：

```python
from std_msgs.msg import String as RosString
from robot_bus.std_msgs.msg.v1 import String as BusString

class MyStringMapper:
    def ros_msg_type(self):
        return RosString

    def ros_to_bus(self, msg) -> bytes:
        return BusString(data=msg.data).SerializeToString()

    def bus_to_ros(self, payload: bytes):
        bus = BusString()
        bus.ParseFromString(payload)
        out = RosString()
        out.data = bus.data
        return out
```

直接 `.mapper(MyStringMapper())` 即可。想在别处（或以后的配置文件里）按类型名引用，就在类上加一行注册；服务、action mapper 同理：

```python
from robot_bus.ros2_bridge import register_mapper

@register_mapper("my_pkg/msg/Sum")
class SumMapper: ...

.from_ros("/sum", RosQos.default()).to_bus("/sum", BusQos.stream()).mapper("my_pkg/msg/Sum").add()
```

和内置类型重名时会报错，确实要替换内置 mapper 时传 `override=True`。

**Rust**（`TypedTopicMapper`）：

```rust
use robot_bus_ros2::TypedTopicMapper;

#[derive(Clone, Copy)]
struct MyStringMapper;

impl TypedTopicMapper for MyStringMapper {
    type Ros = ros_env::std_msgs::msg::String;
    type Bus = robot_bus::std_msgs::msg::v1::String;

    fn ros_to_bus(&self, msg: Self::Ros) -> robot_bus::Result<Self::Bus> {
        Ok(Self::Bus { data: msg.data.to_string() })
    }

    fn bus_to_ros(&self, msg: Self::Bus) -> robot_bus::Result<Self::Ros> {
        Ok(Self::Ros { data: msg.data.into() })
    }
}
```

**C++**（`TypedTopicMapper` CRTP）：继承 `robot_bus::TypedTopicMapper<MyMapper, ros_msgs::msg::MyMsg>`，实现 `ros_to_bus` / `bus_to_ros`，见 [`ros2_bridge_typed.hpp`](../../bindings/cpp/include/robot_bus/ros2_bridge_typed.hpp)。

---

## 服务

先 `.service()`，再写两端名字 + QoS。ROS 对上 `services_default` 写 `RosQos.default()`（C++ `ros_default()`）；bus 写 `BusQos.stream()`（depth → DEALER HWM）。默认超时 **5s**，要用 `.timeout(...)` 改。

方向表示**请求的流向**：ROS 客户端调用 bus 服务，用 `.from_ros → .to_bus`（桥在 ROS 侧提供代理服务）；bus 客户端调用 ROS 服务，用 `.from_bus → .to_ros`（桥在 bus 侧提供代理服务）。响应沿相反方向返回。

```python
.service()
.from_ros("/reset", RosQos.default())
.to_bus("/reset", BusQos.stream())
.mapper(TriggerServiceMapper())
.timeout(5.0)
.add()
```

```rust
.service()
    .from_ros("/reset", RosQos::default())
    .to_bus("/reset", BusQos::stream())
    .mapper(TriggerServiceMapper)
    .timeout(std::time::Duration::from_secs(5))
    .add()?
```

```cpp
.service()
    .from_ros("/reset", robot_bus::RosQos::ros_default())
    .to_bus("/reset", robot_bus::BusQos::stream())
    .mapper(robot_bus::TriggerServiceMapper{})
    .add()
```

内置服务 mapper（手写，不生成全量 srv 目录）：

| Mapper | ROS 类型 |
|--------|----------|
| `TriggerServiceMapper` | `std_srvs/srv/Trigger` |
| `SetBoolServiceMapper` | `std_srvs/srv/SetBool` |

### 自定义服务 mapper

先写对齐 ROS `.srv` 的 bus protobuf，再实现 request / response 四向转换。库负责接线。

以 ROS `example_interfaces/srv/AddTwoInts` 为例（与工程内自有 `my_pkg/srv/AddTwoInts` 写法相同）。本仓库已提供 [`proto/example_interfaces/srv/v1/add_two_ints.proto`](../../proto/example_interfaces/srv/v1/add_two_ints.proto)。完整可运行文件：[`examples/ros2_bridge/python/custom_add_two_ints.py`](../../examples/ros2_bridge/python/custom_add_two_ints.py)。

```text
# example_interfaces/srv/AddTwoInts.srv
int64 a
int64 b
---
int64 sum
```

```protobuf
syntax = "proto3";
package example_interfaces.srv.v1;

message AddTwoIntsRequest {
  int64 a = 1;
  int64 b = 2;
}

message AddTwoIntsResponse {
  int64 sum = 1;
}
```

工程内自有类型自行 `protoc`：

```bash
# Python
protoc --python_out=. --pyi_out=. my_pkg/srv/v1/add_two_ints.proto

# C++
protoc --cpp_out=. my_pkg/srv/v1/add_two_ints.proto
```

Rust 在 `build.rs` 里：

```rust
prost_build::compile_protos(
    &["proto/my_pkg/srv/v1/add_two_ints.proto"],
    &["proto"],
)?;
```

**Python**：继承 `ServiceMapper`，设置 protobuf 类 `bus_req` / `bus_resp`，实现 `ros_srv_type()`、`ros_req_to_bus` / `bus_req_to_ros`、`ros_resp_to_bus` / `bus_resp_to_ros`。转换方法收发的是消息而不是 `bytes`；响应类型能表达失败时，再覆写 `error_response(message)`。

```python
from example_interfaces.srv import AddTwoInts
from robot_bus.example_interfaces.srv.v1 import add_two_ints_pb2 as pb
from robot_bus.ros2_bridge import BusQos, Ros2Bridge, RosQos, ServiceMapper

class AddTwoIntsServiceMapper(ServiceMapper):
    # The bridge owns the bytes: a mapper converts ROS <-> protobuf only.
    bus_req = pb.AddTwoIntsRequest
    bus_resp = pb.AddTwoIntsResponse

    def type_name(self) -> str:
        return "example_interfaces/srv/AddTwoInts"

    def ros_srv_type(self):
        return AddTwoInts

    def ros_req_to_bus(self, req) -> pb.AddTwoIntsRequest:
        return pb.AddTwoIntsRequest(a=int(req.a), b=int(req.b))

    def bus_req_to_ros(self, req: pb.AddTwoIntsRequest):
        out = AddTwoInts.Request()
        out.a = int(req.a)
        out.b = int(req.b)
        return out

    def ros_resp_to_bus(self, resp) -> pb.AddTwoIntsResponse:
        return pb.AddTwoIntsResponse(sum=int(resp.sum))

    def bus_resp_to_ros(self, resp: pb.AddTwoIntsResponse):
        out = AddTwoInts.Response()
        out.sum = int(resp.sum)
        return out

bridge = (
    Ros2Bridge.new("bridge")
    .bus_tcp("localhost")
    .service()
    .from_ros("/examples/add_two_ints", RosQos.default())
    .to_bus("/examples/add_two_ints", BusQos.stream())
    .mapper(AddTwoIntsServiceMapper())
    .timeout(5.0)
    .add()
    .build()
)
```

**Rust**（`TypedServiceMapper`），可运行：[`examples/ros2_bridge/rust/custom_add_two_ints.rs`](../../examples/ros2_bridge/rust/custom_add_two_ints.rs)。

```rust
use ros_env::example_interfaces::srv as ros_srv;
use robot_bus::example_interfaces::srv::v1::{AddTwoIntsRequest, AddTwoIntsResponse};
use robot_bus_ros2::TypedServiceMapper;

#[derive(Clone, Copy)]
struct AddTwoIntsServiceMapper;

impl TypedServiceMapper for AddTwoIntsServiceMapper {
    type Ros = ros_srv::AddTwoInts;
    // The bus side is a prost message; the library encodes and decodes the bytes.
    type BusReq = AddTwoIntsRequest;
    type BusResp = AddTwoIntsResponse;

    fn type_name(&self) -> &str {
        "example_interfaces/srv/AddTwoInts"
    }

    fn ros_req_to_bus(&self, req: &ros_srv::AddTwoInts_Request) -> robot_bus::Result<AddTwoIntsRequest> {
        Ok(AddTwoIntsRequest { a: req.a, b: req.b })
    }

    fn bus_req_to_ros(&self, req: &AddTwoIntsRequest) -> robot_bus::Result<ros_srv::AddTwoInts_Request> {
        Ok(ros_srv::AddTwoInts_Request { a: req.a, b: req.b })
    }

    fn ros_resp_to_bus(&self, resp: &ros_srv::AddTwoInts_Response) -> robot_bus::Result<AddTwoIntsResponse> {
        Ok(AddTwoIntsResponse { sum: resp.sum })
    }

    fn bus_resp_to_ros(&self, resp: &AddTwoIntsResponse) -> robot_bus::Result<ros_srv::AddTwoInts_Response> {
        Ok(ros_srv::AddTwoInts_Response { sum: resp.sum })
    }
}

// .service().from_ros("/examples/add_two_ints", RosQos::default())
//     .to_bus("/examples/add_two_ints", BusQos::stream())
//     .mapper(AddTwoIntsServiceMapper)
//     .add()?
```

**C++**（`TypedServiceMapper` CRTP），可运行：[`examples/ros2_bridge/cpp/custom_add_two_ints.cpp`](../../examples/ros2_bridge/cpp/custom_add_two_ints.cpp)。内置仍用 ZST：`.mapper(TriggerServiceMapper{})`；自定义继承 CRTP，`.mapper(std::make_shared<AddTwoIntsServiceMapper>())`。

```cpp
#include <robot_bus/ros2_bridge.hpp>
#include <example_interfaces/srv/add_two_ints.hpp>
#include <robot_bus/example_interfaces/srv/v1/add_two_ints.pb.h>

struct AddTwoIntsServiceMapper
    : robot_bus::TypedServiceMapper<AddTwoIntsServiceMapper,
                                    example_interfaces::srv::AddTwoInts> {
  const char *type_name() const override {
    return "example_interfaces/srv/AddTwoInts";
  }

  using BusReq = example_interfaces::srv::v1::AddTwoIntsRequest;
  using BusResp = example_interfaces::srv::v1::AddTwoIntsResponse;

  // The library encodes / decodes the bytes; the mapper only converts ROS <-> protobuf.
  BusReq ros_req_to_bus(const Request &req) const {
    BusReq bus;
    bus.set_a(req.a);
    bus.set_b(req.b);
    return bus;
  }

  Request bus_req_to_ros(const BusReq &bus) const {
    Request out;
    out.a = bus.a();
    out.b = bus.b();
    return out;
  }

  BusResp ros_resp_to_bus(const Response &resp) const {
    BusResp bus;
    bus.set_sum(resp.sum);
    return bus;
  }

  Response bus_resp_to_ros(const BusResp &bus) const {
    Response out;
    out.sum = bus.sum();
    return out;
  }
};
```

---

## Action

先 `.action()`，再写两端名字 + QoS。ROS 这份 profile 用在 goal / result / cancel 三个 service 以及 feedback topic；status topic 保持 ROS action-status 默认。

接受超时默认 **30s**，三种语言共用同一个截止时间，只覆盖等 server 和等 goal 被接受。结果超时默认不限制，Nav2 这类长任务不会在 30 秒被取消；需要上限时用 `.result_timeout(...)`，到期后桥会取消该 goal。`.accept_timeout(...)` 改接受超时。

方向表示 **goal 请求的流向**：ROS 客户端调用 bus action server，用 `.from_ros → .to_bus`；bus 客户端调用 ROS action server，用 `.from_bus → .to_ros`。反馈和结果沿相反方向返回。

```python
.action()
.from_ros("/fibonacci", RosQos.default())
.to_bus("/fibonacci", BusQos.stream())
.mapper(FibonacciActionMapper())
.add()
```

```rust
.action()
    .from_ros("/fibonacci", RosQos::default())
    .to_bus("/fibonacci", BusQos::stream())
    .mapper(FibonacciActionMapper)
    .add()?
```

```cpp
.action()
    .from_ros("/fibonacci", robot_bus::RosQos::ros_default())
    .to_bus("/fibonacci", robot_bus::BusQos::stream())
    .mapper(robot_bus::FibonacciActionMapper{})
    .add()
```

内置只有 `FibonacciActionMapper`（`example_interfaces/action/Fibonacci`），需要启用 `demo` feature。

### 自定义 action mapper

proto 里写 Goal / Feedback / Result 三个 message，再实现六向转换。库负责 action server / client 接线。参考 [`mappers/fibonacci.py`](../../bindings/python/robot_bus/ros2_bridge/mappers/fibonacci.py)。

```protobuf
syntax = "proto3";
package example_interfaces.action.v1;

message FibonacciGoal { int32 order = 1; }
message FibonacciFeedback { repeated int32 sequence = 1; }
message FibonacciResult { repeated int32 sequence = 1; }
```

**Python**：继承 `ActionMapper`，设置 `bus_goal` / `bus_feedback` / `bus_result`，再实现 `ros_action_type()` + `ros_goal_to_bus` / `bus_goal_to_ros` / `ros_feedback_to_bus` / `bus_feedback_to_ros` / `ros_result_to_bus` / `bus_result_to_ros`。

```python
from example_interfaces.action import Fibonacci
from robot_bus.ros2_bridge import ActionMapper
from robot_bus.example_interfaces.action.v1 import (
    FibonacciFeedback,
    FibonacciGoal,
    FibonacciResult,
)

class MyFibonacciMapper(ActionMapper):
    bus_goal = FibonacciGoal
    bus_feedback = FibonacciFeedback
    bus_result = FibonacciResult

    def type_name(self) -> str:
        return "example_interfaces/action/Fibonacci"

    def ros_action_type(self):
        return Fibonacci

    def ros_goal_to_bus(self, goal) -> FibonacciGoal:
        return FibonacciGoal(order=int(goal.order))

    def bus_goal_to_ros(self, goal: FibonacciGoal):
        out = Fibonacci.Goal()
        out.order = goal.order
        return out

    def ros_feedback_to_bus(self, feedback) -> FibonacciFeedback:
        return FibonacciFeedback(sequence=list(feedback.sequence))

    def bus_feedback_to_ros(self, feedback: FibonacciFeedback):
        out = Fibonacci.Feedback()
        out.sequence = list(feedback.sequence)
        return out

    def ros_result_to_bus(self, result) -> FibonacciResult:
        return FibonacciResult(sequence=list(result.sequence))

    def bus_result_to_ros(self, result: FibonacciResult):
        out = Fibonacci.Result()
        out.sequence = list(result.sequence)
        return out
```

**Rust**：`impl TypedActionMapper`（`type Ros = …` + 同样六向转换）。**C++**：继承 `TypedActionMapper<Derived, RosAction>`，见 [`ros2_bridge_typed.hpp`](../../bindings/cpp/include/robot_bus/ros2_bridge_typed.hpp)。特殊 QoS 仍可直接 override `ActionMapper::attach`。

---

## 各语言怎么跑

### Rust（`rclrs`）

在 `rclrs` 0.8 上做动态 RPC 实验时，按 ROS 类型名将服务或 Action 注册到执行器需要访问私有的等待集注册接口和节点句柄。因此 Rust 桥使用具体的 ROS 类型创建服务和 Action。接入自定义接口时，实现 `TypedServiceMapper` 或 `TypedActionMapper` 即可。

启用 Cargo 的 `ros2` 功能时，桥使用 `rclrs` 0.8、`ros-env` 0.3 和 `rosidl_runtime_rs` 0.7。构建需要 `AMENT_PREFIX_PATH` 中的 Rust 消息定义（`share/<pkg>/rust/`）以及对应的 ROS 系统库。Nav2、Foxglove 等扩展包可通过自定义 mapper 接入。

安装 ROS 2 Humble 和构建工具（Rust、用于 Rust 桥和预编译 C++ 包的 Protobuf 编译器 35.1、C/C++ 工具链及 pkg-config）后，在仓库根目录执行：

```bash
sudo apt-get install ros-humble-rosidl-generator-rs \
  ros-humble-example-interfaces ros-humble-test-msgs
source /opt/ros/humble/setup.bash
python3 scripts/generate_rust_msgs.py
cargo build -p robot-bus-ros2-perf --bin ros2_bridge_perf
cargo build -p robot-bus-ros2 --features demo --examples
ROS_LOCALHOST_ONLY=1 ROS_DOMAIN_ID=94 RMW_IMPLEMENTATION=rmw_fastrtps_cpp \
  cargo test -p robot-bus-ros2 --features ws \
  --test ros2_bridge -- --test-threads=1
```

请使用带有兼容 Rust 绑定的接口包。Jazzy 环境使用对应的 `ros-jazzy-*` 软件包并执行 `source /opt/ros/jazzy/setup.bash`。在 Jazzy 上做本机测试时，使用 `ROS_AUTOMATIC_DISCOVERY_RANGE=LOCALHOST`。`example_interfaces` 不在 `ros_core` / `ros_base` 里，默认构建不需要它。`demo` feature（Fibonacci mapper、`ros2_bridge_builtin`、`ros2_bridge_custom_add_two_ints`）需要安装 `ros-<distro>-example-interfaces` 及其 Rust 绑定。已验证的环境见[支持与验证状态](support.md)。

### Python（`rclpy`）

```bash
source /opt/ros/humble/setup.bash
just python-dev-ros2   # 或 just python-dev；需本机有 rclpy
```

实现目录：[`bindings/python/robot_bus/ros2_bridge/`](../../bindings/python/robot_bus/ros2_bridge/)（纯 Python）。ROS 侧是 `rclpy` 节点 + executor（后台线程 spin）；bus 侧是 `robot_bus.Node`。`ServiceClient` / `TopicPublisher` / `ActionClient` 进程内线程安全（每个句柄对 ZMQ socket 加 mutex）。`Ros2ToBus` 可在 rclpy executor 线程里直接调用。同一句柄上的并发调用会串行化。Mapper 按需 lazy import。

### C++（`rclcpp`）

- 链接 **`robot_bus_ros2_bridge`**（`ROBOT_BUS_HAS_ROS2`）；无此宏时 `build()` 抛错
- 本机构建：`just cpp-dev-ros2`（需先 `just gen-cpp` + source ROS）
- 包：`robot-bus-ros2-humble` / `robot-bus-ros2-jazzy`（**不** vendor `rcl`）

---

## 运行时

同进程同时持有 ROS 节点（rclrs / rclpy / rclcpp）和 robot-bus `Node`。主循环需推进两侧（`spin` / `spin_once`）：排空 ROS↔bus 队列并驱动 bus。

Python：`bridge.run()` 一直转到 Ctrl+C、SIGTERM 或 ROS 被关闭，然后自动 `bridge.shutdown()`。自己写循环（比如同时驱动另一个 bus `Node`）时用 `with bridge:`，退出时自动关闭。`shutdown()` 可重复调用；`close()` 是它的别名。

```python
with bridge:
    while True:
        my_node.spin_once(0.01)
        bridge.spin_once(0.01)
```

话题转换 / 解码 / 发出失败会丢掉该帧（桥继续转）。`rx` 在转换和解码之前递增，所以失败的样本也算进 `rx`；`tx` 只算 `publish` 返回成功的样本。每座桥有原子计数，`drop_stats()` 返回整桥合计（`convert_fail` / `decode_fail` / `publish_fail`）。ros→bus 的 ZMQ `PUB` 在订阅端高水位满时会静默丢包，`publish` 仍然成功，因此这类丢包不进 `publish_fail`，并且已经算进 `tx`。broker 只转发不拆的帧，也不另计这一次丢弃。失败日志按路由限流（首次 + 每秒至多一条）。`build()` 会打印路由表。每条路由的累计计数以 1 Hz 发到 `/robot_bus/bridges`（控制台 **BRIDGE**）。控制台用相邻两拍算出收/发 msg/s。话题空闲告警见上文「空闲监测」：自该路由启用起、按路由阈值、单调时钟；每次静默只提醒一次，恢复收数后重新布防。lazy 未启用时不提醒。

```python
bridge.drop_stats()  # {"convert_fail": 0, "decode_fail": 0, "publish_fail": 0}
```

```rust
let snap = bridge.drop_stats(); // snap.convert_fail / decode_fail / publish_fail
```

```cpp
auto snap = bridge.drop_stats();  // snap.convert_fail / decode_fail / publish_fail
```

---

## Action 结束状态与调用诊断

bus 客户端调用 ROS Action 时，成功才返回 mapper 编码的结果。ROS 拒绝目标、ABORTED、CANCELED、等待超时及桥接异常分别返回可区分的 bus 错误；不再用空结果代替失败。Rust 分别得到 `BusError::ActionRejected`、`ActionAborted`、`Cancelled`、`Timeout` 或 `Protocol`。Python/C++ 客户端通过异常信息区分；WebSocket 客户端分别收到状态码 9、10、1、4 或 13。等待结果超时后会尽力请求取消 ROS 目标；取消请求不等于对端已经停止。

ROS 客户端调用 bus Action 时，成功映射为 ROS SUCCEEDED，取消映射为 CANCELED，其他错误映射为 ABORTED。C++ 的 `rclcpp` 要求目标先进入取消中状态；若 bus 主动返回取消但 ROS 端没有请求取消，则以 ABORTED 结束，桥诊断仍记录取消。桥已接受 ROS goal 后，bus 返回的拒绝无法再改变此前的接受答复，因此按 ABORTED 结束，并在桥诊断中保留拒绝原因。错误路径不返回部分结果 payload。

服务与 Action 的控制台行显示调用总数、成功、进行中、失败、超时、拒绝、取消、最近结束状态及最近错误。超时和拒绝包含在失败总数中；取消单独统计。这里统计桥接/通信结果，不推断自定义响应中 `success=false` 等业务字段。最近错误在后续成功后仍保留，当前状态显示最近一次结束结果。

内置及 Typed mapper 自动采集调用统计。自定义 `attach` 需通过接线上下文里的 `route_health`（Rust）或 `health`（Python/C++）记录调用开始/结束。

**ROS 客户端调用 bus 服务失败时（`.from_ros → .to_bus`）**：ROS 服务协议本身没有错误通道，只能靠响应字段表达。

三种语言行为一致：

- mapper 提供了 `error_response(message)`（内置 `Trigger` / `SetBool` 都有，返回 `success=False` 加消息），就回复它。
- 没提供的，桥**不回复**，ROS 调用方会超时失败，而不是拿到一个全默认值、看上去像成功的响应。
- 两种情况都会写一条日志（限流，带服务名和原因），控制台的失败计数照常增加。

自定义服务想在失败时回复，且响应类型里要有能表达失败的字段，就实现 `error_response`：

| 语言 | 签名 |
| --- | --- |
| Python | `def error_response(self, message): ...`，返回 ROS 响应 |
| Rust | `fn error_response(&self, message: &str) -> Option<Response>`（默认返回 `None`） |
| C++ | `std::optional<Response> error_response(const std::string &message) const`（默认返回 `std::nullopt`；直接返回 `Response` 也可以） |

Rust 桥会将每个未回复的服务回调挂起，直到桥退出。这是每次失败一点点的泄漏，经常失败的服务建议实现 `error_response`。

部署时同时升级桥、bus 客户端 SDK 和 WebSocket 服务端：新增错误标记 `ACTION_REJECTED` / `ACTION_ABORTED` / `RPC_TIMEOUT` / `RPC_FAILED`；成功结果格式不变，取消沿用 `CANCELLED`。旧版客户端不具备新增错误的分类能力。

各语言在真实 ROS 环境中的服务和 Action 验证范围见[支持状态](support.md)。

---

## 常见问题

1. **未 source ROS** — 三端都会失败。
2. **C++ `ros2_available() == false`** — 未链 `robot_bus_ros2_bridge` / 装的是无桥包。
3. **Python `ros2_available() == False`** — 未安装或未 source 到 `rclpy`。
4. **Rust topic 登记了但跑不起来** — 缺对应 ROS typesupport，或发行版 rust IDL 未 source。

---

## 相关

- C++包与本地构建：[cpp-api.md](cpp-api.md)
- Python SDK：[python-api.md](python-api.md)
- API对比：[api-compare.md](api-compare.md)
