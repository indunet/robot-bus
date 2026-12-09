# robot-bus-broker

Broker for [robot-bus](https://github.com/indunet/robot-bus): message / service /
action routing, federation, the WebSocket RPC server, the embedded web console, and
the tank demo.

Most users should depend on the [`robot-bus`](https://crates.io/crates/robot-bus)
crate, which re-exports this crate together with the `robot-bus-core` participant
SDK and ships the `robot_bus_broker` and `rbus` command-line programs.
