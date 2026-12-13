package org.indunet.robot.bus;

import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.List;
import org.junit.jupiter.api.Test;

/** Smoke: broker start accepts federation peer options (CLI-compatible strings). */
class FederationOptsTest {
    @Test
    void startRejectsInvalidJoinAddress() {
        BrokerOptions opts = options("broker-a", List.of("auto+"));
        RobotBusException err = assertThrows(RobotBusException.class, () -> new Broker(opts));
        assertTrue(err.getMessage().contains("needs an API address"), err.getMessage());
    }

    @Test
    void joinsRunningPeer() {
        try (Broker target = new Broker(options("broker-a", List.of()));
                Broker joining = new Broker(options("broker-b", List.of(target.apiListen())))) {
            assertTrue(joining.messageXsubBind().startsWith("tcp://"));
        }
    }

    private static BrokerOptions options(String id, List<String> peers) {
        String bind = "tcp://127.0.0.1:0";
        return new BrokerOptions(
                bind, bind, bind, bind, bind, bind, "127.0.0.1:0", null, true, false,
                id, 0, null, peers, false);
    }
}
