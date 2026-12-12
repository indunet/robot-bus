package org.indunet.robot.bus

import java.util.concurrent.atomic.AtomicReference
import org.indunet.robot.bus.example_interfaces.action.v1.FibonacciFeedback
import org.indunet.robot.bus.example_interfaces.action.v1.FibonacciGoal
import org.indunet.robot.bus.example_interfaces.action.v1.FibonacciResult
import org.indunet.robot.bus.geometry_msgs.msg.v1.Vector3
import org.indunet.robot.bus.sensor_msgs.msg.v1.Imu
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Typed pub-sub smoke against an ephemeral in-process broker (desktop native). */
class TypedApiTest {
    @Test
    fun actionGoalHandleStreamsFeedback() {
        TestBus.start().use { bus ->
            bus.makeNode("action-server").use { server ->
                bus.makeNode("action-client").use { clientNode ->
                    server.createActionServer(
                        "/demo",
                        { goal, ctx ->
                            ctx.publishFeedback(FibonacciFeedback.newBuilder().addSequence(0).build())
                            FibonacciResult.newBuilder().addSequence(goal.order).build()
                        },
                        FibonacciGoal::class.java,
                        FibonacciFeedback::class.java,
                        FibonacciResult::class.java,
                    )
                    server.start()
                    Thread.sleep(200)

                    val feedback = AtomicReference<FibonacciFeedback>()
                    clientNode.createActionClient(
                        "/demo",
                        FibonacciGoal::class.java,
                        FibonacciFeedback::class.java,
                        FibonacciResult::class.java,
                    ).use { client ->
                        client.sendGoal(FibonacciGoal.newBuilder().setOrder(5).build()) {
                            feedback.set(it)
                        }.use { goal ->
                            assertTrue(goal.goalId().isNotEmpty())
                            assertEquals(listOf(5), goal.result(3.0).sequenceList)
                            assertEquals(listOf(0), feedback.get().sequenceList)
                        }
                    }
                    server.shutdown()
                    server.waitForShutdown()
                }
            }
        }
    }

    @Test
    fun typedPubSubAgainstBroker() {
        TestBus.start().use { bus ->
            bus.makeNode("typed-pubsub").use { node ->
                val got = AtomicReference<Imu?>()
                val pub = node.createPublisher("/imu", Imu::class.java)
                node.createSubscription(
                    "/imu",
                    { msg -> got.set(msg) },
                    Imu::class.java,
                )
                node.start()
                Thread.sleep(200)

                pub.publish(
                    Imu.newBuilder()
                        .setAngularVelocity(Vector3.newBuilder().setZ(0.25).build())
                        .build(),
                )

                assertTrue(waitUntil({ got.get() != null }, 3000))
                assertEquals(0.25, got.get()!!.angularVelocity.z, 1e-9)
                node.shutdown()
                node.waitForShutdown()
            }
        }
    }

    private fun waitUntil(pred: () -> Boolean, timeoutMs: Long): Boolean {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (System.currentTimeMillis() < deadline) {
            if (pred()) return true
            Thread.sleep(20)
        }
        return pred()
    }
}
