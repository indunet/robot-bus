// A slow bus→ROS service call must not stall ROS→bus topic forwarding.
//
// The bridge runs bus→ROS service handlers on a dedicated RPC bus node, so a handler
// blocked on a slow ROS server (1.5 s here) leaves the topic node free to keep
// forwarding. Needs a sourced ROS 2 (not part of the stub-only CI build).
#include <robot_bus/ros2_bridge.hpp>

#include <rclcpp/rclcpp.hpp>
#include <std_msgs/msg/string.hpp>
#include <std_srvs/srv/trigger.hpp>

#include "harness.hpp"

#include <atomic>
#include <chrono>
#include <memory>
#include <string>
#include <thread>
#include <unistd.h>

static int check_rpc_isolation(robot_bus::test::TestBus &bus) {
  using namespace robot_bus::test;
  using namespace std::chrono_literals;

  const auto ros_qos = robot_bus::RosQos::ros_default();
  const auto bus_qos = robot_bus::BusQos::stream();
  const std::string pid = std::to_string(::getpid());
  const std::string ros_topic = "/cpp_iso_topic_" + pid;
  const std::string bus_topic = "cpp_iso_topic_bus_" + pid;
  const std::string ros_srv = "/cpp_iso_slow_" + pid;
  const std::string bus_srv = "cpp_iso_slow_bus_" + pid;

  auto bridge = robot_bus::Ros2Bridge::New("cpp_rpc_isolation")
                    .bus_discover("http://" + bus.api_listen, 10.0)
                    .from_ros(ros_topic, ros_qos)
                    .to_bus(bus_topic, bus_qos)
                    .mapper(robot_bus::StdMsgsStringMapper{})
                    .add()
                    .service()
                    .from_bus(bus_srv, bus_qos)
                    .to_ros(ros_srv, ros_qos)
                    .mapper(robot_bus::TriggerServiceMapper{})
                    .timeout(10.0)
                    .add()
                    .build();

  // Slow ROS-side Trigger server on its own executor thread.
  auto server_node = std::make_shared<rclcpp::Node>("cpp_iso_server_" + pid);
  auto server = server_node->create_service<std_srvs::srv::Trigger>(
      ros_srv, [](const std::shared_ptr<std_srvs::srv::Trigger::Request>,
                  std::shared_ptr<std_srvs::srv::Trigger::Response> res) {
        std::this_thread::sleep_for(1500ms);
        res->success = true;
      });
  rclcpp::executors::MultiThreadedExecutor server_exec;
  server_exec.add_node(server_node);
  std::thread server_thread([&] { server_exec.spin(); });

  std::atomic<bool> stop{false};
  std::thread bridge_thread([&] {
    while (!stop.load()) bridge.spin_once(0.01);
  });

  auto pub_node = std::make_shared<rclcpp::Node>("cpp_iso_pub_" + pid);
  auto pub = pub_node->create_publisher<std_msgs::msg::String>(ros_topic, 10);

  auto sub_node = bus.make_node("cpp_iso_sub");
  std::atomic<int> received{0};
  auto sub = sub_node.create_subscription(bus_topic.c_str(),
                                          [&](robot_bus::BytesView) { received.fetch_add(1); });

  std::atomic<bool> call_done{false};
  std::atomic<bool> call_ok{false};
  std::thread caller([&] {
    auto caller_node = bus.make_node("cpp_iso_caller");
    auto client = caller_node.create_client(bus_srv.c_str());
    try {
      client.call(robot_bus::BytesView(nullptr, 0), 8.0);
      call_ok = true;
    } catch (const std::exception &e) {
      std::fprintf(stderr, "slow call failed: %s\n", e.what());
    }
    call_done = true;
  });

  // Keep publishing; wait until the slow call is in flight, then count what arrives.
  std_msgs::msg::String msg;
  msg.data = "tick";
  const auto start = std::chrono::steady_clock::now();
  int during_call = -1;
  int at_start = -1;
  while (!call_done.load() && std::chrono::steady_clock::now() - start < 10s) {
    pub->publish(msg);
    sub_node.spin_once(0.02);
    const auto elapsed = std::chrono::steady_clock::now() - start;
    if (at_start < 0 && elapsed >= 300ms) at_start = received.load();
    if (at_start >= 0 && during_call < 0 && elapsed >= 1200ms && !call_done.load()) {
      during_call = received.load() - at_start;
    }
    std::this_thread::sleep_for(20ms);
  }
  caller.join();
  stop = true;
  bridge_thread.join();
  server_exec.cancel();
  server_thread.join();

  ROBOT_BUS_CHECK(call_ok.load());
  std::cout << "topic samples forwarded during slow bus->ROS call: " << during_call << "\n";
  ROBOT_BUS_CHECK(during_call >= 10);
  return 0;
}

int main() {
  rclcpp::init(0, nullptr);
  auto bus = robot_bus::test::TestBus::start();
  // Destroy the bridge and peer nodes while their broker and shared ROS context are live.
  const auto result = check_rpc_isolation(bus);
  bus.stop();
  rclcpp::shutdown();
  if (result == 0) std::cout << "ROS bridge RPC isolation passed\n";
  return result;
}
