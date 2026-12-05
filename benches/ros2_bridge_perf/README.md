# ros2_bridge_perf

In-process **ROS 2 ↔ robot-bus** goodput / latency (not CI).

Requires sourced Humble/Jazzy (`share/std_msgs/rust`, `share/sensor_msgs/rust`, `share/example_interfaces/rust` come from the distro). See [ros2-bridge.md](../../docs/zh/ros2-bridge.md).

```bash
just perf-ros2-bridge
# or:
cargo run --release -p robot-bus-ros2-perf --bin ros2_bridge_perf
```

> **No before/after numbers yet.** The reports are still "sampling pending". The bridge refactor
> (`ClientPool` / `.concurrency(n)` replacing the per-route RPC mutex, blocking `Deadline`, action
> thread pool) was never benchmarked against the old code. Run this harness on a ROS host with
> `ROS2_BRIDGE_PERF_ONLY` unset, and compare Service / Action rows with `.concurrency(1)` vs the default.

Writes [`docs/zh/ros2-bridge-perf-report.md`](../../docs/zh/ros2-bridge-perf-report.md) and the English twin.

| Variable | Default | Meaning |
|----------|---------|---------|
| `ROS2_BRIDGE_PERF_TRANSPORT` | `tcp` | Bus transport. Use `inproc` to share the broker's ZeroMQ context with the bridge and peers, or `ipc` to use Unix sockets. |
| `ROS2_BRIDGE_PERF_IMAGE_WIDTH` / `_HEIGHT` | `640` / `480` | rgb8 Image size |
| `ROS2_BRIDGE_PERF_MAX_LOSS_PCT` | `1.0` | loss threshold (%) |
| `ROS2_BRIDGE_PERF_GOODPUT_TRIAL_SECS` | `1.0` | trial duration |
| `ROS2_BRIDGE_PERF_GOODPUT_SETTLE_MS` | `100` | Wait after sending before measuring final delivery. |
| `ROS2_BRIDGE_PERF_GOODPUT_RATE_LO` / `_HI` | `50` / `30000` | binary-search Hz |
| `ROS2_BRIDGE_PERF_MSG_LATENCY_SAMPLES` | `200` | paced latency samples |
| `ROS2_BRIDGE_PERF_ONLY` | (empty) | `string` or `image` |
