package org.indunet.robot.bus;

/** Streaming action handler. Publish feedback through the context and return the result bytes. */
@FunctionalInterface
public interface ActionHandler {
    byte[] handle(byte[] body, ActionGoalContext context);
}
