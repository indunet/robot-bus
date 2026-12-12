package org.indunet.robot.bus;

import com.sun.jna.Pointer;

/** Per-goal context for a streaming action server. Valid only during the handler call. */
public final class ActionGoalContext {
    private Pointer raw;

    ActionGoalContext(Pointer raw) {
        this.raw = raw;
    }

    synchronized void invalidate() {
        raw = null;
    }

    private Pointer checkedPointer() {
        if (raw == null) {
            throw new IllegalStateException("action handler has returned");
        }
        return raw;
    }

    public synchronized String goalId() {
        return NativeUtils.takeCString(
                RobotBusC.Holder.INSTANCE.robot_bus_action_goal_context_goal_id(checkedPointer()));
    }

    public synchronized boolean cancelRequested() {
        return RobotBusC.Holder.INSTANCE.robot_bus_action_goal_context_cancel_requested(checkedPointer()) != 0;
    }

    public synchronized void publishFeedback(byte[] body) {
        byte[] payload = body != null ? body : new byte[0];
        RobotBusC.Holder.INSTANCE.robot_bus_action_goal_context_publish_feedback(
                checkedPointer(), payload, payload.length);
    }
}
