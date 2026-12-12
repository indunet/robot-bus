package org.indunet.robot.bus;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assertions.assertThrows;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.locks.LockSupport;
import org.junit.jupiter.api.Test;

/** Same-process inproc requires a shared {@link Context} with the embedded broker. */
class InprocContextTest {
    @Test
    void inprocPubSubWithSharedContext() throws Exception {
        try (Context ctx = new Context();
                Broker broker = new Broker(ctx, inprocBrokerOptions());
                Node sub = Node.inproc(ctx, "inproc-sub");
                Node pub = Node.inproc(ctx, "inproc-pub")) {
            Thread.sleep(150);

            AtomicInteger hits = new AtomicInteger();
            sub.createSubscription(
                    "/inproc/demo",
                    (payload) -> {
                        assertEquals("hello-inproc", new String(payload, StandardCharsets.UTF_8));
                        hits.incrementAndGet();
                    });
            sub.start();
            Thread.sleep(100);

            try (TopicPublisher topic = pub.createPublisher("/inproc/demo")) {
                long deadline = System.currentTimeMillis() + 5000;
                while (hits.get() < 1 && System.currentTimeMillis() < deadline) {
                    topic.publish("hello-inproc".getBytes(StandardCharsets.UTF_8));
                    Thread.sleep(20);
                }
            }

            assertTrue(hits.get() >= 1, "expected at least one inproc message");
            sub.shutdown();
            sub.waitForShutdown();
        }
    }

    @Test
    void inprocActionGoalHandle() throws Exception {
        try (Context ctx = new Context();
                Broker broker = new Broker(ctx, inprocBrokerOptions());
                Node server = Node.inproc(ctx, "inproc-action-server");
                Node clientNode = Node.inproc(ctx, "inproc-action-client")) {
            Thread.sleep(150);

            server.createActionServer(
                    "/inproc/action",
                    (body, goalContext) -> {
                        String payload = new String(body, StandardCharsets.UTF_8);
                        if (payload.equals("fail")) {
                            throw new IllegalStateException("handler failure");
                        }
                        if (payload.equals("cancel")) {
                            goalContext.publishFeedback(goalContext.goalId().getBytes(StandardCharsets.UTF_8));
                            long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(2);
                            while (!goalContext.cancelRequested() && System.nanoTime() < deadline) {
                                LockSupport.parkNanos(TimeUnit.MILLISECONDS.toNanos(5));
                            }
                            return new byte[] {(byte) (goalContext.cancelRequested() ? 1 : 0)};
                        }
                        goalContext.publishFeedback(("step:" + payload).getBytes(StandardCharsets.UTF_8));
                        return ("done:" + payload).getBytes(StandardCharsets.UTF_8);
                    });
            server.start();
            Thread.sleep(100);

            List<String> feedback = new ArrayList<>();
            try (ActionClient action = clientNode.createActionClient("/inproc/action");
                    ActionGoalHandle goal =
                            action.sendGoal(
                                    "move".getBytes(StandardCharsets.UTF_8),
                                    null,
                                    3.0,
                                    message ->
                                            feedback.add(
                                                    new String(
                                                            message.getBody(),
                                                            StandardCharsets.UTF_8)))) {
                assertEquals("/inproc/action", goal.actionName());
                assertFalse(goal.goalId().isEmpty());
                assertEquals(
                        "done:move",
                        new String(goal.result(3.0).getBody(), StandardCharsets.UTF_8));
                assertEquals(List.of("step:move"), feedback);
            }

            CompletableFuture<String> started = new CompletableFuture<>();
            try (ActionClient action = clientNode.createActionClient("/inproc/action");
                    ActionGoalHandle goal = action.sendGoal(
                            "cancel".getBytes(StandardCharsets.UTF_8), "java-cancel", 3.0,
                            message -> started.complete(new String(message.getBody(), StandardCharsets.UTF_8)))) {
                assertEquals("java-cancel", started.get(2, TimeUnit.SECONDS));
                goal.cancel();
                assertEquals(1, goal.result(3.0).getBody()[0]);
            }
            try (ActionClient action = clientNode.createActionClient("/inproc/action");
                    ActionGoalHandle goal = action.sendGoal(
                            "fail".getBytes(StandardCharsets.UTF_8), null, 3.0, null)) {
                RobotBusException failure = assertThrows(RobotBusException.class, () -> goal.result(3.0));
                assertTrue(failure.getMessage().contains("handler failed"), failure.getMessage());
            }

            server.shutdown();
            server.waitForShutdown();
        }
    }

    /** Ephemeral TCP binds (`:0`), but keep inproc (tcpOnly=false). */
    private static BrokerOptions inprocBrokerOptions() {
        return new BrokerOptions(
                "tcp://127.0.0.1:0",
                "tcp://127.0.0.1:0",
                "tcp://127.0.0.1:0",
                "tcp://127.0.0.1:0",
                "tcp://127.0.0.1:0",
                "tcp://127.0.0.1:0",
                "127.0.0.1:0",
                null,
                false,
                true);
    }
}
