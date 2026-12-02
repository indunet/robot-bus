# robot_bus_perf

robot-bus本机性能压测：进程内 `RobotBusBroker`，覆盖 **tcp / ipc / inproc / ws** 的 pub/sub、service、action，以及 **federation**（两个 TCP broker，A→B）。

测试方法与结果见 [Robot Bus 与 ROS 2 性能对比](../../docs/zh/performance.md)。生成的报告写入 `bench-results/zh/perf-report.md` 和 `bench-results/en/perf-report.md`。

- **延迟**：限速抽样（发一条等收到再发）
- **吞吐（主指标）**：在目标速率下限速发送，**二分搜索**丢包 ≤ 1% 的最大可持续速率（max goodput）
- **Action**：ws场景名为 `action SendGoal`，对应一元 goal请求 + server-stream `FEEDBACK` / `RESULT`
- **Federation**：独立一对 broker（各自私有 ZMQ context），publisher/client 在 A、subscriber/server 在 B

## 结构

```
benches/robot_bus_perf/
  main.rs       # cargo bin `robot_bus_perf`
  native.rs     # tcp / ipc / inproc
  federation.rs # two-broker TCP federation
  ws.rs         # WebSocket RPC
  support.rs    # 报告 / 环境 / ScenarioResult
```

## 用法

```bash
just perf
# 或
cargo run --release --bin robot_bus_perf --features ws
```

仅 message（含 federation message）：

```bash
ROBOT_BUS_PERF_ONLY=message cargo run --release --bin robot_bus_perf --features ws
```

仅邦联：

```bash
just perf-federation
# 或
ROBOT_BUS_PERF_ONLY=federation cargo run --release --bin robot_bus_perf --features ws
```

仅本机（跳过邦联）：

```bash
ROBOT_BUS_PERF_ONLY=local cargo run --release --bin robot_bus_perf --features ws
```

常用环境变量：

| 变量 | 默认 | 含义 |
|------|------|------|
| `ROBOT_BUS_PERF_MAX_LOSS_PCT` | `1.0` | 丢包阈值（%） |
| `ROBOT_BUS_PERF_GOODPUT_TRIAL_SECS` | `1.0` | 每档试验时长（秒）；默认按时长发送，避免高速率被条数上限截成短突发 |
| `ROBOT_BUS_PERF_GOODPUT_TRIAL_MSGS` | （空） | 若设置则改为固定条数（冒烟） |
| `ROBOT_BUS_PERF_GOODPUT_RATE_LO` / `_HI` | `1000` / `2000000` | 二分搜索速率范围（Hz） |
| `ROBOT_BUS_PERF_GOODPUT_RATE_STEP` | `1` | 相邻搜索档位的间距（Hz） |
| `ROBOT_BUS_PERF_GOODPUT_SETTLE_MS` | `100` | 停止发送后继续收包的时间 |
| `ROBOT_BUS_PERF_MSG_LATENCY_SAMPLES` | `5000` | 限速延迟抽样次数 |
| `ROBOT_BUS_PERF_TOPIC_THREADS` | `0` | 原生普通话题的工作线程数。`0` 使用单线程执行器，正数为多线程执行器的 worker 数 |
| `ROBOT_BUS_PERF_TOPIC_SEND` | （空） | 原生普通话题的发布对照：`vec-copy` 和 `vec-owned` 都为每帧新建一个 `Vec`，分别借用和移交给发布端；默认 CDR 路径复用缓冲区。 |
| `ROBOT_BUS_PERF_SVC_ITERS` | `10000` | service call次数 |
| `ROBOT_BUS_PERF_ACT_ITERS` | `5000` | action send_goal次数 |
| `ROBOT_BUS_PERF_RPC_WARMUP` | service `50` / action `10` | 每个 RPC 场景的预热次数 |
| `ROBOT_BUS_PERF_SKIP_REPORT` | （空） | 设为非空且非 `0` 时跳过 Markdown 报告生成 |

## 说明

- Message HWM=2048（仅 bench）；与 trial长度配合，避免深队列把过载藏掉。
- 标准输出中的 `RAW trial`、`RAW latency` 和 `RAW result` 使用 JSON。保留完整输出可核对每档的唯一接收数、跨轮消息、重复、发送与排空边界，以及单条延迟样本。
- 指标为单机本机回环，机器相关，不作为 CI门槛。

## Stateful native topics

Run `ROBOT_BUS_PERF_ONLY=cdr-topic ROBOT_BUS_PERF_TOPIC_QOS=transient-local cargo run --release -p robot-bus-perf` to benchmark the native stateful publisher and subscription over TCP, IPC, and inproc. `RAW replay` reports registration-to-first-callback time for a sample written before the subscription, with the underlying subscriber already connected. `RAW trial` reports the paced live update runs. The default path measures ordinary topics for comparison.
