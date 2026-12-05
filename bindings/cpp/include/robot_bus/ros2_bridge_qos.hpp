#pragma once

#include <robot_bus/node.hpp>
#include <robot_bus/ros2_bridge_health.hpp>

#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

#ifdef ROBOT_BUS_HAS_ROS2
#include <atomic>
#include <chrono>
#include <mutex>
#include <rcl_action/action_client.h>
#include <rcl_action/action_server.h>
#include <rclcpp/rclcpp.hpp>
#include <rclcpp_action/rclcpp_action.hpp>
#endif

namespace robot_bus {

/// Topic / service / action bridge direction (ROS 2 ↔ robot-bus).
enum class Direction {
  Ros2ToBus = 0,
  BusToRos2 = 1,
};

/// The demo `example_interfaces` Fibonacci mapper exists in the ROS-less stub build and in ROS
/// builds configured with `-DROBOT_BUS_ROS2_DEMO=ON` (the default).
#if !defined(ROBOT_BUS_HAS_ROS2) || defined(ROBOT_BUS_HAS_ROS2_DEMO)
#define ROBOT_BUS_FIBONACCI_MAPPER 1
#endif

/// Who owns the process-wide rclcpp context.
enum class RosContextPolicy {
  /// Use the current context; initialise one if there is none and never shut it down (default).
  Shared,
  /// Initialise the context if needed and shut it down when the bridge is destroyed (only when
  /// this bridge initialised it).
  Owned,
};

/// True when this translation unit / consumer was built with `ROBOT_BUS_HAS_ROS2`
/// (link `robot_bus_ros2_bridge`). Independent of the C ABI stub.
inline bool ros2_available() {
#ifdef ROBOT_BUS_HAS_ROS2
  return true;
#else
  return false;
#endif
}

inline constexpr const char *kRos2BridgeUnavailable =
    "ROS 2 bridge not built: link robot_bus_ros2_bridge "
    "(CMake -DROBOT_BUS_ROS2=ON) after sourcing Humble/Jazzy";

// Timeouts / concurrency defaults (kServiceCallTimeoutSecs, kActionConcurrency, ...)
// come from the generated ros2_bridge_constants.hpp.

/// Intermediate after [`RosQos::keep_last`]; finish with `.reliable()` or `.best_effort()`.
class RosQos;

class RosQosKeepLast {
 public:
  RosQos reliable() const;
  RosQos best_effort() const;

 private:
  friend class RosQos;
  explicit RosQosKeepLast(int32_t depth) : depth_(depth) {}
  int32_t depth_;
};

/// QoS of a **ROS** endpoint: KeepLast depth, reliability and durability.
/// Bus endpoints use `BusQos` instead (the bus has no DDS reliability/durability).
///
/// Usual routes use named presets (`sensor_data`, `ros_default`, `latched`).
/// Custom depth still uses `keep_last(n).reliable()` / `.best_effort()`.
/// C++ uses `ros_default()` because `default` is a keyword (Python/Rust: `default()`).
class RosQos {
 public:
  static RosQosKeepLast keep_last(int32_t depth) { return RosQosKeepLast(depth); }
  /// ROS `SensorDataQoS`: KeepLast 5, best effort, volatile.
  static RosQos sensor_data() { return keep_last(5).best_effort(); }
  /// ROS `qos_profile_default` / `ServicesQoS`: KeepLast 10, reliable, volatile.
  /// Not ROS `SystemDefaultsQoS` (RMW/DDS vendor defaults).
  static RosQos ros_default() { return keep_last(10).reliable(); }
  /// Latched ROS topics such as `/tf_static`: KeepLast 1, reliable, transient local.
  static RosQos latched() { return keep_last(1).reliable().transient_local(); }
  int32_t depth() const { return depth_; }
  bool is_best_effort() const { return best_effort_; }
  bool is_reliable() const { return !best_effort_; }
  bool is_transient_local() const { return transient_local_; }
  bool is_volatile() const { return !transient_local_; }

