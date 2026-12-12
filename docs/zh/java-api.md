[English](../en/java-api.md) | 中文

# Java API

```bash
# Maven Central (when published)
# implementation("org.indunet:robot-bus:3.5.1")           // JVM

# 本地：
just java-dev       # gen-java + cargo FFI + mvn test
```

| 产物 | 坐标 | 说明 |
|------|------|------|
| JVM JAR | `org.indunet:robot-bus` | Java 11+，JNA + protobuf stubs |

包名 `org.indunet.robot.bus`。Android AAR 编译同一份 Java 源码，另带 `RobotBusAndroid.init`，不依赖本 JAR。不要在同一个 Android 应用里同时依赖两个包。见 [`android-api.md`](android-api.md)。

## Broker启动

**更鼓励在程序里启动 broker**，再跑业务。CLI 适合演示、多进程联调，或单独拉起常驻 broker。

进程内：

```java
import org.indunet.robot.bus.Broker;

try (Broker broker = new Broker()) {
  // broker默认 bind；业务节点连本机即可
}
```

需要独立进程时再用 CLI：

```bash
python -m robot_bus.broker
# 或 python -m robot_bus.broker --api-listen 0.0.0.0:15560 --tcp-only
```

跨 broker（federation）与 CLI同款字符串约定：

```java
import java.util.List;
import org.indunet.robot.bus.Broker;
import org.indunet.robot.bus.BrokerOptions;

BrokerOptions opts =
    new BrokerOptions(
        null,
        null,
        null,
        null,
        null,
        null,
        null,
        null,
        true,
        true,
        "broker-a",
        List.of("tcp://10.0.0.2:15581"),
        List.of("broker-b=tcp://10.0.0.2:15663"),
        List.of("broker-b=tcp://10.0.0.2:15665"));
try (Broker broker = new Broker(opts)) {
  // …
}
```

## Message bus（Node + spin）

接近 ROS2：`Node` → `createPublisher` / `createSubscription` → `spin()`。

主推 **typed**（创建时传入 protobuf `Class`，自动 `toByteArray` / `parseFrom`）；不传类型则仍为 raw `byte[]`。

```java
import org.indunet.robot.bus.Broker;
import org.indunet.robot.bus.Node;
import org.indunet.robot.bus.TypedTopicPublisher;
import org.indunet.robot.bus.geometry_msgs.msg.v1.Vector3;
import org.indunet.robot.bus.sensor_msgs.msg.v1.Imu;

try (Broker broker = new Broker();
     Node node = new Node("pilot")) {
  TypedTopicPublisher<Imu> imuPub = node.createPublisher("/robot1/imu", Imu.class);
  var sub = node.createSubscription(
      "/robot1/imu",
      (imu) -> System.out.println("z=" + imu.getAngularVelocity().getZ()),
      Imu.class);
  // sub.destroy();  // 或 AutoCloseable

  // createWallTimer = createTimer别名
  // qosDepth可选；waitForMessage / client.waitForService / waitForActionServer
  // listParameters() → {names, prefixes}；listAllParameters()；undeclareParameter
  // getParameter(name) → Parameter；取值也可用 getParameterValue(name)

  imuPub.publish(
      Imu.newBuilder()
          .setAngularVelocity(Vector3.newBuilder().setZ(0.1).build())
          .setLinearAcceleration(Vector3.newBuilder().setZ(9.8).build())
          .build());

  // node.spin();
}
```

Raw bytes（兼容旧用法）：

```java
var pub = node.createPublisher("/robot1/imu");
pub.publish(imu.toByteArray());

node.createSubscription("/robot1/imu", (payload) -> {
  Imu msg = Imu.parseFrom(payload);
});
```

原生订阅的 `qosDepth` 设置丢旧留新的待处理队列。在原生发布和订阅两端都传 `true` 开启 `transient_local`。

```java
var statePublisher = node.createPublisher("/robot1/map_state", 1, true);
var stateSubscription = node.createSubscription(
    "/robot1/map_state", state -> System.out.println(state.length), null, 1, true);
```

### Android

见 [`android-api.md`](android-api.md)（与本 JAR 共用实现；`RobotBusAndroid.init`、Node、参数等）。

### HTTP发现（填地址，不选传输）

对已知 API口请求 `GET /api/v1/discover`，拿到可连接的 ZMQ端点。传输仍由你指定；发现只填充位置：

```java
Node node = Node.discover(
    "talker", "tcp", new DiscoverOpts("http://127.0.0.1:15560"));
// 可选：brokerId、timeoutSecs；null / 0 → 默认
// BrokerOptions.noDiscovery / domainId为兼容软标签，非 UDP组播
```

### WebSocket RPC模式 Node（客户端）
`Node.ws` / `Node.wsAt`经 broker WebSocket RPC服务端接入，不创建 ZMQ socket。

| 支持 | 不支持 |
|------|--------|
| `createSubscription` | `createService` |
| `createPublisher` | `createActionServer` |
| `createClient` | — |
| `createActionClient` | |
| `createTimer`、`spin` / `shutdown` | |

```java
Node node = Node.ws("web-client");
// 或 Node.wsAt("web-client", "http://127.0.0.1:15560");
```

### Service / Action（typed）

Action 服务端的处理函数接收 `(goal, ctx)`，执行中调用 `ctx.publishFeedback(...)`，通过 `ctx.cancelRequested()` 检查取消请求，最后返回一个结果。原始字节接口使用 `byte[]` 和 `ActionGoalContext`。强类型接口使用 `TypedActionGoalContext<Feedback>`。上下文仅在本次处理函数执行期间有效。

