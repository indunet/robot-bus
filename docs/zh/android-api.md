[English](../en/android-api.md) | 中文

# Android API

Maven: `org.indunet:robot-bus-android`  
Package: `org.indunet.robot.bus`  
**minSdk 24** · 与 Java SDK 共用同一份实现，另带 Android 初始化（`RobotBusAndroid.init`）和 `jniLibs`

AAR 直接编译 [`bindings/java`](../../bindings/java/src/main/java/org/indunet/robot/bus) 的源码，不依赖 `org.indunet:robot-bus` 这个 JAR。不要在同一个应用里同时依赖 JAR 和 AAR，两个包里的类会重复。

Android 和 Java 共用[流式 Action 服务端](java-api.md)。Kotlin 处理函数接收 `goal, ctx`，通过 `ctx.publishFeedback(...)` 发送反馈，用 `ctx.cancelRequested()` 检查取消请求，最后返回一个结果。

```bash
# Maven Central (when published)
# implementation("org.indunet:robot-bus-android:3.5.1")

# 本地：
just gen-android    # → bindings/android/generated/
just android-dev    # NDK .so + assembleRelease
just test-android   # host单测（桌面 librobot_bus_c）
```

| 产物 | 坐标 | 说明 |
|------|------|------|
| Android AAR | `org.indunet:robot-bus-android` | 共用的 Java API + `jniLibs` + 内嵌 protobuf stubs |

## 初始化

在 `Application.onCreate`（或首次使用 `Node` / `Broker`之前）调用一次：

```kotlin
class App : Application() {
  override fun onCreate() {
    super.onCreate()
    RobotBusAndroid.init(this) // System.loadLibrary("robot_bus_c")
  }
}
```

```kotlin
// build.gradle.kts
dependencies {
  implementation("org.indunet:robot-bus-android:3.5.1")
}
```

## Message bus

在 Android 上用 `RobotBusAndroid.init(this)` 传入 Android `Context` 后，应用内 broker 会在 App 的私有 `cacheDir` 下创建临时 IPC 目录，并在关闭时清理。同一 App 的其它进程可通过 `Node.discover(name, "ipc", opts)` 获取实际路径；同进程 `inproc` 仍需与 broker 共享同一个 Robot Bus `Context`。显式设置 `brokerOptions(tcpOnly = true)` 可关闭这两种本地传输。

`Node`、`Broker` 等方法就是 Java SDK 的方法。Kotlin 不能对它们使用具名参数（例如 `qosDepth = 5`），按位置传参，或使用下面的重载。选项对象用 `brokerOptions`、`nodeOptions`、`discoverOpts`，这三个函数带默认参数。

Android 上没有独立 CLI，**在进程内起 broker**（`Broker()`）是推荐用法：

```kotlin
import org.indunet.robot.bus.Broker
import org.indunet.robot.bus.Node
import org.indunet.robot.bus.discoverOpts
import org.indunet.robot.bus.geometry_msgs.msg.v1.Vector3
import org.indunet.robot.bus.sensor_msgs.msg.v1.Imu

Broker().use { _ ->
  Node.discover("pilot", "tcp", discoverOpts(apiUrl = "http://127.0.0.1:15560")).use { node ->
    val imuPub = node.createPublisher("/robot1/imu", Imu::class.java)
    val sub = node.createSubscription(
      "/robot1/imu",
      { imu -> println("z=${imu.angularVelocity.z}") },
      Imu::class.java,
    )
    // sub.destroy()
    // createWallTimer；qosDepth；waitForMessage / waitForService
    // listParameters() → ListParametersResult；listAllParameters()；undeclareParameter
    // getParameter(name) → Parameter；取值 getParameterValue(name)

    imuPub.publish(
      Imu.newBuilder()
        .setAngularVelocity(Vector3.newBuilder().setZ(0.1).build())
        .setLinearAcceleration(Vector3.newBuilder().setZ(9.8).build())
        .build(),
    )
    // node.spin()
  }
}
```

Android 使用同一套原生 Topic QoS。可通过 `qosDepth` 控制等待回调的数据量，或在两端传 `transientLocal=true` 为晚加入订阅者补发状态。见 [Java Topic 示例](java-api.md)。

### HTTP发现（填地址，不选传输）

对已知 API口请求 `GET /api/v1/discover`：

```kotlin
val node = Node.discover(
    "talker", "tcp", discoverOpts(apiUrl = "http://127.0.0.1:15560"))
// 可选：brokerId、timeoutSecs；BrokerOptions 的 noDiscovery / domainId 非 UDP
```

跨 broker（federation）：

```kotlin
import org.indunet.robot.bus.Broker
import org.indunet.robot.bus.brokerOptions

Broker(
  brokerOptions(
    brokerId = "broker-a",
    messagePeers = listOf("tcp://10.0.0.2:15581"),
    servicePeers = listOf("broker-b=tcp://10.0.0.2:15663"),
    actionPeers = listOf("broker-b=tcp://10.0.0.2:15665"),
    tcpOnly = true,
    noConsole = true,
  ),
).use { _ ->
  // …
}
```

## 本地参数

```kotlin
node.declareParameter("max_speed", 1.5)
node.setParameter("max_speed", 2.0)
val v = node.getParameterValue("max_speed") as Double
node.loadParametersFromYamlStr("ros__parameters:\n  max_speed: 3.0\n")
```

标量：`Boolean` / `Long` / `Double` / `String`。

## 测试

| 测试 | 命令 |
|------|------|
| `RobotBusAndroid.init`（无 jniLibs时失败） | `just test-android` |
| 参数 + typed pub-sub | 同上（host加载桌面 `librobot_bus_c`） |

## 本地开发

```bash
export ANDROID_HOME=$HOME/Library/Android/sdk
just gen-android
just android-dev       # 需 NDK 26 + cargo-ndk
just test-android
```

目录：[`bindings/android/`](../../bindings/android/)。JVM Java绑定见 [`java-api.md`](java-api.md)。
