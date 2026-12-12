/**
 * Same-process inproc requires a shared Context with the embedded broker.
 *
 * Needs the napi addon: `npm run build:native` (or `just ts-dev`).
 * Skips when the native binary is missing. Set ROBOT_BUS_REQUIRE_NATIVE=1 to fail.
 */

import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { loadNativeOrSkip } from "./load-native.js";

const ephemeralTcp = {
  messageXsubBind: "tcp://127.0.0.1:0",
  messageXpubBind: "tcp://127.0.0.1:0",
  serviceFrontendBind: "tcp://127.0.0.1:0",
  serviceBackendBind: "tcp://127.0.0.1:0",
  actionFrontendBind: "tcp://127.0.0.1:0",
  actionBackendBind: "tcp://127.0.0.1:0",
  apiListen: "127.0.0.1:0",
};

describe("inproc shared Context", () => {
  it("pubsub with shared context", async (t) => {
    const native = await loadNativeOrSkip(t, ["Context", "RobotBusBroker", "Node"]);
    if (!native) {
      return;
    }

    const ctx = new native.Context();
    const broker = native.RobotBusBroker.start(
      {
        ...ephemeralTcp,
        tcpOnly: false,
        noConsole: true,
      },
      ctx,
    );

    try {
      await sleep(150);

      const hits: Buffer[] = [];
      const sub = native.Node.inprocWithContext(ctx, "inproc-sub");
      sub.createSubscription("/inproc/demo", (payload) => {
        hits.push(Buffer.from(payload as Buffer));
      });
      sub.start();
      await sleep(100);

      const pub = native.Node.inprocWithContext(ctx, "inproc-pub");
      const topic = pub.createPublisher("/inproc/demo");
      const deadline = Date.now() + 5000;
      while (hits.length === 0 && Date.now() < deadline) {
        topic.publish(Buffer.from("hello-inproc"));
        await sleep(20);
      }

      assert.ok(hits.length >= 1, "expected at least one inproc message");
      assert.equal(hits[0].toString("utf8"), "hello-inproc");

      sub.shutdown();
      sub.stop();
      sub.wait();
    } finally {
      broker.stop();
    }
  });

  it("replays state and keeps the newest samples while JavaScript is busy", async (t) => {
    const native = await loadNativeOrSkip(t, ["Context", "RobotBusBroker", "Node"]);
    if (!native) {
      return;
    }

    const ctx = new native.Context();
    const broker = native.RobotBusBroker.start(
      { ...ephemeralTcp, tcpOnly: false, noConsole: true }, ctx,
    );
    const writer = native.Node.inprocWithContext(ctx, "qos-writer");
    const reader = native.Node.inprocWithContext(ctx, "qos-reader");
    try {
      const state = writer.createPublisher("/state", 2, true);
      state.publish(Buffer.from("current"));
      const replayed: string[] = [];
      reader.createSubscription("/state", (payload) => {
        replayed.push(payload.toString());
      }, undefined, 2, true);

      const burst = writer.createPublisher("/burst");
      const seen: number[] = [];
      reader.createSubscription("/burst", (payload) => {
        seen.push(payload[0]);
      }, undefined, 2);
      reader.start();
      const deadline = Date.now() + 3000;
      while (replayed.length === 0 && Date.now() < deadline) {
        await sleep(20);
      }
      assert.deepEqual(replayed, ["current"]);

      // Keep the JS event loop busy while the native reader keeps receiving.
      const pause = new Int32Array(new SharedArrayBuffer(4));
      for (let n = 1; n <= 10; ++n) {
        burst.publish(Buffer.from([n]));
        Atomics.wait(pause, 0, 0, 5);
      }
      Atomics.wait(pause, 0, 0, 50);
      await sleep(50);
      assert.deepEqual(seen, [9, 10]);
    } finally {
      reader.stop();
      broker.stop();
    }
  });

  it("returns an action handle and streams feedback", async (t) => {
    const native = await loadNativeOrSkip(t, ["Context", "RobotBusBroker", "Node"]);
    if (!native) {
      return;
    }

    const ctx = new native.Context();
    const broker = native.RobotBusBroker.start(
      {
        ...ephemeralTcp,
        tcpOnly: false,
        noConsole: true,
      },
      ctx,
    );

    const server = native.Node.inprocWithContext(ctx, "inproc-action-server");
    try {
      // @ts-expect-error The batch branch exercises a legacy JavaScript caller.
      server.createActionServer("/inproc/action", (payload, context) => {
        assert.ok(payload);
        if (payload.toString() === "batch") return [{ phase: "RESULT", body: payload }];
        if (payload.toString() === "fail") throw new Error("handler failure");
        context.publishFeedback(Buffer.from(`step:${payload.toString()}`));
        return Buffer.from(`done:${payload.toString()}`);
      });
      const { Node } = await import("../src/index.node.js");
      const byteType = {
        typeName: "test.Byte",
        create: (value: Partial<{ value: number }> = {}) => ({
          value: value.value ?? 0,
        }),
        toBinary: (value: { value: number }) => new Uint8Array([value.value]),
        fromBinary: (bytes: Uint8Array) => ({ value: bytes[0] }),
      };
      new Node(server).createActionServer(
        "/inproc/typed",
        async (goal, ctx) => {
          ctx.publishFeedback({ value: goal.value + 1 });
          if (goal.value === 10) {
            const deadline = Date.now() + 2000;
            while (!ctx.cancelRequested() && Date.now() < deadline) await sleep(5);
            return { value: ctx.cancelRequested() && ctx.goalId() === "cancel-me" ? 1 : 0 };
          }
          if (goal.value === 20) throw new Error("async handler failure");
          return { value: goal.value + 2 };
        },
        byteType,
        byteType,
        byteType,
      );
      server.start();
      await sleep(150);

      const feedback: string[] = [];
      const clientNode = native.Node.inprocWithContext(ctx, "inproc-action-client");
      const client = clientNode.createActionClient("/inproc/action");
      const handle = client.sendGoal(Buffer.from("fly"), {
        goalId: "native-goal-1",
        timeoutSeconds: 5,
        onFeedback: (event) => feedback.push(event.body.toString()),
      });

      assert.equal(handle.goalId, "native-goal-1");
      assert.equal(handle.actionName, "/inproc/action");
      const resultPromise = handle.result();
      assert.ok(resultPromise instanceof Promise);

      const result = await resultPromise;
      assert.equal(result.kind, "RESULT");
      assert.equal(result.body.toString(), "done:fly");
      assert.deepEqual(feedback, ["step:fly"]);

      const typedFeedback: number[] = [];
      const typedClient = new Node(clientNode).createActionClient(
        "/inproc/typed",
        byteType,
        byteType,
        byteType,
      );
      const typedHandle = typedClient.sendGoal(
        { value: 7 },
        { onFeedback: (value) => typedFeedback.push(value.value) },
      );
      const typedResult = await typedHandle.result();
      assert.deepEqual(typedFeedback, [8]);
      assert.deepEqual(typedResult, { value: 9 });

      const cancel = typedClient.sendGoal({ value: 10 }, {
        goalId: "cancel-me",
        timeoutSeconds: 4,
        onFeedback: () => cancel.cancel(),
      });
      assert.deepEqual(await cancel.result(), { value: 1 });

      for (const invalid of ["batch", "fail"]) {
        await assert.rejects(
          client.sendGoal(Buffer.from(invalid), { timeoutSeconds: 3 }).result(),
          /action handler failed/,
        );
      }
      await assert.rejects(typedClient.sendGoal({ value: 20 }, { timeoutSeconds: 3 }).result(),
        /action handler failed/);
    } finally {
      server.stop();
      server.wait();
      broker.stop();
    }
  });
});