```java
import org.indunet.robot.bus.example_interfaces.action.v1.FibonacciFeedback;
import org.indunet.robot.bus.example_interfaces.action.v1.FibonacciGoal;
import org.indunet.robot.bus.example_interfaces.action.v1.FibonacciResult;
import org.indunet.robot.bus.std_srvs.srv.v1.SetBoolRequest;
import org.indunet.robot.bus.std_srvs.srv.v1.SetBoolResponse;

node.createService(
    "/set_bool",
    req -> SetBoolResponse.newBuilder()
        .setSuccess(true)
        .setMessage("set:" + req.getData())
        .build(),
    SetBoolRequest.class,
    SetBoolResponse.class);

var svc = node.createClient("/set_bool", SetBoolRequest.class, SetBoolResponse.class);
// SetBoolResponse reply = svc.call(SetBoolRequest.newBuilder().setData(true).build(), 5.0);

node.createActionServer(
    "/fibonacci",
    (goal, ctx) -> {
      var result = FibonacciResult.newBuilder();
      for (int i = 0; i < goal.getOrder() && !ctx.cancelRequested(); i++) {
        result.addSequence(i < 2 ? i : result.getSequence(i - 1) + result.getSequence(i - 2));
        ctx.publishFeedback(FibonacciFeedback.newBuilder()
            .addAllSequence(result.getSequenceList()).build());
      }
      return result.build();
    },
    FibonacciGoal.class,
    FibonacciFeedback.class,
    FibonacciResult.class);

var act =
    node.createActionClient(
        "/fibonacci", FibonacciGoal.class, FibonacciFeedback.class, FibonacciResult.class);
node.start();
try (var handle = act.sendGoal(FibonacciGoal.newBuilder().setOrder(5).build(),
                               null, 10.0, feedback -> System.out.println(feedback.getSequenceList()))) {
    FibonacciResult result = handle.result(10.0);
}
```

### Executor / callback group

```java
MultiThreadedExecutor executor = new MultiThreadedExecutor(4);
executor.addNode(node);
CallbackGroup group = node.createCallbackGroup(CallbackGroupType.Reentrant);
node.createSubscription("/robot1/imu", cb, Imu.class, group);
```

## 与 Protobuf配合

消息包挂在 `org.indunet.robot.bus.<pkg>.{msg|srv|action}.v1`（与 Python `robot_bus.<pkg>…` / C++ `robot_bus/…`对齐）：

| 语言 | 路径 |
|------|------|
| Java / Android | `import org.indunet.robot.bus.sensor_msgs.msg.v1.Imu;`（Android见 [android-api.md](android-api.md)） |
| Python | `from robot_bus.sensor_msgs.msg.v1 import Imu` |
| TypeScript | `import { Imu } from "robot-bus/sensor_msgs/msg/v1/imu.js"` |
| C++ | `#include <robot_bus/sensor_msgs/msg/v1/imu.pb.h>` |

本地改 proto后：

```bash
just gen-java   # → bindings/java/generated/（gitignored；protoc 29.3，GENCODE_PROTOC）
just java-dev
```

发布到 Maven Central的 JAR/AAR **已嵌入** stubs；消费方不需要 `protoc`。运行时依赖 `com.google.protobuf:protobuf-java` **4.29.3 或更新**（已测到 4.36.2）。Android 使用同一下限的 `protobuf-javalite`。lite 类没有 descriptor；SDK 去掉 `org.indunet.robot.bus.` 包前缀作为类型名，对生成的消息这就是 protobuf 全名。

## 本地开发

```bash
just gen-java
just java-dev          # 含 MsgsRoundtripTest + EndpointSmokeTest
just java-install      # ~/.m2（仅 JVM；Android不再需要）
```

## 当前 Java API一览

| 符号 | 说明 |
|------|------|
| `Node(name)` / `Node(name, NodeOptions)` | 建节点 |
| `Node.tcp` / `ipc` / `inproc` / `inproc(Context, …)` / `withContext` / `ws` / `wsAt` / `discover` | 传输预设；同进程 inproc须共享 `Context`；`discover`只填地址 |
| `declareParameter` / `getParameter` / `setParameter` / `hasParameter` / `listParameters` | 本节点本地参数（Boolean / Long / Double / String） |
| `loadParametersFromYaml` / `loadParametersFromYamlStr` | 从 YAML文件或字符串加载参数 |
| `Parameter` | `getParameter` / `listAllParameters`返回的 name/value |
| `ListParametersResult` | `listParameters`的 `{names, prefixes}` |
| `SubscriptionHandle` / `ServiceHandle` / `ActionServerHandle` | `create*`返回；可 `destroy()` / `close()` |
| `node.spin()` / `spinOnce` / `shutdown` | 驱动回调 |
| `createPublisher(topic)` / `createPublisher(topic, Class<T>)` | raw → `TopicPublisher`；typed → `TypedTopicPublisher` |
| `createSubscription(..., MsgCallback)` / `(..., TypedMsgCallback, Class)` | raw `byte[]`或 typed `Message` |
| `createService` / `createClient` | raw或 typed（`Request`/`Response` Class） |
| `createActionServer` / `createActionClient` | raw或 typed（goal/feedback/result Class） |
| `Context` | 共享 ZMQ context（同进程 inproc必需） |
| `Broker` / `Broker(Context, …)` | 进程内 broker |
| `SingleThreadedExecutor` / `MultiThreadedExecutor`（可传 `Context`） | 显式执行器 |

WebSocket RPC模式见上一节；底层 C ABI与 C++共用 `librobot_bus_c`。Android入口见 [`android-api.md`](android-api.md)。