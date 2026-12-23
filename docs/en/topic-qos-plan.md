# Robot Bus topic buffering and QoS plan

This is a design proposal. The development version already adjusts the transport high-water marks and sets the default depth of native subscriptions to 8. See the [Rust API](rust-api.md#high-water-mark-hwm-and-qos) for current behavior. The new interfaces and the behavior changes that need migration are proposed for a later minor release, starting with native topics.

## Users make only two choices

1. When publishing, send ordinary real-time data directly. Enable `transient_local` explicitly for maps, static configuration and other data whose latest value late subscribers must read.
2. When subscribing, decide how many messages to keep while the callback is busy. Use `keep_last(1)` for a live preview. For a subscription that needs a short backlog, choose the depth from the message rate and the pause you can tolerate.

For example, a 200 Hz IMU produces a message every 5 ms. If the callback may pause for 100 ms, start with an estimate of 20 messages, then adjust it using measured jitter and memory use. The estimate covers only messages that have reached the subscription queue. If processing sustains only 150 messages per second, any finite depth eventually overflows.

## Why change

| Behavior in 3.6.1 | Problem for users | Goal |
|---|---|---|
| [Ordinary publishers share a PUB](../../crates/robot-bus-core/src/runtime/node/backend/zmq.rs), and explicit QoS resets the shared HWM | Creating the camera or the IMU first changes the HWM of existing publishers | Creating a publisher does not change the configuration of others |
| A subscription without a depth inherits the receive HWM | After raising the receive HWM, new subscriptions may accumulate more old messages | Subscriptions have an independent default depth, and changing the HWM affects neither old nor new ones |
| [One QosProfile can be converted to send and receive HWMs](../../crates/robot-bus-core/src/runtime/qos.rs) | The same depth means different things for publishing, subscribing and RPC | Publish options, subscribe options and transport configuration each state their own purpose |

## Where settings belong and proposed initial values

| Setting | Scope | Proposed initial value |
|---|---|---|
| Native client send HWM | The ordinary PUB of each Node, applied per peer connection | 256 messages |
| Native client receive HWM | The SUB for one broker endpoint in an executor, applied per peer connection | 256 messages |
| Broker topic send and receive HWM | Receive direction of each publishing connection, send direction of each subscribing connection | 256 messages each |
| Send and receive HWM of dedicated federation sockets | Each direction of each federation connection | Keep the current minimum of 1024 messages and any higher setting |
| Ordinary publishing | Submitted directly to ZeroMQ, keeping the existing ownership-transfer path for large messages | No extra application send queue |
| Retained state | Each publisher with `transient_local` enabled | Off by default; keeps the latest message when enabled |
| Native subscription depth | Allocated separately for each subscription; messages matching a prefix subscription share its queue | Independent default of 8 messages; drops the oldest pending message when full |

An HWM is a transport threshold and depends on the connection type and underlying buffers. In-process transport may combine the HWMs of both ends. Adding up the values of each stage does not give the number of messages guaranteed to arrive end to end. Services and actions share their broker backends with federation, with send and receive HWMs of 16 and 32 respectively.

## How a message flows

```text
Camera publisher ─┐                                            ┌─ Camera subscription A → 1 pending   → preview
                  ├→ PUB → Broker → SUB → match subscription ──┼─ Camera subscription B → 4 pending   → analysis
IMU publisher ────┘                                            └─ IMU subscription      → 20 pending  → computation
```

The two camera subscriptions do not displace each other's pending messages. A callback that has started runs to completion. A depth of 1 only guarantees that the next read gets the newest pending sample in that queue. Upstream queuing, network loss and shared executor threads still affect timeliness.

If large camera frames delay the IMU, first separate the two connections with a dedicated publishing Node and a dedicated receiving executor, and give the IMU its own callback execution resources. Splitting only the publishing side may still leave both queued together on the receiving side. Separate connections still share the network interface and the broker's processing capacity, so verify with end-to-end latency. Consider named connection groups if this usage becomes common.

## Interfaces and compatibility

The following is pseudocode for the intended usage. Ordinary users do not need to set transport parameters.

```python
camera = node.create_publisher(Image, "/camera")
imu = node.create_publisher(Imu, "/imu")
preview = node.create_subscription(Image, "/camera", show, depth=1)
analysis = node.create_subscription(Image, "/camera", analyze, depth=4)
tracking = node.create_subscription(Imu, "/imu", track, depth=20)
```

- **Transport configuration** is set before the connection is created. Send parameters belong to the Node, and receive parameters to the executor that holds the SUB. Setting conflicting receive parameters on a shared executor raises an explicit error. The low-level Socket API stays. Shared configuration can be changed at runtime only through interfaces that state their scope.
- **Ordinary publishing** keeps sending directly. Success means that the local call succeeded and cannot prove that the peer received the message. The new interface does not accept a publish depth with an unclear meaning. The retained-state option stays, and state snapshots are counted separately from messages waiting to be sent.
- **Old publishing interfaces** stay during the transition and are marked deprecated. When a native publisher explicitly passes an old depth or HWM, the proposal is to give it a separate PUB and apply the old value only to that connection. Retained-state publishers keep their dedicated path. If the old method for changing a publisher handle's HWM refers to a shared PUB, it returns an error with migration instructions. Callers that need to adjust the whole Node move to a Node-level interface. The release migration notes must list this change. Separate PUBs add connections, startup waiting and resource overhead, and order across connections is not guaranteed, so measure the startup cost of many publishers before merging.
- **Subscription interfaces** reuse the existing [KeepLast queue](../../crates/robot-bus-core/src/runtime/topic_inbox.rs). In the new interface an explicit depth must be greater than 0, and omitting it uses the independent default of 8. In old bindings, 0 or an omitted value keeps its existing meaning of "use the default". Applications that relied on deriving the depth from the receive HWM should set the original depth explicitly when upgrading.
- **Other protocols** keep the WebSocket subscription default of 64 and the sharing behavior for identical filters, and show the capabilities actually available. Service and action requests and results do not adopt the topic policy of dropping old messages, and existing RPC HWMs are managed separately. The transport protocol, retries and reliability do not change for now.
- **Across languages**, settle the Rust behavior first, then update the C ABI, C++, Python, TypeScript, Java, Android and the ROS 2 bridge. Keep existing ABI symbols and export new interfaces separately. Check whether the bridge layers pass a publish depth automatically, so that ordinary topics do not all end up on the old compatibility path.

### When to add a publish queue

Add an optional bounded send queue only if load tests confirm that contention for sending after serialization blocks application threads, or if users explicitly need asynchronous submission. Limit the message count and bytes per publisher, take messages in turn, and define the behavior on overflow, shutdown and send failure. Verify it first with a controllable slow sender. A ZeroMQ PUB may drop messages directly when downstream is congested, and a queue in front of it cannot detect this. Reliable delivery, retransmission and history replay need a separate design.

## Implementation order and acceptance

1. **Measure the current behavior first.** Swap the creation order of two publishers on one Node and record the actual HWMs. Compare a shared executor with separate executors. Use test messages with sequence numbers and timestamps to record throughput, end-to-end latency P50/P99, message age, sequence gaps, CPU, peak memory and connection setup time. Synchronize clocks before measuring one-way latency across machines.
2. **Separate the configuration.** The Rust core already has an independent default subscription depth. Next, stop ordinary publisher creation from implicitly writing the shared HWM and implement the migration of the old interfaces. Verify that creation order does not matter, and that changing the receive HWM leaves the depth of old and new subscriptions unchanged. In a controlled queue test, pause consumption and insert 1 to 10 in order: depth 1 keeps 10, and depth 3 keeps 8, 9 and 10.
3. **Complete diagnostics and verification for each client.** Expose the current pending count, peak, dropped-message count and callback wait time per subscription. Show the configured transport HWM separately from measured application queues. Count TypeScript's extra JS callback queue and the WebSocket server queue separately. Use sequence gaps to test end-to-end loss; a gap alone cannot show which layer dropped the message.
4. **Run mixed-load regression tests before fixing the defaults.** Compare three setups: IMU alone, camera and IMU on a shared connection, and separate connections. Cover TCP, IPC, inproc and traffic across brokers, including slow subscribers, bursts of large frames, reconnection and shutdown. Compare with 3.6.1 under the same load, checking the P99 latency of low-rate messages, memory and startup cost. If the compatibility path with separate PUBs exceeds the deployment's resource budget, adjust the migration plan before releasing.

Accept two behaviors first: ordinary publishers do not change each other's HWMs, and adjusting a transport HWM does not change subscription depth. Measure and report latency across topics on a shared connection separately.
