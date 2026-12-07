English | [中文](../zh/ros2-bridge-migration.md)

# ROS 2 bridge: migrating to the reworked API

The bridge was reworked in all three languages (Rust `robot-bus-ros2`, Python `robot_bus.ros2_bridge`, C++ `robot_bus_ros2_bridge`). The reworked API is **not** source-compatible with the previous one. Read this page once, then follow the compiler / `TypeError` messages. For the day-to-day API see the [bridge guide](ros2-bridge.md).

## Breaking changes

| Area | Before | Now |
|------|--------|-----|
| QoS type | One `TopicQos` for both ends, with `bus()` / `sensor_data()` presets and a run-time check that bus ends are best-effort | `RosQos` for `from_ros` / `to_ros`, `BusQos` for `from_bus` / `to_bus`. `BusQos` is only a depth: `BusQos.stream()` (8) or `BusQos.depth(n)`. Passing the wrong one is a compile error (Rust, C++) or `TypeError` (Python) |
| `.add()` | Rust returned `Result`, Python raised on a duplicate route | `.add()` never fails. Duplicate routes, a bus topic bridged in both directions, two ROS topics feeding one bus topic and a service / action served twice are reported together by `build()` |
| Service / action mappers | Mappers produced `bytes`; Rust had a string-dispatching default `attach` | The bus side is a protobuf type; the framework owns the encoding. Rust: `TypedServiceMapper` / `TypedActionMapper` gained `BusReq` / `BusResp` and `BusGoal` / `BusFeedback` / `BusResultMsg` associated types. Python: subclass `ServiceMapper` / `ActionMapper` (`robot_bus.ros2_bridge`) and set `bus_req` / `bus_resp` / `bus_goal` / `bus_feedback` / `bus_result`; conversion methods take and return protobuf messages. C++: `using BusReq = ...;` in the CRTP mapper. A hand-written Rust `attach` default no longer exists, so implement the typed trait |
| Failed ROS service call | Replied with a default-valued response when the mapper had no failure shape | Without `error_response(message)` nothing is sent and the ROS client times out, so a default-valued response is never read as a real result. `TriggerServiceMapper` / `SetBoolServiceMapper` reply with `success = false` |
| Concurrency | One call in flight per route | `.concurrency(n)` on service / action routes (defaults: 4 services, 8 actions). Each slot has its own bus client. C++ bus → ROS calls still run one at a time on a dedicated RPC thread |
| Context ownership | Implicit | `ros_context(RosContextPolicy)`. Rust default `Owned`, Python and C++ default `Shared` (never shuts a context it did not initialise). Python `Ros2Bridge.__del__` is gone: use `with`, `shutdown()` or `run()` |
| Rust discovery | `bus_discover(...)` ran immediately and returned `Result` | `bus_discover(DiscoverOpts)` only records the request; it runs in `build()` |
| Drop counters | Separate `DropStats` object | Removed. `drop_stats()` sums the per-route `RouteHealth` shown in the console |
| Removed Rust items | `lookup_topic_mapper*`, `dynamic_rpc`, `typed_rpc`, `spin`, `RefTopicMapper` | Mount the concrete mapper type. `registered_topic_types()` lists builtin names |
| C++ Fibonacci | Always built, needed `example_interfaces` | CMake option `ROBOT_BUS_ROS2_DEMO` (default `ON`). With `OFF`, `FibonacciActionMapper` and the examples that use it are not built and `example_interfaces` is not required |
| Fixed-size arrays | A wrong-length bus array was silently padded or truncated | The conversion fails with an error naming the field, expected and actual length |
| `bridge_id` | Rust UUID, Python bare hex, C++ `name-timestamp` | Hyphenated UUID v4 everywhere |

## Rewriting a route

```rust
// before
.from_ros("/chatter", TopicQos::default()).to_bus("/chatter", TopicQos::bus())
// now
.from_ros("/chatter", RosQos::default()).to_bus("/chatter", BusQos::stream())
```

```python
# before
.from_ros("/chatter", TopicQos.default()).to_bus("/chatter", TopicQos.bus())
# now
.from_ros("/chatter", RosQos.default()).to_bus("/chatter", BusQos.stream())
```

```cpp
// before
.from_ros("/chatter", robot_bus::TopicQos::ros_default()).to_bus("/chatter", robot_bus::TopicQos::bus())
// now
.from_ros("/chatter", robot_bus::RosQos::ros_default()).to_bus("/chatter", robot_bus::BusQos::stream())
```

`TopicQos.sensor_data()` on a ROS end becomes `RosQos.sensor_data()`. On a bus end use `BusQos.depth(5)` if you relied on the depth of 5.

## Rewriting a custom Python service mapper

```python
# before: bytes in, bytes out
def ros_req_to_bus(self, req) -> bytes: return req.SerializeToString()
def bus_resp_to_ros(self, payload: bytes): ...

# now: protobuf in, protobuf out; the bridge encodes and decodes
class AddTwoInts(ServiceMapper):
    bus_req = AddTwoIntsRequest
    bus_resp = AddTwoIntsResponse
    def ros_req_to_bus(self, req): return AddTwoIntsRequest(a=req.a, b=req.b)
    def bus_resp_to_ros(self, resp): ...
```

The Rust and C++ equivalents are in [`examples/ros2_bridge`](../../examples/ros2_bridge/README.md).

## Behaviour fixes that need no code change

- The main loop sleeps instead of spinning when the bus has nothing registered, and C++ `spin_once` has an upper bound on its timeout.
- Rust and C++ gained `run()`: it blocks until shutdown and propagates executor failures.
- A lazy bridge falls back to eager subscriptions when the demand topics stay silent. `--no-console` still publishes them, so lazy routes stay lazy.
- Rust bus errors are typed (`BusError::NothingRegistered`, `Timeout`, `Protocol`) instead of being classified by message text. Python and C++ still match the message text.
- Blocking waits in the Rust bridge no longer poll with a no-op waker.

## Known gaps

The reworked API is the one in the [bridge guide](ros2-bridge.md); a few planned clean-ups were left for later: a generic route builder, splitting `Ros2Bridge` into runtime / lazy-route / observer parts, a C++ `.topic()` entry and drop-stat summing, removing the C++ built-in enums, and Python route dataclasses. None of them changes the public API above. Shared constants and cross-language scenarios live in [`tests/ros2_bridge_conformance`](../../tests/ros2_bridge_conformance/README.md).
