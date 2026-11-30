English | [中文](README-zh.md)

# *Robot Bus*

[![CI](https://github.com/indunet/robot-bus/actions/workflows/ci.yml/badge.svg)](https://github.com/indunet/robot-bus/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/robot-bus.svg?color=f74c00)](https://crates.io/crates/robot-bus)
[![PyPI](https://img.shields.io/pypi/v/robot-bus.svg?color=3775a9)](https://pypi.org/project/robot-bus/)
[![npm](https://img.shields.io/npm/v/robot-bus.svg?color=cb3837)](https://www.npmjs.com/package/robot-bus)
[![Maven Central](https://img.shields.io/maven-central/v/org.indunet/robot-bus.svg?label=Maven%20Central)](https://central.sonatype.com/artifact/org.indunet/robot-bus)
[![License](https://img.shields.io/badge/license-Apache%202.0-4EB1BA.svg)](https://www.apache.org/licenses/LICENSE-2.0.html)

Robot Bus is a lightweight messaging framework for robot applications. Its core is written in Rust for performance and memory safety, and language bindings let components share a broker to publish state, call services, and start or cancel long-running tasks. Core messaging runs on ZeroMQ without requiring ROS2.

SDKs: **Rust**, **Python**, **TypeScript**, **C++**, **Java**, **Kotlin**.

Platforms: **Windows**, **Linux**, **macOS**, **Android**, **Web browsers** (via the TypeScript SDK over WebSocket).

## *Key Features*

- **ROS2-style programming model:** `Node` and `spin`, topic pub/sub for streams, services for request/reply, and actions for goals, feedback, results, and cancellation. Nodes also support timers and parameters.
- **One broker, many languages:** Rust, Python, TypeScript, C++, Java, and Kotlin SDKs connect to the same bus. **Prefer starting the broker from your program** (`RobotBusBroker.start()`); the CLI is for demos or a standalone process.
- **Protobuf contracts:** All payloads are Protocol Buffers (not ROS CDR), aligned with common ROS2 package names under [`proto/`](proto/).

The Node programming model — `Context` / `Node`, topic pub-sub, service, action, and `spin` — is the stable public API.

Need a smaller build? See [build profiles](docs/en/build-profiles.md) for native ZMQ SDK, WebSocket communication, monitoring API, embedded console, and the optional tank demo. WS subscription overflow policies and queue metrics are documented in the [Rust QoS guide](docs/en/rust-api.md#high-water-mark-hwm-and-qos).

### *Install*

* Python

```bash
pip install robot-bus
```

* Rust

```toml
robot-bus = "3.3.0"
```

* npm

```bash
npm install robot-bus
```

* Maven

```xml
<dependency>
    <groupId>org.indunet</groupId>
    <artifactId>robot-bus</artifactId>
    <version>3.3.0</version>
</dependency>
```

* Gradle (Android)

```kotlin
implementation("org.indunet:robot-bus-android:3.3.0")
```

* C++ ([GitHub Releases](https://github.com/indunet/robot-bus/releases) DEB / MSI / prebuilt SDK archive)

```bash
sudo apt install ./robot-bus_3.3.0_linux_amd64.deb
```

CMake projects can fetch the prebuilt SDK instead of installing a package. See [C++ API — prebuilt SDK archive](docs/en/cpp-api.md#prebuilt-sdk-archive-cmake-fetchcontent).


### *System architecture*

![Robot Bus architecture showing native nodes, the browser SDK, and the Web console](docs/images/architecture-overview.svg)

[See broker routing, the Node model, federation, and ROS2 bridging](docs/en/architecture.md).

## *1. Quick start*

### *1.1 Install and start the broker*

**Prefer starting the broker from your program** (`RobotBusBroker.start()` / the equivalent API in each language) so it shares a process and lifecycle with your application. The CLI is for demos, multi-process bring-up, or a standalone long-running broker.

Install `robot-bus` with `python -m pip install robot-bus`. Then start a broker in terminal 1 and leave it running:

```bash
python -m robot_bus.broker --api-listen 127.0.0.1:15560 --tcp-only
```

In terminal 2, save the Topic example below as `demo.py` and run `python demo.py`. Seeing `acceleration.z: 9.8` in the terminal confirms that the node published and received a message. The HTTP address is used for discovery; the node exchanges messages over TCP.

The Service and Action examples also run independently and exit on success. Set `ROBOT_BUS_API_URL` to use another broker's reachable HTTP address.

See [deployment and troubleshooting](docs/en/deployment.md) for embedded broker lifecycles and multi-host deployment. Rust / Python / C++ multi-process examples: [`examples/`](examples/).

### *1.2 Topic (publish / subscribe)*

<!-- runnable: topic -->
```python
import os
import time
from threading import Event

import robot_bus
from robot_bus.sensor_msgs.msg.v1 import Imu
from robot_bus.geometry_msgs.msg.v1 import Vector3

api_url = os.environ.get("ROBOT_BUS_API_URL", "http://127.0.0.1:15560")
node = robot_bus.Node.discover("pilot", transport="tcp", api_url=api_url)
received = Event()

def on_imu(imu: Imu):
    if not received.is_set():
        print(f"acceleration.z: {imu.linear_acceleration.z}")
    received.set()

try:
    node.create_subscription("/robot1/imu", on_imu, msg_type=Imu)
    pub = node.create_publisher("/robot1/imu", Imu)
    node.start()
    deadline = time.monotonic() + 5.0
    while not received.is_set() and time.monotonic() < deadline:
        pub.publish(Imu(linear_acceleration=Vector3(z=9.8)))
        received.wait(0.05)
    if not received.is_set():
        raise TimeoutError("No IMU received within 5 seconds")
finally:
    node.shutdown()
    node.stop()
    node.wait()
```

Expected output includes: `acceleration.z: 9.8`.


### *1.3 Service*

<!-- runnable: service -->
```python
import os
import robot_bus
from robot_bus.std_srvs.srv.v1 import SetBoolRequest, SetBoolResponse

api_url = os.environ.get("ROBOT_BUS_API_URL", "http://127.0.0.1:15560")
server = robot_bus.Node.discover("worker", transport="tcp", api_url=api_url)
client = robot_bus.Node.discover("caller", transport="tcp", api_url=api_url)

def on_set_bool(req: SetBoolRequest) -> SetBoolResponse:
    return SetBoolResponse(success=True, message=f"set:{req.data}")

try:
    server.create_service(
        "/set_bool", on_set_bool,
        request_type=SetBoolRequest, response_type=SetBoolResponse,
    )
    server.start()
    svc = client.create_client(
        "/set_bool", request_type=SetBoolRequest, response_type=SetBoolResponse,
    )
    if not svc.wait_for_service(timeout=5.0):
        raise TimeoutError("Service /set_bool is not ready")
    reply = svc.call(SetBoolRequest(data=True), timeout=5.0)
    assert reply.success and reply.message == "set:True"
    print(f"service: {reply.success}, {reply.message}")
finally:
    client.shutdown()
    server.shutdown()
    server.stop()
    server.wait()
```

Expected output includes: `service: True, set:True`.


### *1.4 Action*

<!-- runnable: action -->
```python
import os
import robot_bus
from robot_bus.example_interfaces.action.v1 import (
    FibonacciGoal, FibonacciFeedback, FibonacciResult,
)

api_url = os.environ.get("ROBOT_BUS_API_URL", "http://127.0.0.1:15560")
server = robot_bus.Node.discover("worker", transport="tcp", api_url=api_url)
client = robot_bus.Node.discover("caller", transport="tcp", api_url=api_url)

def on_fibonacci(goal: FibonacciGoal):
    seq = []
    for i in range(max(0, goal.order)):
        seq.append(i if i < 2 else seq[-1] + seq[-2])
    return [
        ("FEEDBACK", FibonacciFeedback(sequence=seq[:-1])),
        ("RESULT", FibonacciResult(sequence=seq)),
    ]

try:
    server.create_action_server(
        "/fibonacci", on_fibonacci,
        goal_type=FibonacciGoal,
        feedback_type=FibonacciFeedback,
        result_type=FibonacciResult,
    )
    server.start()
    act = client.create_action_client(
        "/fibonacci", goal_type=FibonacciGoal,
        feedback_type=FibonacciFeedback, result_type=FibonacciResult,
    )
    if not act.wait_for_action_server(timeout=5.0):
        raise TimeoutError("Action /fibonacci is not ready")
    goal = act.send_goal(
        FibonacciGoal(order=5),
        feedback_callback=lambda fb: print(f"feedback: {list(fb.sequence)}"),
    )
    result = goal.result(timeout=10.0)
    assert list(result.sequence) == [0, 1, 1, 2, 3]
    print(f"result: {list(result.sequence)}")
finally:
    client.shutdown()
    server.shutdown()
    server.stop()
    server.wait()
```

Expected output includes: `result: [0, 1, 1, 2, 3]`.


More detail: [`docs/en/python-api.md`](docs/en/python-api.md).

Subscription setup is asynchronous, so the Topic example publishes repeatedly within a deadline. `start()` drives callbacks in the background while the main thread waits for service/action results. Retrying application requests requires a separate idempotency design.

### *1.5 Cross-language example*

Run the [Python listener and Rust talker](examples/README.md#1-topic-topic_imu) against one TCP broker. Start the listener first. Both use `Imu` on `/examples/imu`; `linear_acceleration.z=` in the listener's terminal shows the Rust publisher's data reached Python. See the [interop test matrix](tests/interop/README.md) for other tested language pairs and message patterns.

### *1.6 Documentation*

- **Run an example:** [Native topic, service, and action examples](examples/README.md).
- **Choose an SDK:** [API comparison](docs/en/api-compare.md) and the language guides below.
- **Deploy or troubleshoot:** [Deployment guide](docs/en/deployment.md), [architecture](docs/en/architecture.md), and [support and verification](docs/en/support.md).
- [Compare Robot Bus and ROS2 benchmark results](docs/en/performance.md).
- **Use a browser:** [Build a WebSocket client](docs/en/typescript-api.md#browser-websocket-rpc) or [inspect a broker in the console](#2-web-console). Both work without ROS2. `/ws-rpc` uses V3 framing and is incompatible with V2 clients.
- **Connect to an existing ROS2 system:** Use the [bridge guide](docs/en/ros2-bridge.md) to map your node's interfaces. To see the full browser-to-ROS2 path first, try the [self-contained lab](docs/en/ros2-web.md), which starts its own ROS2 node.

| Language | Package / artifact | Guide |
|----------|--------------------|-------|
| Python | [PyPI `robot-bus`](https://pypi.org/project/robot-bus/) | [`docs/en/python-api.md`](docs/en/python-api.md) |
| Rust | [crates.io `robot-bus`](https://crates.io/crates/robot-bus) | [`docs/en/rust-api.md`](docs/en/rust-api.md) |
| TypeScript | [npm `robot-bus`](https://www.npmjs.com/package/robot-bus) | [`docs/en/typescript-api.md`](docs/en/typescript-api.md) |
| C++ | [GitHub Releases](https://github.com/indunet/robot-bus/releases) (DEB / MSI / SDK archive) | [`docs/en/cpp-api.md`](docs/en/cpp-api.md) |
| Java | Maven Central `org.indunet:robot-bus` | [`docs/en/java-api.md`](docs/en/java-api.md) |
| Android | Maven Central `org.indunet:robot-bus-android` | [`docs/en/android-api.md`](docs/en/android-api.md) |

## *2. Web console*

With `robot-bus` installed, run the broker in a terminal and leave it running.

```bash
python -m robot_bus.broker --api-listen 127.0.0.1:15560 --tcp-only
```

Open **http://127.0.0.1:15560** in a browser. The console shows broker status, topics, services, actions, topology, and logs. You can also open it after starting the broker with `RobotBusBroker.start()` or `cargo run --bin robot_bus_broker`. Use the address shown in the startup log if the port differs.

<details>
<summary>Watch the Python startup and browser walkthrough</summary>

![A terminal starts the broker with Python, then Chrome opens the console at 127.0.0.1:15560 and shows the active broker](docs/images/python-broker-console.gif)

</details>

![Tank sim in the Web console](docs/images/tank-sim.gif)

*Tank demo* — sidebar **TANK**. Click the panel, then drive with **arrow keys**; or switch to point navigation and **click on the map** to send a goal.

For a hands-on walkthrough, try the [Tank demo](#21-tank-demo). Sidebar **DOCS** is shown by default (`--no-docs` to hide). The console uses the same port as the API / WebSocket server. Disable the UI with `--no-console` if needed. For frontend development, see [`console/README.md`](console/README.md).

### *2.1 Tank demo*

1. Start the broker (`python -m robot_bus.broker`).
2. Open **http://127.0.0.1:15560** and choose **TANK** (or go to `/tank/`).
3. Click the panel and drive with the arrow keys, or switch to point navigation and click on the map.

Opening the panel starts an in-process node that subscribes to `/robot_bus/tank/cmd_vel` and publishes `/robot_bus/tank/pose`. Browsers share one simulation (teleoperation is last-writer-wins). Disable it with `--no-tank`.

## *3. ROS2 bridge*

The in-process bridge connects Robot Bus and ROS2 topics, services, and actions. It targets **Humble** and **Jazzy**; see [support status](docs/en/support.md) for verification by language and feature. The core SDK does not require ROS2.

See the [ROS2 bridge guide](docs/en/ros2-bridge.md) for setup and Rust, Python, and C++ examples, or try the [ROS2 bridge lab](docs/en/ros2-web.md) for an end-to-end demo.

## *4. Contribution*

See [contributing](CONTRIBUTING.md) for source setup, checks by language and documentation validation.

If you are interested in this project and want to join and undertake part of the work (development/testing/documentation),
please feel free to contact me via email <deng_ran@aliyun.com>

 *Robot Bus* is not built for profit. In restless moments, writing code brings me calm; if this library helps you, that is the motivation for me to keep refining it.


## *5. License*

Robot Bus is released under the [Apache 2.0 license](LICENSE).

```
Copyright 2026 indunet.org

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at the following link.

     http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
```
