package org.indunet.robot.bus;

import com.google.protobuf.MessageLite;

/** Streaming typed action handler. Return one result message. */
@FunctionalInterface
public interface TypedActionHandler<
        Goal extends MessageLite, Feedback extends MessageLite, Result extends MessageLite> {
    Result handle(Goal goal, TypedActionGoalContext<Feedback> context);
}
