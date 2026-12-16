# ROS 2 bridge conformance

The Rust, Python and C++ bridges are independent runtimes. Anything that must behave the
same in all three is written down once here and executed by a runner per language.

| File | What it pins down | Runners |
| --- | --- | --- |
| `constants.yaml` | Console topic names, idle / detect / snapshot timings, default RPC timeouts and concurrency, RPC error prefixes. **Generated** into each language by `scripts/generate_ros2_constants.py` (`just gen-ros2-constants`); CI runs it with `--check`. | Rust unit test checks the file against `robot_bus::console_topics` and `rpc_error_body`. |
| `scenarios/demand.yaml` | Lazy subscriptions, transport filters, restart and reordered demand. | Same three ROS-free runners as RPC errors. |
| `scenarios/rpc_error_body.yaml` | Bridge status + message → RESULT error body (`<prefix>\0<message>`). | Rust `crates/robot-bus-core/tests/ros2_conformance.rs`, Python `bindings/python/tests/test_ros2_bridge_conformance.py`, C++ `bindings/cpp/tests/ros2_bridge_conformance.cpp` |
| `scenarios/route_validation.yaml` | Which route sets `build()` rejects, and with which problems. | Python (same file as above), Rust `robot-bus-ros2` (`builder::route_mapper_tests::conformance`, needs ROS to compile). C++ `validate_routes()` has no ROS-free runner yet. |

Run everything that needs no ROS with `just test-ros2-conformance`.

## Adding a scenario

1. Add a case to the YAML file (substrings in `problems`, exact `count`).
2. If a runner disagrees, fix the *runtime*, not the scenario, unless the scenario is wrong.
3. A new suite needs a runner in every language that can run it; list them in the table.

The C++ runner has no YAML parser: `scripts/export_ros2_conformance.py` turns the suites listed
in its `EXPORTS` table into TSV first.
