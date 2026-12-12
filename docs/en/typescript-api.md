English | [中文](../zh/typescript-api.md)

# TypeScript API

```bash
npm install robot-bus
# Local: just ts-dev
# Equivalent: cd bindings/typescript && npm install && npm run build:native && npm run build:ts
```

Single npm package; entry is chosen automatically by runtime (`package.json` `exports`):

| Environment | Entry | Capabilities |
|------|------|------|
| Node.js | napi-rs native extension | Full ZMQ Node (publish, service/action server, local broker) |
| Browser | WebSocket RPC (`/ws-rpc`) | Subscribe / publish / call service / action (no server) |

The `console/` Web UI is **not** this SDK.

## Broker

**Prefer starting the broker from your program**, then run application code. The CLI is for demos, multi-process bring-up, or a standalone long-running broker.

In-process in Node:

```ts
import { RobotBusBroker } from "robot-bus";

const broker = RobotBusBroker.start({
  apiListen: "0.0.0.0:15560",
  tcpOnly: true,
});
// …application…
broker.stop();
```

Use the CLI when you need a standalone process (`npm install robot-bus`, then):

```bash
npx robot-bus
npx robot-bus --help
npx robot-bus --api-listen 0.0.0.0:15560 --tcp-only
```

Or add `"broker": "robot-bus"` to your `package.json` scripts and run `npm run broker`. Same flags as `python -m robot_bus.broker` / `robot_bus_broker`.

### HTTP discovery (Node.js native only)

Request `GET /api/v1/discover` on a known API base URL, then connect with the chosen transport:

```ts
import { Node } from "robot-bus";

const node = Node.discover("talker", {
  transport: "tcp",
  apiUrl: "http://127.0.0.1:15560",
  // optional: brokerId / timeoutSecs
});
```

The browser entry has no HTTP discover factory; use an explicit `wsUrl` (HTTP origin; the SDK connects to `ws://…/ws-rpc`).

Cross-broker (federation) uses the same string conventions as the CLI:

```ts
const broker = RobotBusBroker.start({
  brokerId: "broker-a",
  messagePeers: ["tcp://10.0.0.2:15581"],
  servicePeers: ["broker-b=tcp://10.0.0.2:15663"],
  actionPeers: ["broker-b=tcp://10.0.0.2:15665"],
  tcpOnly: true,
  noConsole: true,
});
broker.stop();
```

Same-process **inproc** requires a shared `Context`:

```ts
import { Context, Node, RobotBusBroker } from "robot-bus";

const ctx = new Context();
const broker = RobotBusBroker.start({ noConsole: true }, ctx);
const node = Node.inprocWithContext(ctx, "pilot");
```

tcp / ipc / ws do not require a shared Context.

## Local parameters (Node.js)

```ts
const node = new Node("pilot");
node.declareParameter("max_speed", 1.5);
node.declareParameter("frame_id", "base_link");
node.setParameter("max_speed", 2.0);
console.log(node.getParameter("max_speed").value); // { name, value }
console.log(node.listParameters()); // { names, prefixes }
node.loadParametersFromYamlStr("ros__parameters:\n  max_speed: 3.0\n");
// node.loadParametersFromYamlFile("config/pilot.yaml");
```

## Node.js (full API)

```ts
import { Node, RobotBusBroker } from "robot-bus";
import { Imu } from "robot-bus/sensor_msgs/msg/v1/imu.js";

const broker = RobotBusBroker.start({ tcpOnly: true, noConsole: true });
const node = new Node("pilot");

const pub = node.createPublisher("/robot1/imu", Imu);
const sub = node.createSubscription(
  "/robot1/imu",
  (imu) => {
    console.log(imu);
  },
  Imu,
);
// node.destroySubscription(sub)
// createWallTimer; optional qosDepth on topics / services / actions; waitForMessage / waitForService
// listParameters() → { names, prefixes }; listAllParameters()

pub.publish(
  Imu.create({
    /* … */
  }),
);

// node.spin();
broker.stop();
```

WebSocket RPC client mode (no ZMQ):

```ts
const node = Node.ws("web-client");
// or Node.wsAt("web-client", "http://127.0.0.1:15560");
```

| Supported | Not supported (WS mode) |
|------|---------------------|
| `createSubscription` | `createService` |
| `createPublisher` | `createActionServer` |
| `createClient` | — |
| `createActionClient` | |
| `createTimer`, `spin` / `shutdown` | |

