English | [中文](../zh/ros2-bridge-perf-report.md)

# ROS 2 bridge performance report

On 2026-12-02, we compared Rust `Ros2Bridge` before (`29a607e`) and after (`df5e625`) the refactor. The Bus side uses same-host ZeroMQ TCP, not WebSocket, with the broker and bridge in one process. See also the [same-host comparison of native paths](performance.md).

## Results

These are observed ranges across two runs (min–max, not confidence intervals). Each line shows p50 latency, then actual receive rate during the send window. Arrows denote before → after. Final delivery was 100% in all listed throughput trials.

- **String, ROS→Bus:** 159–205 → 169–174 µs; both versions reached the 5,000 messages/s search cap.
- **String, Bus→ROS:** 176–210 → 171–173 µs; both versions reached the 5,000 messages/s search cap.
- **Image, ROS→Bus:** 1.48–1.81 → 2.75–2.77 ms; 1,767–2,504 → 1,768–2,502 frames/s. p99 also rose from 1.86–2.61 to 2.88–3.07 ms. The regression reproduced in both rounds; the cause has not been isolated.
- **Image, Bus→ROS:** 1.54–1.65 → 1.66–1.76 ms; 3,126–3,259 → 3,070–3,282 frames/s.
- **Trigger, ROS→Bus:** 313–315 → 306–313 µs; 3,189–3,375 → 3,158–3,201 calls/s.
- **Trigger, Bus→ROS:** 20.29 → 20.30–20.48 ms; around 50 calls/s on both versions.
- **Fibonacci, ROS→Bus:** 5.07 → 5.07–5.10 ms; 197 goals/s on both versions. The benchmark polls for results at 5 ms intervals, masking sub-millisecond changes.
- **Fibonacci, Bus→ROS:** 30.38–30.40 → 20.17–20.28 ms; 33 → 49–50 goals/s. p99 fell from 30.51 to 20.30–20.34 ms.

## Measurement method

- ROS 2 Humble (`rmw_fastrtps_cpp`), AMD EPYC 9554 and release builds. CPU affinity was held constant within each scenario; run order was before, after, after, before. Topics used 64 B String and 640×480 RGB8 Image payloads with queue depth 2,048.
- Collect 200 one-at-a-time latency samples per direction. Throughput uses 0.75 s windows and requires ≤1% final loss, with both send and in-window receive rates at or above 90% of the target. Search range: 20–5,000 Hz (20–1,000 Hz for Fibonacci).
- The original benchmark timed out with `best_effort` bridge-side Action QoS and the ROS peer's reliable defaults. The Fibonacci measurements above used temporary copies of both revisions with bridge-side ROS Action QoS set to `reliable`.
- This covers Rust, one host and serial RPC. It does not measure Python/C++, cross-host networks or client-pool scaling under concurrency.

Entry point: `just perf-ros2-bridge`. [Bridge bench](../../benches/ros2_bridge_perf/README.md) · [Functional verification and support status](support.md)
