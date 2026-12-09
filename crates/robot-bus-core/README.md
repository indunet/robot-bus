# robot-bus-core

Participant SDK for [robot-bus](https://github.com/indunet/robot-bus): `Node`,
executors, topic / service / action clients, and the ZeroMQ transport, wire, and
discovery layers.

Most users should depend on the [`robot-bus`](https://crates.io/crates/robot-bus)
crate instead. It re-exports everything in this crate and adds the broker,
WebSocket server, and embedded web console. Depend on `robot-bus-core` directly
only for client-only programs that never host a broker.