## Browser (WebSocket RPC)

Browser clients use the broker’s **`/ws-rpc`** (multiplexed V3 WebSocket RPC, **one connection, many streams**), not gRPC-Web.

```ts
import { Node } from "robot-bus";
// bundler resolves to browser entry automatically

const node = Node.ws("browser-client"); // default http://127.0.0.1:15560 → ws://127.0.0.1:15560/ws-rpc
const pub = node.createPublisher("/robot1/cmd");
await pub.publish(new TextEncoder().encode("go"));
node.createSubscription("/robot1/imu", (payload) => {
  console.log(payload);
}, 10); // optional KeepLast depth → server subscribe queue
node.start(); // or node.spin()
```

`createService` / `createActionServer` throw in the browser.

You can also use explicitly:

```ts
import { WsNode } from "robot-bus"; // Node entry also exports WsNode
```

### WebSocket frames (V3 multiplexed)

Path: `ws://<host>:<port>/ws-rpc` (use `wss://` on HTTPS sites). **One connection carries many RPCs** (`stream_id`; clients use odd ids). The session reconnects with 200ms–5s backoff; `connectionState` / `waitForBroker` follow this WebSocket, not an HTTP 200. In-flight Publish / Call / SendGoal **fail that attempt** (no automatic replay); subscriptions Subscribe again on the new socket.

| type | value | meaning |
|------|----|------|
| REQUEST | 1 | First frame: `u8 opcode` + routing header + raw body |
| DATA | 2 | Stream payload (raw bus bytes; Subscribe prefixes topic, SendGoal prefixes kind) |
| CANCEL | 3 | Client soft cancel (SendGoal: submit cancel, connection stays open until RESULT; Subscribe: stop subscription) |
| TRAILER | 4 | `u32 status` + UTF-8 message (0 = OK) |
| PING | 5 | Application heartbeat (`stream_id = 0`) |
| PONG | 6 | Heartbeat reply |

Opcodes: `1=Subscribe`, `2=Publish`, `3=Call`, `4=SendGoal`, `5=SubscribeWithPolicy` (explicit overflow policy, used by current KeepLast clients). Publish success is TRAILER only (no DATA ack). **Breaking:** V2 method strings and `TopicMessage` protobuf envelopes are not accepted.

The Node session contract (`connection_state` / `wait_for_broker` / auto-reconnect) is transport-agnostic; the browser client implements that contract over WebSocket.

## Streaming action servers on Node.js

`createActionServer` calls the handler with a goal and a per-goal context. Use `ctx.goalId()` to identify the goal, publish updates with `ctx.publishFeedback()` and poll `ctx.cancelRequested()` to stop cooperatively. Return a single result or a Promise of one. Use asynchronous waits during long tasks so the event loop can process feedback and cancellation. A thrown error or rejected Promise rejects the client's `result()`.

Pass the goal, feedback and result message types in that order for typed actions. Omit all three to use `Buffer` for each payload. Browsers and WebSocket nodes support action clients only.

```ts
import { Node } from "robot-bus";
import { setImmediate } from "node:timers/promises";
import { FibonacciGoal, FibonacciFeedback, FibonacciResult } from "robot-bus/example_interfaces/action/v1/fibonacci.js";

const server = new Node("fibonacci_server");
server.createActionServer(
  "/examples/fibonacci",
  async (goal, ctx) => {
    const sequence: number[] = [];
    for (let i = 0; i < goal.order && !ctx.cancelRequested(); i++) {
      sequence.push(i < 2 ? i : sequence[i - 1] + sequence[i - 2]);
      ctx.publishFeedback({ sequence });
      await setImmediate();
    }
    return { sequence };
  },
  FibonacciGoal, FibonacciFeedback, FibonacciResult,
);
server.start();
```

## Action GoalHandle

In Node.js and the browser, `sendGoal` returns a `GoalHandle` immediately. The client receives feedback through a callback and waits for the result independently.

```ts
const action = node.createActionClient("/navigate");
const goal = action.sendGoal(goalPayload, {
  onFeedback: (feedback) => console.log("feedback", feedback),
});

const result = await goal.result();
// goal.cancel(); // best-effort; does not mean the server confirmed
```

On Node.js native, `timeoutSeconds` covers the entire goal lifecycle; raw client callbacks receive `ActionEvent`. A `TypedActionClient` created with protobuf types decodes feedback in real time and makes `result()` return the decoded result:

