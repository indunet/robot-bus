[English](../en/ros2-bridge-perf-report.md) | 中文

# ROS 2 Bridge 性能测试报告

由 `just perf-ros2-bridge`（`ros2_bridge_perf`）生成，**不进 CI**。

## 环境

- robot-bus: 3.4.1
- 逻辑 CPU: 256
- Bus transport: tcp
- Image: 640x480 rgb8
- String payload: 64 bytes; QoS KeepLast(2048) best_effort

## 方法

- 进程内 broker + `Ros2Bridge`；ROS 与 bus 各一条 peer。
- 场景：64B `std_msgs/String`；Image 默认 640×480 rgb8；Trigger / Fibonacci 双向（KeepLast 与 topic 档一致）。
- Fibonacci 双向的 ROS 端使用可靠 QoS（`reliable`），与 ROS 对端默认值匹配。
- 吞吐试验每档发送 1.00 秒，搜索最终丢包率 ≤ 1% 的最大可持续速率。
- 延迟：另做限速抽样（发一条等收到再发）。

## 结果

| scenario | sent | recv | pub/s | sub/s | delivery | p50 (µs) | p99 (µs) |
|----------|------|------|-------|-------|----------|----------|----------|
| string ROS→bus | 30001 | 30001 | 30000 | 29976 | 100.0% | 197 | 392 |
| string bus→ROS | 26253 | 26598 | 26252 | 25000 | 101.3% | 225 | 349 |
| image 640x480 ROS→bus | 852 | 852 | 852 | 851 | 100.0% | 2419 | 2836 |
| image 640x480 bus→ROS | 1394 | 1715 | 1393 | 1532 | 123.0% | 2494 | 3040 |
| trigger ROS→bus | 2919 | 2919 | 2918 | 2918 | 100.0% | 399 | 1154 |
| trigger bus→ROS | 2815 | 2815 | 2815 | 2815 | 100.0% | 432 | 640 |
| fibonacci ROS→bus | 195 | 195 | 195 | 195 | 100.0% | 5140 | 5172 |
| fibonacci bus→ROS | 77 | 77 | 77 | 77 | 100.0% | 800 | 1582 |

