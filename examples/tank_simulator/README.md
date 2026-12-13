# Tank simulator

The Rust node runs the simulation. The browser uses the TypeScript SDK over WebSocket RPC. Both are ordinary clients of a running Robot Bus broker. The broker needs HTTP discovery and WebSocket RPC. Its embedded console is optional.

## Run from the repository root

Generate the Rust and TypeScript messages and build the browser SDK once. If you already ran `just gen-rust` and `just console`, skip this step.

```sh
just gen-rust
(cd bindings/typescript && npm ci && npm run gen && npm run build:ts)
```

Start a broker, for example with `python -m robot_bus.broker` from an installed Python package. To use the Rust broker from this checkout, run `just console` once, then `cargo run --bin robot_bus_broker`.

Run the simulator and the web client in separate terminals.

```sh
just tank
```

```sh
cd examples/tank_simulator/web
npm ci
npm run dev
```

Open the URL printed by Vite. For a different broker, run `just tank http://localhost:15660` and append `?broker=http://localhost:15660` to the page URL. The broker must allow the page origin if an explicit origin allowlist is configured.

Click the panel and use the arrow keys to drive. For point or multi-waypoint navigation, select the mode, place goals on the map and choose Execute. Reset returns the simulator to the center. All tabs share the same node. Closing a tab disconnects that client. Press Ctrl+C in the simulator terminal to stop the node.

| Endpoint | Role |
| --- | --- |
| `/tank/cmd_vel` | Twist commands from the browser |
| `/tank/pose` | Pose2D from the simulator at 20 Hz |
| `/tank/reset` | Reset service |
| `/tank/point_navigation` | Point navigation action |
| `/tank/multi_waypoint_navigation` | Multi-waypoint action |

These names are outside the broker's reserved namespace and can be federated. Run one simulator per connected group of brokers to avoid overlapping publishers and workers.
