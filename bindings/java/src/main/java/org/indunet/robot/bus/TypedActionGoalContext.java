package org.indunet.robot.bus;

import com.google.protobuf.MessageLite;

/** Typed streaming context. Feedback messages must match the registered feedback type. */
public final class TypedActionGoalContext<Feedback extends MessageLite> {
    private final ActionGoalContext raw;
    private final Class<Feedback> feedbackType;

    TypedActionGoalContext(ActionGoalContext raw, Class<Feedback> feedbackType) {
        this.raw = raw;
        this.feedbackType = feedbackType;
    }

    public String goalId() {
        return raw.goalId();
    }

    public boolean cancelRequested() {
        return raw.cancelRequested();
    }

    public void publishFeedback(Feedback feedback) {
        if (!feedbackType.isInstance(feedback)) {
            throw new IllegalArgumentException(
                    "FEEDBACK must be "
                            + feedbackType.getSimpleName()
                            + ", got "
                            + (feedback == null ? "null" : feedback.getClass().getSimpleName()));
        }
        raw.publishFeedback(ProtoCodec.encode(feedback));
    }
}
