[English](../en/ros2-bridge-migration.md) | 中文

# ROS 2 桥接：迁移到重构后的 API

三种语言的桥（Rust `robot-bus-ros2`、Python `robot_bus.ros2_bridge`、C++ `robot_bus_ros2_bridge`）都做了重构，新 API 与旧 API **源码不兼容**。读完本页后，按编译器 / `TypeError` 的提示逐处修改即可。日常用法见[桥接指南](ros2-bridge.md)。

## 破坏性变更

| 方面 | 之前 | 现在 |
|------|------|------|
| QoS 类型 | 两端共用 `TopicQos`（有 `bus()` / `sensor_data()` 预设），bus 端必须 best-effort 靠运行时检查 | `from_ros` / `to_ros` 用 `RosQos`，`from_bus` / `to_bus` 用 `BusQos`。`BusQos` 只有深度：`BusQos.stream()`（8）或 `BusQos.depth(n)`。传错类型：Rust / C++ 编译错误，Python 抛 `TypeError` |
| `.add()` | Rust 返回 `Result`，Python 在路由重复时抛异常 | `.add()` 不会失败。重复路由、同一个 bus 话题两个方向都桥、两个 ROS 话题写同一个 bus 话题、同一服务 / Action 被提供两次，统一由 `build()` 一次性报告 |
| 服务 / Action 映射器 | 映射器产出 `bytes`；Rust 有按字符串分发的默认 `attach` | bus 侧是 protobuf 类型，编码由框架负责。Rust：`TypedServiceMapper` / `TypedActionMapper` 新增关联类型 `BusReq` / `BusResp` 与 `BusGoal` / `BusFeedback` / `BusResultMsg`。Python：继承 `ServiceMapper` / `ActionMapper`（`robot_bus.ros2_bridge`），设置 `bus_req` / `bus_resp` / `bus_goal` / `bus_feedback` / `bus_result`，转换方法收发 protobuf 消息。C++：CRTP 映射器里写 `using BusReq = ...;`。Rust 的手写默认 `attach` 已删除，请实现 typed trait |
| ROS 服务调用失败 | 映射器没有失败形态时，回复一个全默认值的响应 | 没有 `error_response(message)` 时不回复，ROS 客户端超时，不会把默认值当成真实结果。`TriggerServiceMapper` / `SetBoolServiceMapper` 回复 `success = false` |
| 并发 | 每条路由同时只有一个调用 | 服务 / Action 路由新增 `.concurrency(n)`（默认：服务 4，Action 8），每个槽位有自己的 bus 客户端。C++ 的 bus → ROS 调用仍在单独的 RPC 线程上逐个执行 |
| 上下文所有权 | 隐式 | `ros_context(RosContextPolicy)`。Rust 默认 `Owned`，Python 和 C++ 默认 `Shared`（不会关闭自己没初始化的上下文）。Python 的 `Ros2Bridge.__del__` 已移除：请用 `with`、`shutdown()` 或 `run()` |
| Rust 发现 | `bus_discover(...)` 立即执行并返回 `Result` | `bus_discover(DiscoverOpts)` 只记录请求，在 `build()` 时才执行 |
| 丢包计数 | 独立的 `DropStats` 对象 | 已移除。`drop_stats()` 由各路由的 `RouteHealth`（即控制台里看到的）汇总得出 |
| Rust 已删除项 | `lookup_topic_mapper*`、`dynamic_rpc`、`typed_rpc`、`spin`、`RefTopicMapper` | 直接挂具体的映射器类型。`registered_topic_types()` 列出内置名称 |
| C++ Fibonacci | 总会编译，依赖 `example_interfaces` | CMake 选项 `ROBOT_BUS_ROS2_DEMO`（默认 `ON`）。设为 `OFF` 时不编译 `FibonacciActionMapper` 及用到它的示例，也不需要 `example_interfaces` |
| 定长数组 | bus 数组长度不对时被静默补齐或截断 | 转换失败，报错里有字段名、期望长度和实际长度 |
| `bridge_id` | Rust 是 UUID，Python 是无连字符的 hex，C++ 是 `名字-时间戳` | 三端统一为带连字符的 UUID v4 |

## 改写一条路由

```rust
// 之前
.from_ros("/chatter", TopicQos::default()).to_bus("/chatter", TopicQos::bus())
// 现在
.from_ros("/chatter", RosQos::default()).to_bus("/chatter", BusQos::stream())
```

```python
# 之前
.from_ros("/chatter", TopicQos.default()).to_bus("/chatter", TopicQos.bus())
# 现在
.from_ros("/chatter", RosQos.default()).to_bus("/chatter", BusQos.stream())
```

```cpp
// 之前
.from_ros("/chatter", robot_bus::TopicQos::ros_default()).to_bus("/chatter", robot_bus::TopicQos::bus())
// 现在
.from_ros("/chatter", robot_bus::RosQos::ros_default()).to_bus("/chatter", robot_bus::BusQos::stream())
```

ROS 端的 `TopicQos.sensor_data()` 改成 `RosQos.sensor_data()`；bus 端如果依赖深度 5，用 `BusQos.depth(5)`。

## 改写自定义 Python 服务映射器

```python
# 之前：bytes 进，bytes 出
def ros_req_to_bus(self, req) -> bytes: return req.SerializeToString()
def bus_resp_to_ros(self, payload: bytes): ...

# 现在：protobuf 进，protobuf 出；编码和解码由桥负责
class AddTwoInts(ServiceMapper):
    bus_req = AddTwoIntsRequest
    bus_resp = AddTwoIntsResponse
    def ros_req_to_bus(self, req): return AddTwoIntsRequest(a=req.a, b=req.b)
    def bus_resp_to_ros(self, resp): ...
```

Rust 和 C++ 的对应写法见 [`examples/ros2_bridge`](../../examples/ros2_bridge/README.md)。

## 无需改代码的行为修正

- bus 上没有任何注册项时，主循环休眠而不是空转；C++ `spin_once` 的超时有上限。
- Rust 和 C++ 新增 `run()`：阻塞到关闭，并把执行器的失败传出来。
- 需求主题一直沉默时，lazy 桥会退回 eager 订阅。`--no-console` 仍会发布这些主题，lazy 路由保持懒订阅。
- Rust 的 bus 错误是类型化的（`BusError::NothingRegistered`、`Timeout`、`Protocol`），不再按消息文本分类；Python 和 C++ 仍按消息文本匹配。
- Rust 桥里的阻塞等待不再用空 waker 轮询。

## 已知缺口

新 API 以[桥接指南](ros2-bridge.md)为准；原计划的几项清理留到以后：泛型路由构建器、把 `Ros2Bridge` 拆成运行时 / lazy 路由 / 观测三部分、C++ 的 `.topic()` 入口与丢包汇总、删除 C++ 内置枚举、Python 路由 dataclass。它们都不改变上面的公开 API。共享常量和跨语言场景在 [`tests/ros2_bridge_conformance`](../../tests/ros2_bridge_conformance/README.md)。
