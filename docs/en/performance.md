English | [中文](../zh/performance.md)

# Robot Bus and ROS 2 performance comparison

[Pre-encoded CDR Topic](#matched-pre-encoded-cdr-topic-workload) · [Sensor payloads](#camera-and-lidar-sizes) · [One-to-many fan-out](#one-to-many-fan-out) · [Native Topic, Service, and Action APIs](#native-api-performance) · [Archive and reproduction](#archive-and-reproduction)

## 2026-11-20 same-host retest

Robot Bus 2.4.0 and ROS 2 Humble each ran three rounds on the same host. The pre-encoded CDR Topic runs used the same application data, encoding, and fixed send rates. The native API runs used each system's own message path and executor, and the tables also include later Robot Bus retests on the host.

The AMD EPYC 9554 host had 256 logical CPUs, 755 GiB of memory, and Linux 5.15.0-203-generic. Docker 29.1.3 ran `ros:humble-ros-base` (Ubuntu 22.04.5, x86_64) pinned to logical CPUs 32–39 on eight physical cores, with an 8 GiB memory limit and 512 MiB of shared memory. Robot Bus used Rust 1.100.0 and ZeroMQ 4.3.4. ROS 2 used GCC 11.4, `rclcpp` 16.0.21, `rmw_fastrtps_cpp` 6.2.10, and Fast DDS 2.6.12. Both used release builds based on `b9b414e35f0274bdcef19843562ca8ca770d5685` with the archived benchmark revisions applied.

## Matched pre-encoded CDR Topic workload

The earlier Robot Bus Topic runs sent raw bytes, while ROS 2 used typed `UInt8MultiArray`. In this workload both paths send the same **80 B CDR layout**, with a 16 B prefix for encapsulation and array metadata and 64 B of application data. Before timing, ROS 2 generates and validates the template with the installed RMW. The timed ROS 2 path uses `GenericPublisher` and `GenericSubscription` with serialized buffers. Both publishers reuse a buffer and stamp only the timestamp, trial ID and sequence. Both subscribers validate the prefix and read those fields directly. Timing excludes application message encoding and decoding and includes middleware copying, framing, queues, forwarding and callbacks. [ROS 2 serialized publication](https://github.com/ros2/rclcpp/blob/16.0.21/rclcpp/src/rclcpp/generic_publisher.cpp#L21-L29) · [ROS 2 serialized subscription](https://github.com/ros2/rclcpp/blob/16.0.21/rclcpp/src/rclcpp/generic_subscription.cpp#L42-L48)

Runs were sequential in one Humble container with CPUs 32–39, 8 GiB of memory and 512 MiB of shared memory. Each path used one publisher, one subscriber and one application receive executor thread. Robot Bus ran TCP, IPC and inproc. ROS 2 ran isolated SHM and loopback UDPv4. Both used best effort and a configured depth of 2048 at the ZeroMQ HWM or DDS KeepLast layer, respectively. Three rounds at each target of 1,000, 10,000 and 50,000 messages/s used a 3 s send window and 100 ms drain. Separate one-at-a-time latency runs used 500 samples. At load we sampled delivered messages whose sequence number was divisible by 16, including arrivals during the drain.

Each cell shows the median [minimum–maximum] across rounds. Receive rates use the send window, and delivery is measured after draining. Latency uses nearest-rank percentiles over delivered samples.

| Target/s | Route | Sent/s | Received in window/s | Delivery % | One-at-a-time p50 µs | Loaded p50 µs | Loaded p99 µs |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | Robot Bus TCP | 1,000 [1,000–1,000] | 1,000 [1,000–1,000] | 100.00 [100.00–100.00] | 145 [141–151] | 121 [121–127] | 192 [146–194] |
| 1,000 | Robot Bus IPC | 1,000 [1,000–1,000] | 1,000 [1,000–1,000] | 100.00 [100.00–100.00] | 117 [107–122] | 108 [107–109] | 131 [128–143] |
| 1,000 | Robot Bus inproc | 1,000 [1,000–1,000] | 1,000 [1,000–1,000] | 100.00 [100.00–100.00] | 55 [50–56] | 48 [48–48] | 57 [57–61] |
| 1,000 | ROS 2 SHM | 1,000 [1,000–1,000] | 1,000 [1,000–1,000] | 100.00 [100.00–100.00] | 32 [31–33] | 33 [30–34] | 37 [36–40] |
| 1,000 | ROS 2 UDPv4 | 1,000 [1,000–1,000] | 1,000 [1,000–1,000] | 100.00 [100.00–100.00] | 37 [30–43] | 35 [29–37] | 48 [43–49] |
| 10,000 | Robot Bus TCP | 10,000 [10,000–10,000] | 10,000 [10,000–10,000] | 100.00 [100.00–100.00] | 145 [132–145] | 94 [94–94] | 124 [122–152] |
| 10,000 | Robot Bus IPC | 10,000 [10,000–10,000] | 10,000 [10,000–10,000] | 100.00 [100.00–100.00] | 108 [100–124] | 93 [93–93] | 111 [107–147] |
| 10,000 | Robot Bus inproc | 10,000 [10,000–10,000] | 10,000 [10,000–10,000] | 100.00 [100.00–100.00] | 50 [49–52] | 39 [39–39] | 46 [45–50] |
| 10,000 | ROS 2 SHM | 10,000 [10,000–10,000] | 10,000 [10,000–10,000] | 100.00 [100.00–100.00] | 33 [28–33] | 25 [25–25] | 29 [28–29] |
| 10,000 | ROS 2 UDPv4 | 10,000 [10,000–10,000] | 10,000 [10,000–10,000] | 100.00 [100.00–100.00] | 36 [35–36] | 29 [29–29] | 34 [33–36] |
| 50,000 | Robot Bus TCP | 50,000 [50,000–50,000] | 49,999 [49,999–49,999] | 100.00 [100.00–100.00] | 125 [116–144] | 70 [69–75] | 179 [161–188] |
| 50,000 | Robot Bus IPC | 50,000 [50,000–50,000] | 49,999 [49,999–49,999] | 100.00 [100.00–100.00] | 123 [108–124] | 52 [48–52] | 117 [115–119] |
| 50,000 | Robot Bus inproc | 50,000 [50,000–50,000] | 50,000 [50,000–50,000] | 100.00 [100.00–100.00] | 50 [49–55] | 21 [21–21] | 39 [32–39] |
| 50,000 | ROS 2 SHM | 50,000 [50,000–50,000] | 50,000 [50,000–50,000] | 100.00 [100.00–100.00] | 32 [23–33] | 18 [18–18] | 23 [23–23] |
| 50,000 | ROS 2 UDPv4 | 50,000 [50,000–50,000] | 50,000 [50,000–50,000] | 100.00 [100.00–100.00] | 37 [36–39] | 21 [21–21] | 27 [27–34] |

All 45 trials across the three rates delivered every message after draining. At 50,000 messages/s, all five paths received close to the target during the send window. The median loaded p99 was 179 µs for Robot Bus TCP and 23 µs for ROS 2 SHM, about one eighth of the TCP figure at that rate.

Per-run logs, environment, run order and samples are archived locally in `bench-results/20261120-190137-matched-cdr-topic/measurements/`. `execution.tsv` includes UDP datagram counts and `raw.jsonl` includes raw counts and latency samples.

Build both release binaries in the same Linux container and run the [benchmark script](../../benches/topic_cdr_perf/run.sh) and [summary validator](../../benches/topic_cdr_perf/summarize.py).

```bash
source /opt/ros/humble/setup.bash
cargo build --release -p robot-bus-perf --bin robot_bus_perf
bash benches/ros2_perf/run.sh --local --build-only
source benches/ros2_perf/_ws/install/setup.bash
bash benches/topic_cdr_perf/run.sh \
  target/release/robot_bus_perf \
  benches/ros2_perf/_ws/install/ros2_perf/lib/ros2_perf/ros2_perf_bench \
  bench-results/replay-cdr-topic
python3 benches/topic_cdr_perf/summarize.py bench-results/replay-cdr-topic
```

### Throughput under higher load

The follow-up used the same release binary and DDS profile hashes, host, Docker image and resource limits. It ran all five paths at **75,000, 100,000, 200,000 and 400,000 messages/s**, three rounds per path and target. Each trial sent for 3 s and drained for 100 ms. The fixed targets were tested independently to capture repeat-run variation.

A round passed if both rates during the send window reached 90% of the target and loss after the drain was at most 1%. Rates and loss are the median [minimum–maximum] across three rounds. The last column counts qualifying rounds individually.

| Target/s | Route | Sent/s | Received in window/s | Loss after drain (%) | Passed |
| ---: | --- | ---: | ---: | ---: | ---: |
| 75,000 | Robot Bus TCP | 75,002 [75,002–75,002] | 75,000 [75,000–75,001] | 0.00 [0.00–0.00] | 3/3 |
| 75,000 | Robot Bus IPC | 75,002 [75,002–75,002] | 75,001 [75,001–75,001] | 0.00 [0.00–0.00] | 3/3 |
| 75,000 | Robot Bus inproc | 75,002 [75,002–75,002] | 75,002 [75,002–75,002] | 0.00 [0.00–0.00] | 3/3 |
| 75,000 | ROS 2 SHM | 75,002 [75,002–75,002] | 75,002 [75,002–75,002] | 0.00 [0.00–0.00] | 3/3 |
| 75,000 | ROS 2 UDPv4 | 75,002 [75,002–75,002] | 75,002 [74,968–75,002] | 0.00 [0.00–0.04] | 3/3 |
| 100,000 | Robot Bus TCP | 100,000 [100,000–100,000] | 99,998 [99,997–99,998] | 0.00 [0.00–0.00] | 3/3 |
| 100,000 | Robot Bus IPC | 100,000 [100,000–100,000] | 99,999 [99,998–99,999] | 0.00 [0.00–0.00] | 3/3 |
| 100,000 | Robot Bus inproc | 100,000 [100,000–100,000] | 100,000 [99,999–100,000] | 0.00 [0.00–0.00] | 3/3 |
| 100,000 | ROS 2 SHM | 100,000 [100,000–100,000] | 98,924 [98,585–99,102] | 1.08 [0.90–1.42] | 1/3 |
| 100,000 | ROS 2 UDPv4 | 100,000 [100,000–100,000] | 97,597 [97,259–100,000] | 2.40 [0.00–2.74] | 1/3 |
| 200,000 | Robot Bus TCP | 200,000 [200,000–200,000] | 199,995 [199,992–199,995] | 0.00 [0.00–0.00] | 3/3 |
| 200,000 | Robot Bus IPC | 200,000 [200,000–200,000] | 199,997 [199,996–199,997] | 0.00 [0.00–0.00] | 3/3 |
| 200,000 | Robot Bus inproc | 200,000 [200,000–200,000] | 199,999 [199,999–199,999] | 0.00 [0.00–0.00] | 3/3 |
| 200,000 | ROS 2 SHM | 200,000 [200,000–200,000] | 112,187 [112,101–112,505] | 43.57 [43.41–43.61] | 0/3 |
| 200,000 | ROS 2 UDPv4 | 188,229 [187,794–191,364] | 136,793 [133,618–141,282] | 26.79 [25.81–28.65] | 0/3 |
| 400,000 | Robot Bus TCP | 400,000 [400,000–400,000] | 356,621 [352,171–380,218] | 5.80 [0.00–6.88] | 1/3 |
| 400,000 | Robot Bus IPC | 400,000 [400,000–400,000] | 396,263 [395,880–396,791] | 0.93 [0.80–1.03] | 2/3 |
| 400,000 | Robot Bus inproc | 400,000 [400,000–400,000] | 396,900 [396,710–396,941] | 0.77 [0.76–0.82] | 3/3 |
| 400,000 | ROS 2 SHM | 400,000 [399,999–400,000] | 69,939 [69,282–71,907] | 82.33 [81.84–82.50] | 0/3 |
| 400,000 | ROS 2 UDPv4 | 189,019 [188,053–189,191] | 125,392 [122,859–136,482] | 33.30 [27.06–34.70] | 0/3 |

The highest tested target that passed all three rounds was 200,000 messages/s for Robot Bus TCP, 200,000 messages/s for Robot Bus IPC, 400,000 messages/s for Robot Bus inproc, 75,000 messages/s for ROS 2 SHM, 75,000 messages/s for ROS 2 UDP. Measurements and per-round logs are archived locally in `bench-results/20261120-191302-matched-cdr-throughput/measurements/`.

Set `TOPIC_CDR_PERF_RATES='75000 100000 200000 400000'` before invoking the runner to reproduce the higher-load tests. The figures describe the matched pre-encoded Topic paths on this host over three 3 s windows.

### Camera and lidar sizes

The comparison above uses 64 B of application data. This run keeps the same pre-encoded CDR layout and changes the application payload to 256 KiB, 640×480 RGB (921,600 B), and 1920×1080 RGB (6,220,800 B). The first is about one mid-size lidar sweep or a compressed image. The other two are uncompressed camera frames. This section was rerun on 2026-12-02 with Robot Bus 3.3.0 (commit `a0876ca`) and ROS 2 Humble in the same container and the same batch. The November 20 table, measured with 2.4.0, is kept in `bench-results/20261120-2132-sensor-payload/`.

The fixed rates were 10 and 30 messages/s, three rounds each, with a 3 s send window and 100 ms drain. Both sides used queue depth 8. A depth of 2048, as used for the 64 B runs, would hold more than 12 GiB of 1080p frames on one side, and sensor streams usually keep only the latest frames. The ROS 2 SHM profile for this run allows a 12 MiB sample and a 128 MiB segment. The 64 KiB cap in the 64 B profile cannot carry these frames. UDP stayed on loopback, with the kernel's default 208 KiB socket buffers. The container limits were unchanged: CPUs 32–39, 8 GiB of memory, and 512 MiB of `/dev/shm`.

A round passed when both send-window rates reached 90% of the target and loss after draining was at most 1%. One-at-a-time latency sends the next message only after the previous one arrives. If a message is not received within 2 s, that path stops and its rate trial does not run.

| Payload | Target/s | Route | Sent/s | Received in window/s | Loss after drain (%) | One-at-a-time p50 (µs) | Loaded p50 (µs) | Loaded p99 (µs) | Passed |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 256 KiB | 10 | Robot Bus TCP | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 368 [364–371] | 369 [363–380] | 760 [743–775] | 3/3 |
| 256 KiB | 10 | Robot Bus IPC | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 342 [339–349] | 348 [345–353] | 704 [699–738] | 3/3 |
| 256 KiB | 10 | Robot Bus inproc | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 78 [75–80] | 84 [79–87] | 289 [280–303] | 3/3 |
| 256 KiB | 10 | ROS 2 SHM | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 189 [179–197] | 196 [175–222] | 458 [411–463] | 3/3 |
| 256 KiB | 10 | ROS 2 UDPv4 | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 193 [159–244] | 188 [154–245] | 519 [484–523] | 3/3 |
| 256 KiB | 30 | Robot Bus TCP | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 367 [367–387] | 742 [705–762] | 823 [816–862] | 3/3 |
| 256 KiB | 30 | Robot Bus IPC | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 345 [326–355] | 694 [653–697] | 711 [711–760] | 3/3 |
| 256 KiB | 30 | Robot Bus inproc | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 79 [79–80] | 252 [246–254] | 276 [275–279] | 3/3 |
| 256 KiB | 30 | ROS 2 SHM | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 182 [182–183] | 347 [330–383] | 395 [349–396] | 3/3 |
| 256 KiB | 30 | ROS 2 UDPv4 | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 192 [191–193] | 379 [363–381] | 426 [399–431] | 3/3 |
| 640×480 RGB | 10 | Robot Bus TCP | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 822 [785–916] | 823 [786–920] | 1,331 [1,319–1,337] | 3/3 |
| 640×480 RGB | 10 | Robot Bus IPC | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 753 [718–783] | 757 [725–777] | 1,187 [1,163–1,188] | 3/3 |
| 640×480 RGB | 10 | Robot Bus inproc | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 100 [89–106] | 107 [102–112] | 315 [305–365] | 3/3 |
| 640×480 RGB | 10 | ROS 2 SHM | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 480 [480–508] | 470 [457–479] | 775 [772–778] | 3/3 |
| 640×480 RGB | 10 | ROS 2 UDPv4 | 10 [10–10] | 10 [9–10] | 0.00 [0.00–6.67] | 552 [513–577] | 520 [500–562] | 811 [740–897] | 2/3 |
| 640×480 RGB | 30 | Robot Bus TCP | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 797 [414–902] | 974 [835–1,221] | 1,266 [843–1,291] | 3/3 |
| 640×480 RGB | 30 | Robot Bus IPC | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 750 [371–862] | 1,130 [757–1,204] | 1,302 [776–1,318] | 3/3 |
| 640×480 RGB | 30 | Robot Bus inproc | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 116 [99–119] | 291 [290–314] | 297 [296–330] | 3/3 |
| 640×480 RGB | 30 | ROS 2 SHM | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 469 [304–533] | 718 [624–722] | 723 [659–793] | 3/3 |
| 640×480 RGB | 30 | ROS 2 UDPv4 | 30 [30–30] | 30 [30–30] | 0.00 [0.00–1.11] | 520 [486–575] | 822 [813–872] | 877 [845–912] | 2/3 |
| 1920×1080 RGB | 10 | Robot Bus TCP | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 3,472 [2,567–3,478] | 3,506 [2,582–3,509] | 5,732 [3,584–6,062] | 3/3 |
| 1920×1080 RGB | 10 | Robot Bus IPC | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 2,209 [2,180–3,305] | 2,106 [2,062–2,203] | 5,589 [5,357–5,973] | 3/3 |
| 1920×1080 RGB | 10 | Robot Bus inproc | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 299 [298–331] | 303 [296–309] | 742 [534–765] | 3/3 |
| 1920×1080 RGB | 10 | ROS 2 SHM | 10 [10–10] | 10 [10–10] | 0.00 [0.00–0.00] | 2,802 [2,691–2,802] | 6,772 [6,767–6,914] | 13,556 [13,262–13,563] | 3/3 |
| 1920×1080 RGB | 10 | ROS 2 UDPv4 | 10 [10–10] | 9 [9–9] | 6.67 [6.67–10.00] | — | 4,985 [4,765–5,072] | 4,985 [4,765–5,072] | 0/3 |
| 1920×1080 RGB | 30 | Robot Bus TCP | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 3,491 [3,478–3,619] | 5,263 [5,214–5,485] | 5,576 [5,545–5,622] | 3/3 |
| 1920×1080 RGB | 30 | Robot Bus IPC | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 2,245 [2,121–3,459] | 5,219 [4,885–5,221] | 5,300 [4,910–5,306] | 3/3 |
| 1920×1080 RGB | 30 | Robot Bus inproc | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 307 [296–309] | 619 [601–652] | 649 [630–675] | 3/3 |
| 1920×1080 RGB | 30 | ROS 2 SHM | 30 [30–30] | 30 [30–30] | 0.00 [0.00–0.00] | 2,764 [2,654–2,801] | 13,274 [13,214–13,699] | 13,967 [13,351–15,328] | 3/3 |
| 1920×1080 RGB | 30 | ROS 2 UDPv4 | 30 [30–30] | 29 [19–29] | 3.33 [2.22–35.56] | — | 4,550 [4,404–4,649] | 4,685 [4,418–4,883] | 0/3 |

**Latencies in the table are in microseconds (µs)**: 2,900 µs is 2.9 ms, not 2.9 s. For example, at 640×480 RGB and 30 frames/s, Robot Bus TCP had a loaded p50 of 2,841 µs (2.841 ms) and a loaded p99 of 2,942 µs (2.942 ms). The one-at-a-time p50 is from a separate test that waits for the callback before sending again.

1080p at 30 messages/s is about 187 MB/s of application data. Robot Bus TCP, IPC, and inproc, and ROS 2 SHM, delivered every frame in all three rounds. One-at-a-time median p50 on that row was 0.31 ms for inproc, 2.25 ms for IPC, 2.76 ms for SHM, and 3.49 ms for TCP. Loaded p50 / p99 in the fixed-rate window were 0.62 / 0.65 ms for inproc, 5.22 / 5.30 ms for IPC, 5.26 / 5.58 ms for TCP, and 13.27 / 13.97 ms for SHM. With one subscriber and 1080p frames, Robot Bus IPC and TCP are in the same range as SHM and have lower loaded latency. SHM's loaded latency is far above its own one-at-a-time latency; this run did not isolate why. SHM is faster on smaller frames: one-at-a-time p50 at 256 KiB is 0.18 ms for SHM, 0.35 ms for IPC, and 0.37 ms for TCP; at 640×480 it is 0.47–0.48 ms for SHM, 0.75 ms for IPC, and 0.80–0.82 ms for TCP. The 3 s window at 10 messages/s samples only about 2 loaded latencies per round, so that row's loaded p99 is effectively the sample maximum.

Against the November 20 table, on the same host with the same container limits, ROS 2 SHM at 1080p and 30 messages/s is unchanged (one-at-a-time p50 2.72 → 2.76 ms). Robot Bus went from 23.2 → 3.49 ms for TCP, 25.2 → 2.25 ms for IPC, and 5.5 → 0.31 ms for inproc. Between the two runs Robot Bus moved from 2.4.0 to 3.3.0; the receive-buffer sharing, allocation, and executor changes in that span are covered by the QoS and copy retests on this page, and their individual contributions were not separated here. For multi-subscriber latency and CPU use, see [One-to-many fan-out](#one-to-many-fan-out).

UDP delivered both 256 KiB rates in all three rounds. At 640×480, each rate had one round that did not pass (6.67% loss at 10 messages/s, 1.11% at 30 messages/s), giving 2/3. At 1080p on the first run, a message did not arrive within 2 s during one-at-a-time sampling, so the rate trial was skipped. Those two cells were rerun at the same fixed rate with one-at-a-time sampling turned off: the median loss was 6.67% at 10 messages/s and 3.33% at 30 messages/s (the worst round lost 35.56%), and no round passed in either. A dash in the one-at-a-time column means that cell has no one-at-a-time samples; the 1080p UDP loaded latencies come from only 1–5 samples in the rerun windows. The kernel UDP socket buffer is 208 KiB, which is smaller than these frames, so fragments are dropped. The rerun logs are in `bench-results/20261202-sensor-payload/udp-rate/`.

Logs are in `bench-results/20261202-sensor-payload/`, including the environment, hashes of both binaries and the Fast DDS profiles, per-round raw logs, and `summary.md`. To reproduce, build both Release binaries in the same container, run [run_sensor.sh](../../benches/topic_cdr_perf/run_sensor.sh), and summarize with [summarize_sensor.py](../../benches/topic_cdr_perf/summarize_sensor.py). The defaults are the sizes and rates above, with queue depth 8. For the UDP rerun, set `ROS2_PERF_MSG_LATENCY_SAMPLES=0` on the ROS 2 program and keep the other variables as in the runner. The December 1 Robot Bus-only copy comparison (including `Vec` ownership transfer) is in `bench-results/20261201-zmq-copy/`. The 64 B runner and its Fast DDS profiles are unchanged.

### One-to-many fan-out

On 2026-12-02, Robot Bus 3.3.0 (commit `a0876ca`) and ROS 2 Humble were rerun on an AMD EPYC 9554; the first run used commit `a0876ca`; a second run, after the I/O-thread change described below, is what the numbers on this page come from. One publisher sent pre-encoded CDR on one topic to 1, 2, 4, or 8 subscribers. The workloads were 64 B at 10,000 messages/s, 640×480 RGB (921,600 B/frame) at 10 or 30 frames/s, and one added set with 1080p RGB (6,220,800 B) at 30 frames/s. Each system ran in a single process with a separate node and callback executor thread for each subscriber. Robot Bus used a separate SUB socket per node and routed through its broker. For TCP and IPC, the publisher, every subscriber node, and the broker (started with `RobotBusBroker::start`) each had a ZeroMQ context of their own, as separate processes would; inproc requires one shared context. ROS 2 used a dedicated Fast DDS SHM transport profile with intra-process delivery disabled. These results do not measure fan-out across processes or loaned-message zero-copy.

Both Release binaries ran sequentially in the same isolated container with CPUs 32–39, 8 GiB of memory, and 512 MiB of `/dev/shm`. Robot Bus ZeroMQ HWM and ROS 2 best-effort KeepLast depth were 2048 for small messages and 8 for images. Each cell covers three rounds: wait for a warmup message to reach every subscriber, send at a fixed rate for 3 seconds, then drain for 100 ms. Completion latency is measured from before publish to the last subscriber entering its callback for that sequence number. P50 and p99 use only sequences that arrived at every subscriber before the cutoff; the summary also reports the worst subscriber's delivery rate and the fraction that reached everyone. At 10 fps, each round has at most 30 frames, so p99 is the slowest frame in that round.

**Every trial delivered every message to every subscriber**: 72 trials at 640×480 and below, plus 24 at 1080p, with no loss or duplicates. The slowest subscriber's in-window receive rate reached the target in all of them. These are fixed-load results, not maximum throughput. No UDP output was observed in any SHM trial.

Median completion p50 across the three rounds, in order of **1 / 2 / 4 / 8 subscribers**:

- **64 B at 10,000 messages/s (µs)**: ROS 2 SHM `23 / 26 / 34 / 50`; Robot Bus TCP `123 / 114 / 96 / 91`, IPC `108 / 101 / 88 / 79`, inproc `49 / 54 / 61 / 63`.
- **640×480 RGB at 10 fps (ms)**: ROS 2 SHM `0.76 / 0.83 / 0.82 / 1.04`; Robot Bus TCP `1.20 / 1.22 / 1.52 / 1.99`, IPC `1.09 / 1.11 / 1.26 / 1.60`, inproc `0.33 / 0.34 / 0.36 / 0.37`.
- **640×480 RGB at 30 fps (ms)**: ROS 2 SHM `0.71 / 0.73 / 0.82 / 0.95`; Robot Bus TCP `1.09 / 1.13 / 1.47 / 1.86`, IPC `1.02 / 1.10 / 1.24 / 1.55`, inproc `0.31 / 0.31 / 0.32 / 0.33`.
- **1080p RGB at 30 fps (ms)**: ROS 2 SHM `3.59 / 3.99 / 4.01 / 5.92`; Robot Bus TCP `4.66 / 5.14 / 5.10 / 9.14`, IPC `3.78 / 3.81 / 5.39 / 6.37`, inproc `0.61 / 0.63 / 0.63 / 0.62`.

With **8 subscribers**:

- **64 B**: TCP and IPC p50 were 1.8× and 1.6× the SHM p50. Their p99 values were 0.13 ms and 0.11 ms versus 0.07 ms for SHM.
- **640×480**: TCP p50 was about 1.9–2.0× SHM, IPC about 1.5–1.6×, and inproc about 0.35×. At 10 fps, completion p99 for TCP / IPC / inproc / SHM was 2.74 / 2.33 / 0.43 / 1.07 ms; at 30 fps it was 2.51 / 2.16 / 0.39 / 1.23 ms.
- **1080p**: TCP and IPC p50 were 1.5× and 1.1× SHM. Their p99 values were 13.88 ms and 9.75 ms versus 6.57 ms for SHM (2.1× and 1.5×). inproc was 0.62 ms, about 0.10× SHM.

As subscribers are added, SHM latency rises slowly. Robot Bus TCP and IPC still grow with the subscriber count, because the broker writes a separate copy to each subscriber's socket and a large frame costs one more kernel copy per subscriber, but the growth is much smaller than in the first run. At 1080p the odd pattern of that first run (one subscriber 14 ms, two subscribers 7–8 ms, four subscribers 15–20 ms) is gone: p50 now rises from 3.8 to 6.4 ms for IPC and from 4.7 to 9.1 ms for TCP, with two to three-fold lower p99.

**What caused the first run's anomaly.** Two separate things, neither of them the allocator setting by itself:

1. **Test layout.** The first run put the broker, the publisher, and every subscriber in one ZeroMQ context. That is not what separate processes look like, and it made glibc repeatedly trim and refault the per-frame 6 MB buffers of a non-main arena (`madvise(MADV_DONTNEED)` on every frame), which is why `GLIBC_TUNABLES` helped the single-subscriber cell. Giving each node its own context removed the pattern without any allocator setting. Single-run probes (8 CPUs, 1080p × 30 fps, one round each) over IPC went from 5.4 / 7.6 / 14.6 / 20.6 ms to 3.7 / 5.4 / 8.1 / 13.3 ms for 1 / 2 / 4 / 8 subscribers from this change alone.
2. **One libzmq I/O thread.** A ZeroMQ context has one I/O thread by default, and every copy between a socket and the kernel runs on it. The broker therefore wrote a 6 MB frame to its subscribers strictly one after another. `RobotBusBroker::start` now gives its context up to 4 I/O threads (`ROBOT_BUS_IO_THREADS` overrides). With separate contexts in both cases, the same probes over IPC went from 13.3 to 6.9 ms at eight subscribers and from 8.1 to 5.6 ms at four, and did not change at one or two. TCP behaved the same way (15.1 → 8.2 ms at eight).

Cost: the changed broker uses more CPU for small messages, partly because the nodes now also have their own I/O threads (see the CPU section). Small-message latency did not change. The earlier shared-context results are kept in `bench-results/20261202-cdr-fanout/` and `bench-results/20261202-cdr-fanout-1080p/` for comparison; the layout and the I/O-thread change were not run separately across the full matrix, only in the probes above.

Raw callback timestamps, execution logs, binary hashes, and the full results are in `bench-results/20261202-cdr-fanout-separate/` (640×480 and below) and `bench-results/20261202-cdr-fanout-separate-1080p/` (1080p); these are the numbers above. Each `summary.csv` includes the three-round ranges, CPU, and ratios to SHM for every setting. The earlier shared-context run is in `bench-results/20261202-cdr-fanout/` and `bench-results/20261202-cdr-fanout-1080p/` (`malloc-diag/` holds the allocator diagnostic), and the first measurement from 2026-12-01 remains in `bench-results/20261201-cdr-fanout/` and `bench-results/20261201-cdr-fanout-cpu/`.

Build both Release binaries and source Humble and the benchmark overlay, then run [run_fanout.sh](../../benches/topic_cdr_perf/run_fanout.sh) and validate and export the results with [summarize_fanout.py](../../benches/topic_cdr_perf/summarize_fanout.py). Prefix the runner command with `TOPIC_CDR_FANOUT_NODE_CONTEXTS=separate` for the layout above (omit it for the original one-context layout). For the 1080p set, also add `TOPIC_CDR_FANOUT_WORKLOADS='6220800:30'`:

```bash
bash benches/topic_cdr_perf/run_fanout.sh \
  target/release/robot_bus_perf \
  benches/ros2_perf/_ws/install/ros2_perf/lib/ros2_perf/ros2_perf_bench \
  bench-results/replay-fanout
python3 benches/topic_cdr_perf/summarize_fanout.py bench-results/replay-fanout
```

#### CPU usage at matched load

CPU comes from the same trials as the latencies above: the same CPU affinity, process layout, and loads. The Linux process CPU clock counts user and kernel CPU time across all threads, including the Robot Bus broker and ZeroMQ threads or the ROS 2 Fast DDS threads. Only the 3-second send window is counted, excluding connection setup, warm-up, drain, and reporting. **100% means one logical CPU was fully busy**; multi-threaded totals can exceed 100%. Divide by eight to express usage as a percentage of all eight assigned logical CPUs.

The publisher busy-waits to pace the 10,000 messages/s test. At the lower image rates, it sleeps first and spins briefly before each send. The CSV separates publisher-thread CPU from all other threads, but publisher-thread CPU still combines pacing and synchronous publishing. The process total is the measured cost of this benchmark, not an estimate of a production application's CPU budget.

Median total process CPU across the three rounds, from **1 → 8 subscribers**:

- **64 B at 10,000 messages/s**: ROS 2 SHM `131% → 282%`; Robot Bus TCP `256% → 431%`, IPC `235% → 381%`, inproc `166% → 318%`.
- **640×480 RGB at 10 fps**: ROS 2 SHM `1.8% → 4.5%`; Robot Bus TCP `2.9% → 8.8%`, IPC `2.8% → 8.1%`, inproc `1.7% → 3.6%`.
- **640×480 RGB at 30 fps**: ROS 2 SHM `5.0% → 12.3%`; Robot Bus TCP `7.7% → 23.2%`, IPC `7.3% → 20.3%`, inproc `4.1% → 7.1%`.
- **1080p RGB at 30 fps**: ROS 2 SHM `14% → 75%`; Robot Bus TCP `26% → 106%`, IPC `22% → 85%`, inproc `5.0% → 7.8%`.

At eight subscribers, Robot Bus TCP and IPC used about 1.5× and 1.35× the SHM total CPU for small messages. At 640×480 and 10/30 fps, TCP used 1.93×/1.88× the SHM total and IPC used 1.77×/1.64×. At 1080p they used 1.40× and 1.13×. The same-process-only inproc path used about 0.6–0.8× the SHM total for 640×480, 0.10× at 1080p, and 1.12× for 64 B. Compared with the first run (shared context, one I/O thread), CPU rose for small messages (TCP 331% → 431%, IPC 360% → 381% at eight subscribers) and for 640×480, where the broker now spends more CPU copying in parallel, and fell at one subscriber of 1080p (51% → 22–26%) because the repeated page-fault pattern is gone. **The earlier statement that Robot Bus used less CPU than SHM at 1080p no longer holds**: with the lower latency it uses somewhat more (1.13–1.40×). Part of the small-message increase comes from each node now having its own ZeroMQ I/O thread, and that was not separated from the broker's threads. Read CPU together with the latency above rather than as a stand-alone measure of which side is cheaper.

Raw CPU times and per-round logs are in the directories above. Reproduction is the same as for latency; no separate CPU batch is needed.

## Native API performance

Topic runs used a 64 B application payload, one publisher, and one subscriber. Robot Bus sent raw bytes through a broker. The native ZeroMQ HWM and the WS Subscribe server queue depth were both 2048. ROS 2 used typed `UInt8MultiArray`, a two-thread `MultiThreadedExecutor`, and best-effort `KeepLast(2048)` QoS, with ROS message encoding and decoding inside the timed path. WS Publish sent from WebSocket to a native subscriber, WS Subscribe from a native publisher to WebSocket, and federation from broker A to broker B.

Each Topic throughput trial sent for 1 second and drained for 100 ms. The search covered 100–750,000 Hz in 100 Hz increments. A trial passed with at most 1% loss after draining and both send-window rates at or above 90% of the target. The selected rates were below the search ceiling. Separate one-at-a-time measurements collected 500 one-way latency samples. Service and Action each used 8 warm-up calls and 32 serial measured calls. Each Action included one feedback message and the final result. A single slow RPC can materially affect p99.

Each cell shows the median [minimum–maximum] over three rounds. Topic receive rates count unique in-trial arrivals during the send window. Delivery divides unique in-trial arrivals after draining by sends. RPC rates divide successful completions by measured elapsed time. The Robot Bus WebSocket rows and TCP, IPC, and inproc Action rows come from CPU-pinned host retests. The remaining rows come from separate runs in the same container. The ROS 2 rows use the [corrected isolated transports](#ros-2-transport-audit).

### Topic publish and subscribe

| System | Path | Receives/s | Delivery (%) | p50 (µs) | p95 (µs) | p99 (µs) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Robot Bus | TCP | 268,340 [242,848–269,716] | 100.0 [100.0–100.0] | 146 [144–148] | 158 [156–158] | 189 [174–194] |
| Robot Bus | IPC | 374,933 [374,928–374,934] | 100.0 [100.0–100.0] | 109 [106–110] | 115 [112–116] | 149 [126–154] |
| Robot Bus | inproc | 374,950 [374,950–374,951] | 100.0 [100.0–100.0] | 49 [47–51] | 53 [53–58] | 92 [67–93] |
| Robot Bus | WebSocket Publish | 6,076 [6,073–6,078] | 99.6 [99.6–99.7] | 214 [208–217] | 239 [235–244] | 337 [313–362] |
| Robot Bus | WebSocket Subscribe | 132,441 [130,154–136,225] | 99.9 [99.6–99.9] | 203 [203–205] | 230 [230–253] | 284 [283–297] |
| Robot Bus | Two-broker federation | 592,504 [580,645–598,393] | 100.0 [100.0–100.0] | 239 [231–248] | 276 [266–316] | 339 [334–356] |
| ROS 2 | SHM | 60,020 [59,947–61,699] | 99.5 [99.0–100.0] | 35 [24–35] | 39 [37–39] | 78 [47–91] |
| ROS 2 | UDPv4 | 62,236 [62,162–71,601] | 100.0 [100.0–100.0] | 39 [38–39] | 44 [44–69] | 85 [82–91] |

### Service call

| System | Path | Completions/s | Completion (%) | p50 (µs) | p95 (µs) | p99 (µs) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Robot Bus | TCP | 4,682 [4,420–4,683] | 100.0 [100.0–100.0] | 213 [213–225] | 227 [218–231] | 233 [225–242] |
| Robot Bus | IPC | 5,422 [5,047–5,764] | 100.0 [100.0–100.0] | 183 [172–196] | 192 [177–206] | 208 [199–233] |
| Robot Bus | inproc | 12,751 [12,224–13,461] | 100.0 [100.0–100.0] | 80 [68–81] | 89 [83–94] | 109 [91–161] |
| Robot Bus | WebSocket | 6,540 [5,606–6,598] | 100.0 [100.0–100.0] | 153 [151–178] | 165 [158–196] | 170 [160–203] |
| Robot Bus | Two-broker federation | 3,122 [2,924–3,820] | 100.0 [100.0–100.0] | 306 [262–339] | 363 [276–371] | 421 [284–432] |
| ROS 2 | SHM | 28,784 [28,316–31,069] | 100.0 [100.0–100.0] | 31 [30–33] | 43 [41–46] | 50 [44–51] |
| ROS 2 | UDPv4 | 21,130 [17,469–22,764] | 100.0 [100.0–100.0] | 44 [43–57] | 56 [46–58] | 59 [56–60] |

### Action goal to result

| System | Path | Completions/s | Completion (%) | p50 (µs) | p95 (µs) | p99 (µs) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Robot Bus | TCP | 2,092 [1,363–2,426] | 100.0 [100.0–100.0] | 542 [381–726] | 572 [554–774] | 606 [573–799] |
| Robot Bus | IPC | 3,015 [2,219–3,385] | 100.0 [100.0–100.0] | 296 [288–448] | 462 [320–501] | 481 [356–528] |
| Robot Bus | inproc | 7,283 [7,236–7,314] | 100.0 [100.0–100.0] | 126 [121–131] | 179 [171–215] | 255 [185–296] |
| Robot Bus | WebSocket | 3,087 [2,359–3,225] | 100.0 [100.0–100.0] | 318 [304–421] | 376 [354–477] | 390 [357–479] |
| Robot Bus | Two-broker federation | 3,009 [2,833–3,244] | 100.0 [100.0–100.0] | 331 [303–351] | 348 [340–370] | 377 [375–398] |
| ROS 2 | SHM | 9,624 [9,535–9,937] | 100.0 [100.0–100.0] | 100 [98–101] | 121 [115–127] | 139 [134–174] |
| ROS 2 | UDPv4 | 8,075 [7,971–8,161] | 100.0 [100.0–100.0] | 122 [122–125] | 134 [129–138] | 144 [139–145] |

## ROS 2 transport audit

The original benchmark placed the publisher and subscriber in one process. Fast DDS 2.6 enables intra-process delivery by default, which can bypass the transport. In two 20,000 msg/s checks with the original binary and container, the original UDP profile emitted only 21 UDP datagrams per run. With intra-process delivery disabled, it emitted more than 80,000. With that same bypass disabled, the original SHM profile also emitted about 20,000 UDP datagrams. Humble's `ROS_LOCALHOST_ONLY=1` appends both UDP and SHM to the XML transport configuration. The original SHM and UDP rows therefore describe the same-process configurations used at the time. [Fast DDS intra-process delivery](https://fast-dds.docs.eprosima.com/en/2.6.x/fastdds/transport/intraprocess.html) · [Humble RMW source](https://github.com/ros2/rmw_fastrtps/blob/6.2.10/rmw_fastrtps_shared_cpp/src/participant.cpp#L145-L162)

The corrected profiles disable intra-process delivery. The runner sets `ROS_LOCALHOST_ONLY=0`, and the UDP profile restricts its interface to loopback. At a fixed load of about 20,000 messages, both profiles delivered all messages. SHM emitted zero UDP datagrams and UDPv4 emitted 20,138. See the [SHM XML](../../benches/ros2_perf/config/fastdds_shm.xml) and [UDPv4 XML](../../benches/ros2_perf/config/fastdds_udp.xml). Fast DDS SHM transport, Data-sharing, and loaned zero-copy delivery have distinct configuration requirements. [Fast DDS Data-sharing](https://fast-dds.docs.eprosima.com/en/2.6.x/fastdds/transport/datasharing.html)

At a fixed 80,000 msg/s under the original configuration, changing the executor from two threads to one increased send-window receives from about 51,000 to 80,000. This shows that the original results were sensitive to executor configuration. The throughput search reports the highest passing rate it encountered. Repeat rates independently to characterize variation near that point.

## Robot Bus WebSocket and Action retests

A historical WS Subscribe trial reported 100.1% delivery (`sent=151447`, `recv=151595`). The old counter could count messages still queued from the previous trial. In a controlled regression, one send produced three observed arrivals, including one unique in-trial receive, one cross-trial arrival, and one duplicate. With trial IDs and sequence numbers, all 77 measured WS throughput trials satisfied `recv_send <= recv_final <= sent`.

TCP, IPC, and inproc Action were remeasured on the default SDK path. Queueing a reply now wakes the executor, eliminating the wait for the 250 ms poll timeout. That retest ran on the host pinned to CPUs 32–39, with the same warm-up and sample counts. The logs are in `bench-results/20261120-2115-executor-wake/`. WebSocket Action took about 44 ms and federation Action about 0.34 ms in that run.

The 2026-11-21 WebSocket retest ran three rounds each before (`d24a506`) and after the change, back to back on the same CPU-pinned host outside the container's 8 GiB memory limit. The WebSocket server and Rust client both enabled `TCP_NODELAY`, and WS Subscribe switched from polling its inbox every 5 ms to waiting for arrivals. The table shows the before and after figures from that host retest.

| Scenario | Before: receives or completions/s | Before: p50 (µs) | Before: p99 (µs) | After: receives or completions/s | After: p50 (µs) | After: p99 (µs) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| ws message Publish | 6,083 | 217 | 336 | 6,076 | 214 | 337 |
| ws message Subscribe | 233,501 | 4,556 | 5,085 | 132,441 | 203 | 284 |
| ws service Call | 23 | 43,992 | 48,030 | 6,540 | 153 | 170 |
| ws action SendGoal | 23 | 44,010 | 48,000 | 3,087 | 318 | 390 |
| tcp message pub/sub | 208,507 | 154 | 217 | 206,315 | 155 | 220 |
| tcp service call | 5,698 | 176 | 186 | 6,751 | 147 | 158 |
| ipc service call | 8,807 | 117 | 124 | 7,557 | 134 | 154 |
| federation message pub/sub | 442,157 | 248 | 357 | 442,665 | 256 | 352 |

With only `TCP_NODELAY` enabled, WS Subscribe topped out at about 128,000 messages/s, near the 132,441 messages/s recorded after both changes. The pre-change figure was 233,501 messages/s. After the inbox change, the one-way WS Subscribe p50 fell from 4,556 µs to 203 µs. The three rounds of logs, raw data, baseline binary, `TCP_NODELAY` control build, and summary script are in `bench-results/20261121-0911-ws-nodelay-inbox/`.

## Native topic QoS performance

Release builds from the workspace before and after the change ran alternately on the same AMD EPYC 9554 host, pinned to CPUs 48–55. The benchmark used a socket HWM of 2,048 and a single-threaded Node receiver. The 64 B and 256 KiB application payloads used a 16 B CDR header. Fixed-rate figures are medians of five runs. Single-message p99 comes from a separate probe that waits for each sample before sending the next.

| Transport | 64 B received/s at 100,000/s | 64 B single-message p99 (µs) | 256 KiB received/s at 500/s | 256 KiB single-message p99 (µs) |
| --- | ---: | ---: | ---: | ---: |
| TCP | 99,988 → 99,980 | 186 → 234 | 500 → 500 | 937 → 507 |
| IPC | 99,992 → 99,992 | 149 → 173 | 500 → 500 | 755 → 470 |
| inproc | 99,998 → 99,997 | 93 → 96 | 500 → 500 | 499 → 165 |

All fixed-rate runs delivered every sample after draining. Under the 100,000/s TCP load, the sampled 64 B p99 was 32.7 ms before and 32.1 ms after. Three stepped searches used a 1% loss limit and required sending and receiving at least 90% of the offered rate during the window. Median sustained 64 B receive rates were 200k → 200k/s over TCP, 300k → 425k/s over IPC, and 300k → 525k/s over inproc. The 256 KiB rates went from about 5,700/s to near the 6,500/s search ceiling on all three transports.

For stateful topics, both endpoints enabled `transient_local`. The publisher wrote the sample before the subscriber registered. Replay latency runs from registration on an already-connected Node to its first callback. All five update trials at 5,000/s for 64 B and 500/s for 256 KiB delivered every sample after draining.

| Transport | Median first replay (µs) | Single-update p99, 64 B / 256 KiB (µs) |
| --- | ---: | ---: |
| TCP | 1,008 | 242 / 613 |
| IPC | 355 | 220 / 541 |
| inproc | 167 | 139 / 304 |

The slow-consumer test blocked the first callback, then published samples numbered 1 through 10. At depth 2, both single- and multi-threaded executors delivered only 9 and 10 after the callback unblocked. State tests covered late join, TCP reconnect after a broker restart, publisher shutdown, and replay over broker federation.

Set `ROBOT_BUS_PERF_ONLY=cdr-topic` and `ROBOT_BUS_PERF_PAYLOAD_BYTES=64` or `262144` before running `cargo run --release -p robot-bus-perf`. Set `ROBOT_BUS_PERF_GOODPUT_RATE_LO` and `ROBOT_BUS_PERF_GOODPUT_RATE_HI` to the same value for fixed-rate trials. Add `ROBOT_BUS_PERF_TOPIC_QOS=transient-local` to measure state updates and replay. See the [benchmark guide](../../benches/robot_bus_perf/README.md).

### Single-message latency attribution

Three repeated runs of the original before/after binaries produced median TCP single-message p99s of 181 → 194 µs for 64 B and 925 → 504 µs for 256 KiB. The single-message probe waits for the callback after each send. The 500/s paced window ran separately. Its sampled 256 KiB TCP p99 in the original five runs was 859 → 556 µs.

Temporary builds measured from receipt of both ZeroMQ frames to entry into the user callback. For 64 B TCP, the median for this interval went from **0.34 µs** to **25.1 µs**. The receive thread now enqueues the sample and wakes the executor to run the callback. The median for this interval was 23–25 µs across the three transports. End-to-end p99 also reflects transport and scheduling variability.

The 256 KiB difference comes mainly from allocation and copying. The former path converted the received `Vec<u8>` into `Arc<[u8]>`, allocating and copying the entire sample again. Replacing only that conversion with `Arc::new(vec)` in the temporary inline-dispatch build reduced TCP p99 from **871 µs to 524 µs**. Allocation plus copy in the previous path took about **240 µs** at the median in this setup.

A separate `strace` run counted **2,211 `brk` calls** in the original and **7** in the new version. The original receive thread repeatedly grew and shrank its heap. Setting glibc `mmap_threshold` and `trim_threshold` to 1 MiB for the unmodified original binary reduced its median TCP p99 over three runs from **940 µs to 554 µs**. The controls attribute most of the gap in this environment to repeated allocation and heap resizing. The new subscription queues share the received buffer. The allocator settings were used only for diagnosis. [glibc memory allocation tunables](https://sourceware.org/glibc/manual/latest/html_node/Memory-Allocation-Tunables.html)

### Executor wake-ups and direct worker submission

Three alternating release-build comparisons ran on the same Linux AMD EPYC 9554 host over isolated local loopback, with the same CPU affinity for each pair. The baseline already implemented KeepLast. Temporary instrumentation measured from when ZeroMQ returned the full sample to when the subscription callback started. A separate end-to-end probe sent 850 samples per run, waiting for each callback before sending the next sample.

| 64 B transport | Single-thread receive-to-callback p50 / p99 (µs) | Two-worker receive-to-callback p50 / p99 (µs) | Single-thread end-to-end p99 (µs) | Two-worker end-to-end p99 (µs) |
| --- | ---: | ---: | ---: | ---: |
| TCP | 22.5 / 39.2 → 12.2 / 22.7 | 38.1 / 57.3 → 12.6 / 17.7 | 224.3 → 179.5 | 212.4 → 177.0 |
| IPC | 22.1 / 36.1 → 12.7 / 20.7 | 36.3 / 52.1 → 13.3 / 24.9 | 174.0 → 160.0 | 211.5 → 152.7 |
| inproc | 22.4 / 33.7 → 11.5 / 21.4 | 32.7 / 49.5 → 14.2 / 36.2 | 110.1 → 101.0 | 126.9 → 74.9 |

Separate paced trials sent for 0.4 s and drained for 100 ms. At 100,000 64 B samples/s with two workers, median delivery after draining was 42.3%–47.4% on the baseline. The new build received every sample in all three runs on all three transports. Both builds delivered all 256 KiB samples at 500/s. Two-worker single-message end-to-end p99 for 256 KiB went from 477 to 489 µs on TCP, 428 to 446 µs on IPC, and 195 to 169 µs on inproc.

Run `cargo run --release -p robot-bus-perf` with `ROBOT_BUS_PERF_ONLY=cdr-topic`. Set `ROBOT_BUS_PERF_TOPIC_THREADS=0` for single-threaded runs or `2` for two-worker runs. Use `ROBOT_BUS_PERF_MSG_LATENCY_SAMPLES=850`, `ROBOT_BUS_PERF_GOODPUT_TRIAL_SECS=0.40` and matching `ROBOT_BUS_PERF_GOODPUT_RATE_LO` and `ROBOT_BUS_PERF_GOODPUT_RATE_HI` for each payload size to reproduce the end-to-end and paced trials.

## Archive and reproduction

The initial local archive is `bench-results/20261120-134156-same-host/`. Its `run.sh` is the executed command sequence, `execution.tsv` records run order and exit codes, `raw.jsonl` contains per-trial counts, windows and latency samples, and `round-*.log` contains the full output. It also contains the environment, DDS profiles, source patches, Cargo lockfile, binary hashes, `SHA256SUMS` and an earlier Bus smoke timeout. The transport audit and corrected ROS 2 samples live in `transport/` and `isolated/` under `bench-results/20261120-183629-ros2-executor-probe/`, with XML, environment details, UDP counts and full logs.

See [contributing](../../CONTRIBUTING.md) for source-build prerequisites. `just perf` and `just perf-ros2` write generated Markdown reports under the local `bench-results/` directory. To capture only Robot Bus logs, set `ROBOT_BUS_PERF_SKIP_REPORT=1`. When invoking `ros2_perf_bench` directly, use `ROS2_PERF_REPORT` to set its report path. See the [Robot Bus bench](../../benches/robot_bus_perf/README.md) and [ROS 2 bench](../../benches/ros2_perf/README.md) for scenario commands. The bidirectional tests through `Ros2Bridge` and their status are covered in the [bridge performance report](ros2-bridge-perf-report.md).

Record the following for each measured run.

1. Date, commit and source changes, CPU model and core count, memory, OS/kernel, container resource limits, release-build toolchain, ROS distribution, RMW and DDS versions.
2. Payload type and size, publisher/subscriber counts, process layout, transport, HWM/QoS, trial and drain windows, and all environment overrides.
3. Raw counts, timing windows, latency samples, failures and skips for each round, plus the median and range across rounds.