  /// ROS `TRANSIENT_LOCAL` (latch). Needed for `/tf_static` and other latched topics.
  RosQos transient_local() const { return RosQos(depth_, best_effort_, true); }
  /// ROS `VOLATILE` (default). `volatile` is a C++ keyword, so this matches rclcpp.
  RosQos durability_volatile() const { return RosQos(depth_, best_effort_, false); }

 private:
  friend class RosQosKeepLast;
  RosQos(int32_t depth, bool best_effort, bool transient_local = false)
      : depth_(depth), best_effort_(best_effort), transient_local_(transient_local) {}
  int32_t depth_;
  bool best_effort_;
  bool transient_local_;
};

inline RosQos RosQosKeepLast::reliable() const { return RosQos(depth_, false); }
inline RosQos RosQosKeepLast::best_effort() const { return RosQos(depth_, true); }

/// QoS of a **bus** endpoint: only the KeepLast depth (the ZMQ high-water mark).
/// There is no reliability or durability to choose.
class BusQos {
 public:
  /// Typical streaming endpoint: KeepLast 8 (STREAM high-water mark).
  static BusQos stream() { return BusQos(8); }
  /// KeepLast `n` (clamped to at least 1).
  static BusQos depth(int32_t n) { return BusQos(n < 1 ? 1 : n); }
  /// ZMQ high-water mark.
  int32_t hwm() const { return hwm_; }

 private:
  explicit BusQos(int32_t hwm) : hwm_(hwm) {}
  int32_t hwm_;
};

/// Point-in-time copy of per-bridge topic drop counters.
struct DropStatsSnapshot {
  uint64_t convert_fail = 0;
  uint64_t decode_fail = 0;
  uint64_t publish_fail = 0;
};

inline std::string qos_console_label(const RosQos &qos) {
  std::string s = "keep_last(" + std::to_string(qos.depth()) + ").";
  s += qos.is_best_effort() ? "best_effort" : "reliable";
  if (qos.is_transient_local()) {
    s += ".transient_local";
  }
  return s;
}

inline std::string qos_console_label(const BusQos &qos) {
  return "keep_last(" + std::to_string(qos.hwm()) + ").best_effort";
}

inline const char *direction_label(Direction direction) {
  return direction == Direction::Ros2ToBus ? "ros→bus" : "bus→ros";
}

#ifdef ROBOT_BUS_HAS_ROS2
/// Atomic drop counters shared with ROS and bus callbacks.
struct DropStats {
  std::atomic<uint64_t> convert_fail{0};
  std::atomic<uint64_t> decode_fail{0};
  std::atomic<uint64_t> publish_fail{0};

