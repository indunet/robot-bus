English | [中文](../zh/architecture.md)

# Architecture

Robot Bus gives applications a ROS 2–style Node API for topics, services, and actions. SDKs share Protobuf message definitions, and the broker routes payloads across languages. The [ROS 2 bridge](#ros-2-bridge) is an optional integration for connecting to an existing ROS 2 graph.

## System overview

![Native ZeroMQ nodes, browser WebSocket clients, and operators using the broker’s HTTP console](../images/architecture-overview.svg)

- Native SDKs use ZeroMQ for application traffic. For TCP, `GET /api/v1/discover` supplies the data ports. Clients use the host they contacted unless the broker advertises a different host.
- The [TypeScript browser SDK](typescript-api.md#browser-websocket-rpc) uses `/ws-rpc` to publish and subscribe, call services, and send action goals. Service and action servers run on native ZeroMQ nodes.
- The [Web console](../../README.md#2-web-console) provides runtime inspection. Its UI at `/`, HTTP discovery, and WebSocket RPC share the broker’s HTTP listener, which defaults to port `15560`.

## Broker and transports

![Native socket paths through the broker for topics, services, and actions](../images/architecture-broker.svg)

The broker can run inside an application or as a standalone process. Topic routing uses an XSUB/XPUB proxy. Service routing selects a worker by service name and correlates the reply. Action routing tracks each goal so feedback, results, and cancellation reach the appropriate endpoint. The broker routes by names and protocol metadata while keeping Protobuf payloads opaque. Use the [deployment guide](deployment.md) to choose a transport and configure ports.

A node that names no transport uses `auto`: after discover it takes inproc when the broker runs in its own ZeroMQ `Context`, IPC when the broker is on the same host and its service and action sockets answer a probe for the advertised `brokerInstance`, and TCP otherwise. Browsers always use WebSocket; native code never falls back to it. See [default transport](rust-api.md#default-transport-auto).

Native subscriptions have independent KeepLast queues between receive and callback execution. Stateful publishers retain the current sample. Brokers carry replay requests and responses through the topic routing path. See [topic QoS and retention](rust-api.md#high-water-mark-hwm-and-qos).

## Node model

![Node connection options, registered entities, and callback execution](../images/architecture-node.svg)

Constructing a `Node` alone leaves the connection unestablished. For readiness, explicitly discover the broker or use `wait_for_broker`. Register publishers, subscriptions, servers, and other entities, then drive callbacks with `spin()` or the SDK’s background `start()` where available. Within a single process, an inproc broker and its nodes share a ZeroMQ `Context`.

## Broker federation

![Broker B discovers Broker A over HTTP and opens bidirectional ZeroMQ links for topics, services, and actions](../images/architecture-federation.svg)

With two current brokers, start A first and pass `--peer A:15560` when starting B. A advertises `federation: ["join", "rbf2"]` and `messageFedPort` in discovery. B uses the advertised endpoints to join A. That one configuration enables traffic in both directions while clients stay connected to their local brokers. Topic links exchange subscription demand, and the reserved `/robot_bus` topic namespace stays on each broker.

Clients query their own broker for service and action readiness. A local worker or a remote route makes the endpoint ready. The four built-in services for topology registration and removal, topic type registration and readiness lookup stay local to each broker.

Brokers may be linked in a cycle, for example A→B, B→C and C→A. A topic message then reaches a broker over more than one path. The first broker to forward a message stamps it, and every broker drops a copy it has already handled, so a subscriber receives one copy. A service call or action goal is routed to a single worker and runs once. A peer receives a topic only when one of its subscription filters selects it by the node rule: an exact name, or a namespace ending in `/`. A filter is not a raw prefix.

`--peer auto+A:15560` still requires the peer's HTTP API address; it does not scan the LAN. At startup, the three buses select one transport together: inproc for embedded brokers sharing the exact ZeroMQ `Context`, otherwise IPC if all three local sockets verify as belonging to the discovered broker instance, and TCP otherwise. In embedded Rust, add the API address to `RobotBusConfig::auto_peers`. The running broker does not reselect the transport; restart the joining broker to select again if the peer's endpoints change.

Plain `--peer A:15560` always uses TCP. `--peer ipc+A:15560` requires IPC and does not fall back. The target must advertise both `join` and `rbf2` and provide a nonzero `messageFedPort`. `rbf2` is the federation protocol version. A peer with any other version is rejected, so run the same robot-bus version on every linked broker. Mutual configuration still uses one active link per bus. A TCP topic link has two connections: topics whose payloads reach 16 KiB move to the second one, so large messages do not hold up small ones. IPC and inproc links use one. See the [broker options](rust-api.md#broker-startup) for explicit endpoints and fixed IPC directories.

## Payload encoding

Protobuf is the default encoding in every SDK. It is not part of the wire protocol. The broker forwards the payload unchanged and does not parse it. A publisher that omits a message type, or uses the raw-bytes API, can send any encoding. Subscribers on that topic must agree on the encoding themselves.

Typed publishers register a Protobuf full name with the local broker. While a local publisher holds that name, a different registration is recorded as a conflict. The console and `rbus topic` show the names returned in `conflictTypes` by the topics API.

Federation sends type names for requested topics in `TYPES` control frames over the existing connection. Brokers refresh them when subscriptions or types change and after reconnecting. They drop remote entries when demand ends or the link goes down. Local registrations take precedence and other names for the same topic appear as conflicts. Every broker on the path must support this feature. Message frames stay unchanged. Applications still supply their own custom definitions because federation does not distribute `.proto` files or descriptors.

Android lite messages have no descriptors; generated classes are registered by stripping the `org.indunet.robot.bus.` prefix from the Java class name, which is the protobuf full name. Custom lite types outside that package are not registered.

## ROS 2 bridge

![Robot Bus and ROS 2 meet in a bridge process with a Bus Node, typed mapper, and native ROS client](../images/architecture-ros2-bridge.svg)

A bridge runs in a Python, Rust, or C++ application and maps selected routes between Protobuf on Robot Bus and ROS 2 types on a Humble or Jazzy graph. Each route chooses one direction for topic data, service requests, or action goals. Service responses and action feedback and results flow back to the caller. See the [ROS 2 bridge guide](ros2-bridge.md) for typed mappers and examples.
