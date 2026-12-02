[English](../en/ros2-bridge-perf-report.md) | 中文

# ROS 2 桥接性能测试报告

2026-12-02 对比了重构前 `29a607e` 和重构后 `df5e625` 的 Rust `Ros2Bridge`。Bus 侧使用同机 ZeroMQ TCP，不走 WebSocket；broker 和桥接在同一进程。另见[原生路径的同机性能对比](performance.md)。

## 结果

以下是两轮实测范围（最小–最大，不是置信区间）。每项先列 p50，再列发送窗口内的实际接收速率；箭头表示重构前 → 重构后。所列吞吐试验最终交付率均为 100%。

- **String，ROS→Bus：** 159–205 → 169–174 µs；两版均达到 5,000 条/秒的搜索上限。
- **String，Bus→ROS：** 176–210 → 171–173 µs；两版均达到 5,000 条/秒的搜索上限。
- **Image，ROS→Bus：** 1.48–1.81 → 2.75–2.77 ms；1,767–2,504 → 1,768–2,502 帧/秒。p99 也从 1.86–2.61 升到 2.88–3.07 ms。延迟回退在两轮中都出现，根因尚未定位。
- **Image，Bus→ROS：** 1.54–1.65 → 1.66–1.76 ms；3,126–3,259 → 3,070–3,282 帧/秒。
- **Trigger，ROS→Bus：** 313–315 → 306–313 µs；3,189–3,375 → 3,158–3,201 次/秒。
- **Trigger，Bus→ROS：** 20.29 → 20.30–20.48 ms；两版均约 50 次/秒。
- **Fibonacci，ROS→Bus：** 5.07 → 5.07–5.10 ms；两版均为 197 次/秒。benchmark 的结果轮询间隔为 5 ms，不能凭此判断亚毫秒级的桥接变化。
- **Fibonacci，Bus→ROS：** 30.38–30.40 → 20.17–20.28 ms；33 → 49–50 次/秒。p99 从 30.51 降至 20.30–20.34 ms。

## 采样方法

- ROS 2 Humble（`rmw_fastrtps_cpp`）、AMD EPYC 9554、release 构建；同场景使用相同 CPU 绑定，按前、后、后、前的顺序采样。话题负载为 64 B String、640×480 RGB8 Image，队列深度 2,048。
- 每方向 200 个串行延迟样本；吞吐以 0.75 秒窗口搜索，要求最终丢失率 ≤1%、发送和窗口内接收速率均达到目标的 90%。搜索范围 20–5,000 Hz，Fibonacci 为 20–1,000 Hz。
- 原 benchmark 把桥接 Action 端设成 `best_effort`，而 ROS 对端使用默认可靠 QoS，导致超时。上面的 Fibonacci 数据来自临时副本，两版均只把桥接 Action 的 ROS QoS 改为 `reliable` 后再测。
- 这组数据只覆盖 Rust、同机和串行 RPC，不能用于推断 Python/C++、跨机网络或连接池在多并发下的性能。

运行入口为 `just perf-ros2-bridge`。[桥接 bench](../../benches/ros2_bridge_perf/README.md) · [功能验证与支持状态](support.md)