  DropStatsSnapshot snapshot() const {
    return DropStatsSnapshot{
        convert_fail.load(std::memory_order_relaxed),
        decode_fail.load(std::memory_order_relaxed),
        publish_fail.load(std::memory_order_relaxed),
    };
  }
};


class BridgeDecodeError : public Error {
 public:
  explicit BridgeDecodeError(std::string msg) : Error(std::move(msg)) {}
};

inline rclcpp::Logger ros2_bridge_logger() {
  return rclcpp::get_logger("robot_bus.ros2_bridge");
}

inline void note_convert_fail(const std::shared_ptr<DropStats> &stats, const char *dir,
                              const std::string &topic, const char *err,
                              const std::shared_ptr<RouteHealth> &health = {}) {
  if (stats) {
    stats->convert_fail.fetch_add(1, std::memory_order_relaxed);
  }
  if (health) {
    health->record_convert_fail();
  }
  if (!health || health->should_log_warn()) {
    RCLCPP_WARN(ros2_bridge_logger(), "%s %s convert: %s", dir, topic.c_str(), err);
  }
}

inline void note_decode_fail(const std::shared_ptr<DropStats> &stats, const char *dir,
                             const std::string &topic, const char *err,
                             const std::shared_ptr<RouteHealth> &health = {}) {
  if (stats) {
    stats->decode_fail.fetch_add(1, std::memory_order_relaxed);
  }
  if (health) {
    health->record_decode_fail();
  }
  if (!health || health->should_log_warn()) {
    RCLCPP_WARN(ros2_bridge_logger(), "%s %s decode: %s", dir, topic.c_str(), err);
  }
}

inline void note_publish_fail(const std::shared_ptr<DropStats> &stats, const char *dir,
                              const std::string &topic, const char *err,
                              const std::shared_ptr<RouteHealth> &health = {}) {
  if (stats) {
    stats->publish_fail.fetch_add(1, std::memory_order_relaxed);
  }
  if (health) {
    health->record_publish_fail();
  }
  if (!health || health->should_log_warn()) {
    RCLCPP_WARN(ros2_bridge_logger(), "%s %s publish: %s", dir, topic.c_str(), err);
  }
}

template <typename ConvertFn, typename PublishFn>
void forward_ros_to_bus(const std::shared_ptr<DropStats> &stats, const std::string &topic,
                        ConvertFn &&convert, PublishFn &&publish,
                        const std::shared_ptr<RouteHealth> &health = {}) {
  if (health) {
    health->record_rx();
  }
  std::vector<uint8_t> bytes;
  try {
    bytes = std::forward<ConvertFn>(convert)();
  } catch (const std::exception &e) {
    note_convert_fail(stats, "ros→bus", topic, e.what(), health);
    return;
  } catch (...) {
    note_convert_fail(stats, "ros→bus", topic, "unknown", health);
    return;
  }
  try {
    std::forward<PublishFn>(publish)(bytes);
    if (health) {
      health->record_tx();
    }
  } catch (const std::exception &e) {
    note_publish_fail(stats, "ros→bus", topic, e.what(), health);
  } catch (...) {
    note_publish_fail(stats, "ros→bus", topic, "unknown", health);
  }
}

template <typename ConvertFn, typename PublishFn>
void forward_bus_to_ros(const std::shared_ptr<DropStats> &stats, const std::string &topic,
                        ConvertFn &&convert, PublishFn &&publish,
                        const std::shared_ptr<RouteHealth> &health = {}) {
  if (health) {
    health->record_rx();
  }
  try {
    auto ros_msg = std::forward<ConvertFn>(convert)();
    try {
      std::forward<PublishFn>(publish)(std::move(ros_msg));
      if (health) {
        health->record_tx();
      }
    } catch (const std::exception &e) {
      note_publish_fail(stats, "bus→ros", topic, e.what(), health);
    } catch (...) {
      note_publish_fail(stats, "bus→ros", topic, "unknown", health);
    }
  } catch (const BridgeDecodeError &e) {
    note_decode_fail(stats, "bus→ros", topic, e.what(), health);
  } catch (const std::exception &e) {
    note_convert_fail(stats, "bus→ros", topic, e.what(), health);
  } catch (...) {
    note_convert_fail(stats, "bus→ros", topic, "unknown", health);
  }
}
#endif

#ifdef ROBOT_BUS_HAS_ROS2
inline rmw_qos_profile_t apply_keep_last_reliability(rmw_qos_profile_t base,
                                                     const RosQos &qos) {
  base.history = RMW_QOS_POLICY_HISTORY_KEEP_LAST;
  base.depth = static_cast<size_t>(qos.depth() < 0 ? 0 : qos.depth());
  base.reliability = qos.is_best_effort() ? RMW_QOS_POLICY_RELIABILITY_BEST_EFFORT
                                          : RMW_QOS_POLICY_RELIABILITY_RELIABLE;
  base.durability = qos.is_transient_local() ? RMW_QOS_POLICY_DURABILITY_TRANSIENT_LOCAL
                                             : RMW_QOS_POLICY_DURABILITY_VOLATILE;
  return base;
}

/// ROS service / action RPC QoS (`rmw_qos_profile_services_default` + KeepLast + reliability).
inline rmw_qos_profile_t service_rmw_qos(const RosQos &qos) {
  return apply_keep_last_reliability(rmw_qos_profile_services_default, qos);
}

/// Action feedback topic QoS (`rmw_qos_profile_default` + KeepLast + reliability).
inline rmw_qos_profile_t action_feedback_rmw_qos(const RosQos &qos) {
  return apply_keep_last_reliability(rmw_qos_profile_default, qos);
}

inline rcl_action_server_options_t action_server_qos(const RosQos &qos) {
  auto opts = rcl_action_server_get_default_options();
  const auto srv = service_rmw_qos(qos);
  opts.goal_service_qos = srv;
  opts.result_service_qos = srv;
  opts.cancel_service_qos = srv;
  opts.feedback_topic_qos = action_feedback_rmw_qos(qos);
  return opts;
}

inline rcl_action_client_options_t action_client_qos(const RosQos &qos) {
  auto opts = rcl_action_client_get_default_options();
  const auto srv = service_rmw_qos(qos);
  opts.goal_service_qos = srv;
  opts.result_service_qos = srv;
  opts.cancel_service_qos = srv;
  opts.feedback_topic_qos = action_feedback_rmw_qos(qos);
  return opts;
}

/// Context for custom [`TopicMapper::attach`].
struct TopicWireContext {
  rclcpp::Node::SharedPtr ros_node;
  Node &bus_node;
  const std::string &ros_topic;
  const std::string &bus_topic;
  Direction direction;
  rclcpp::QoS qos{10};
  /// Bus KeepLast HWM; `0` leaves the Node default.
  int32_t bus_qos_depth{0};
  /// Keep ROS / bus entities alive for the bridge lifetime.
  std::vector<std::shared_ptr<void>> &keep_alive;
  std::shared_ptr<DropStats> drop_stats;
  std::shared_ptr<RouteHealth> health;

