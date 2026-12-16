#pragma once

#include <robot_bus/ros2_bridge_mappers.hpp>
#include <robot_bus/ros2_bridge/mappers/convert.hpp>
#include <robot_bus/geometry_msgs/msg/v1/covariance.pb.h>
#include <robot_bus/ros2_bridge/mappers/geometry_msgs/twist.hpp>

#if defined(ROBOT_BUS_HAS_ROS2)
#include <geometry_msgs/msg/twist_with_covariance.hpp>
#include <robot_bus/ros2_bridge_typed.hpp>
#endif

namespace robot_bus {
namespace ros2_bridge_mappers {
namespace geometry_msgs {

#if defined(ROBOT_BUS_HAS_ROS2)
inline ::geometry_msgs::msg::v1::TwistWithCovariance twist_with_covariance_to_bus(const ::geometry_msgs::msg::TwistWithCovariance &msg) {
  ::geometry_msgs::msg::v1::TwistWithCovariance bus;
  *bus.mutable_twist() = ::robot_bus::ros2_bridge_mappers::geometry_msgs::twist_to_bus(msg.twist);
  for (auto x : msg.covariance) {
    bus.add_covariance(x);
  }
  return bus;
}

inline ::geometry_msgs::msg::TwistWithCovariance twist_with_covariance_to_ros(const ::geometry_msgs::msg::v1::TwistWithCovariance &bus) {
  ::geometry_msgs::msg::TwistWithCovariance out;
  out.twist = ::robot_bus::ros2_bridge_mappers::geometry_msgs::twist_to_ros(bus.twist());
  ::robot_bus::ros2_bridge_mappers::check_len("geometry_msgs/TwistWithCovariance.covariance", static_cast<std::size_t>(bus.covariance().size()), 36);
  ::robot_bus::ros2_bridge_mappers::copy_seq(out.covariance, bus.covariance());
  return out;
}
#endif

}  // namespace geometry_msgs
}  // namespace ros2_bridge_mappers

#if defined(ROBOT_BUS_HAS_ROS2)
class GeometryMsgsTwistWithCovarianceMapper
    : public TypedTopicMapper<GeometryMsgsTwistWithCovarianceMapper, ::geometry_msgs::msg::TwistWithCovariance, ::geometry_msgs::msg::v1::TwistWithCovariance> {
 public:
  std::vector<uint8_t> ros_to_bus(const ::geometry_msgs::msg::TwistWithCovariance &msg) const {
    auto bus = ros2_bridge_mappers::geometry_msgs::twist_with_covariance_to_bus(msg);
    return encode_pb(bus);
  }

  ::geometry_msgs::msg::TwistWithCovariance bus_to_ros(BytesView payload) const {
    ::geometry_msgs::msg::v1::TwistWithCovariance bus;
    bus.ParseFromArray(payload.data, static_cast<int>(payload.size));
    return ros2_bridge_mappers::geometry_msgs::twist_with_covariance_to_ros(bus);
  }
};
#else
struct GeometryMsgsTwistWithCovarianceMapper : TopicMapper {};
#endif

}  // namespace robot_bus