```ts
const action = node.createActionClient("/navigate", Goal, Feedback, Result);
const goal = action.sendGoal(goalMessage, {
  goalId: "navigate-1",
  timeoutSeconds: 30,
  onFeedback: (feedback) => console.log(feedback),
});
const result = await goal.result();
```

WebSocket action failures are `WsRpcError`, not a successful empty result. Check `err.code` / `err.status`:

| Outcome | `code` | TRAILER status |
|------|------|------|
| Cancelled | `cancelled` | 1 |
| Rejected | `rejected` | 9 |
| Aborted | `aborted` | 10 |
| Timeout | `timeout` | 4 |
| Other bridge/transport failure | `failed` | 13 |

```ts
import { WsRpcError } from "robot-bus";

try {
  const result = await goal.result();
} catch (err) {
  if (err instanceof WsRpcError && err.code === "cancelled") {
    // ROS CANCELED / explicit cancel
  }
}
```

`goal.cancel()` transport behavior:

- **WebSocket RPC (browser)**: send an explicit **CANCEL** frame on the same connection; the connection stays open and continues receiving `FEEDBACK` / `RESULT` (same semantics as ZMQ explicit cancel). If the connection **actually drops**, the server still submits cancel and abandons the session.
- **Native WebSocket RPC**: same as browser — send CANCEL frame.
- **ZMQ**: send explicit `CANCEL` frame.

None of the three provide server-side cancel acknowledgment. SendGoal is opcode `4`: unary goal REQUEST, server streams `FEEDBACK` then `RESULT`.

## Protobuf messages

Generated code on disk lives in `bindings/typescript/generated/` (`just gen-typescript`, protoc **35.1** / `CPP_PROTOC`; **gitignored**, published with the npm package). Python and Java codegen use protoc 29.3. Public import paths align with Python / Rust (no `generated` segment):

```ts
import { String$ } from "robot-bus/std_msgs/msg/v1/primitives.js";
import { Imu } from "robot-bus/sensor_msgs/msg/v1/imu.js";
```

| Language | Example |
|------|------|
| Python | `from robot_bus.sensor_msgs.msg.v1 import Imu` |
| Rust | `robot_bus::sensor_msgs::msg::v1::Imu` |
| TypeScript | `import { Imu } from "robot-bus/sensor_msgs/msg/v1/imu.js"` |

WebSocket framing and RPC handling are implemented by the SDK; no generated RPC client stubs are required.

After changing `proto/`:

```bash
just gen-typescript
# or python3 scripts/generate_typescript_msgs.py
```

## Local development

```bash
just gen-typescript
just ts-dev
just test-typescript
```

## Publishing

After writing Release notes on GitHub and publishing (tag version must match `Cargo.toml`, `bindings/python/pyproject.toml`, `bindings/typescript/package.json`), [`.github/workflows/publish-npm.yml`](../../.github/workflows/publish-npm.yml) publishes to npm using `secrets.NPM_TOKEN`.

## WebSocket KeepLast

`WsNode` (also exported as `Node` in the browser entry) uses its existing numeric depth parameter as KeepLast(N). A full queue evicts the oldest message and retains the newest N; depth 1 keeps only the latest pending message.

```typescript
const node = WsNode.ws("viewer");
node.createSubscription("/pose", bytes => {}, 1);
node.createSubscription("/samples", bytes => {}, 20);
// Typed overload: node.createSubscription(topic, callback, MessageType, depth)
node.start();
```

No separate recent/latest options are needed. Omitted/nonpositive depth uses 64. Same-filter callbacks must agree on effective depth. Filters use separate streams so another topic cannot evict a filter's last value through automatic coalescing. Register subscriptions before `start()`.

Browser KeepLast bounds the server’s unsent queue per filter. A prefix filter shares its queue across matching topics. Current WS clients use opcode 5. Upgrade the broker first.

The native Node.js client also applies KeepLast to samples awaiting a JS callback. Pass `{ depth: 1, transientLocal: true }` on both native endpoints to get current state when joining or reconnecting.

The console Topics tab and `GET /api/v1/subscriptions` expose pending/capacity and overflow drops. See the [Rust QoS guide](rust-api.md#high-water-mark-hwm-and-qos) for scope and [build profiles](build-profiles.md) for headless servers.