  template <typename T>
  void retain(std::shared_ptr<T> p) {
    keep_alive.push_back(std::shared_ptr<void>(std::move(p)));
  }
};

/// Context for custom [`ServiceMapper::attach`].
struct ServiceWireContext {
  rclcpp::Node::SharedPtr ros_node;
  Node &bus_node;
  const std::string &ros_service;
  const std::string &bus_service;
  Direction direction;
  double timeout_secs;
  /// Calls / goals bridged in parallel (bus clients and worker threads) on this route.
  std::size_t concurrency;
  RosQos ros_qos;
  BusQos bus_qos;
  rclcpp::CallbackGroup::SharedPtr callback_group;
  std::vector<std::shared_ptr<void>> &keep_alive;

  std::shared_ptr<RouteHealth> health;

  template <typename T>
  void retain(std::shared_ptr<T> p) {
    keep_alive.push_back(std::shared_ptr<void>(std::move(p)));
  }
};

/// Context for custom [`ActionMapper::attach`].
struct ActionWireContext {
  rclcpp::Node::SharedPtr ros_node;
  Node &bus_node;
  const std::string &ros_action;
  const std::string &bus_action;
  Direction direction;
  /// Shared deadline for server discovery and goal acceptance.
  double accept_timeout_secs;
  /// `< 0` waits until the goal finishes or the caller cancels it.
  double result_timeout_secs;
  /// Calls / goals bridged in parallel (bus clients and worker threads) on this route.
  std::size_t concurrency;
  RosQos ros_qos;
  BusQos bus_qos;
  rclcpp::CallbackGroup::SharedPtr callback_group;
  std::vector<std::shared_ptr<void>> &keep_alive;

  std::shared_ptr<RouteHealth> health;

  template <typename T>
  void retain(std::shared_ptr<T> p) {
    keep_alive.push_back(std::shared_ptr<void>(std::move(p)));
  }
};
#endif  // ROBOT_BUS_HAS_ROS2


}  // namespace robot_bus
