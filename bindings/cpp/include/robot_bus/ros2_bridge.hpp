#pragma once

#include <robot_bus/ros2_bridge_builder.hpp>
#include <robot_bus/ros2_bridge_topic_mappers.hpp>

namespace robot_bus {

/// In-process rclcpp ↔ robot-bus bridge (`robot_bus_ros2_bridge` / `ROBOT_BUS_HAS_ROS2`).
class Ros2Bridge {
 public:
  static Ros2BridgeBuilder New(std::string name) {
    return Ros2BridgeBuilder(std::move(name));
  }

#ifdef ROBOT_BUS_HAS_ROS2
  ~Ros2Bridge();
  Ros2Bridge(const Ros2Bridge &) = delete;
  Ros2Bridge &operator=(const Ros2Bridge &) = delete;
  Ros2Bridge(Ros2Bridge &&) noexcept;
  Ros2Bridge &operator=(Ros2Bridge &&) noexcept;

  /// Spin until `stop()` is called or an error is thrown.
  void spin();
  /// Spin until SIGINT / SIGTERM, ROS shutdown, `stop()` or an error; then return so the
  /// destructor can release everything.
  void run();
  /// Make `spin()` / `run()` return (thread-safe).
  void stop();
  /// Wait up to `timeout_secs` for bridge work. Negative means one short slice.
  void spin_once(double timeout_secs = 0.01);
  /// True when this bridge currently holds a ROS subscription for `bus_topic`.
  bool has_ros_subscription(const std::string &bus_topic) const;
  /// Cumulative topic samples dropped on convert / decode / publish.
  DropStatsSnapshot drop_stats() const;

 private:
  friend class Ros2BridgeBuilder;
  struct Impl;
  explicit Ros2Bridge(std::unique_ptr<Impl> impl);
  std::unique_ptr<Impl> impl_;
#else
  Ros2Bridge() = delete;
#endif
};

#ifndef ROBOT_BUS_HAS_ROS2
inline Ros2Bridge Ros2BridgeBuilder::build() && {
  (void)state_;
  throw Error(kRos2BridgeUnavailable);
}
#endif

}  // namespace robot_bus
