#include <robot_bus/ros2_bridge_health.hpp>
#include <cassert>
#include <iostream>
#include <stdexcept>

void enable_at(const std::shared_ptr<robot_bus::RouteHealth> &health, uint64_t enabled_at,
               uint64_t now) {
  health->now_override_ms = enabled_at;
  health->set_enabled(false);
  health->set_enabled(true);
  health->now_override_ms = now;
}

int main() {
  using namespace robot_bus;
  auto health = std::make_shared<RouteHealth>();
  const uint64_t grace = health->idle_after_ms.load();
  assert(grace == static_cast<uint64_t>(kIdleGraceSecs * 1000.0));
  enable_at(health, 2000, 2000 + grace);
  assert(health->take_idle_event(true));
  assert(!health->take_idle_event(true));
  health->record_rx();
  assert(!health->is_idle(true));
  health->now_override_ms = 2000 + grace + grace;
  assert(health->take_idle_event(true));
  assert(!health->take_idle_event(true));
  health->record_rx();
  health->last_rx_ms = 1;
  health->now_override_ms = 2000 + grace + grace + 1;
  assert(!health->is_idle(true));
  assert(!health->is_idle(false));
  health->latched = true;
  health->now_override_ms = 2000 + grace + grace + grace;
  assert(!health->is_idle(true));

  health->latched = false;
  health->now_override_ms = 80000;
  health->last_rx_mono_ms = 1;
  health->last_rx_ms = 1;
  health->set_enabled(false);
  health->set_enabled(true);
  assert(!health->is_idle(true));
  health->now_override_ms = 80000 + grace;
  assert(health->is_idle(true));
  health->set_idle_after_ms(0);
  assert(!health->is_idle(true));
  assert(idle_duration_label(15000) == "15s");
  assert(idle_duration_label(500) == "500ms");

  for (auto status : {"succeeded", "timeout", "rejected", "aborted", "cancelled"}) {
    RpcObservation call(health);
    call.finish(status, "test outcome");
  }
  auto stats = health->rpc_snapshot();
  assert(stats.calls == 5 && stats.failures == 3 && stats.timeouts == 1);
  assert(stats.rejected == 1 && stats.cancelled == 1);
  assert(stats.last_status == "cancelled" && stats.last_error == "test outcome");
  assert(health->tx == 1);

  const auto body = bridge_rpc_error_body("aborted", "stopped");
  assert(std::string(body.begin(), body.end()) == std::string("ACTION_ABORTED\0stopped", 22));
  const auto cancelled = bridge_rpc_error_body("cancelled", "motion");
  assert(std::string(cancelled.begin(), cancelled.end()) == std::string("CANCELLED\0motion", 16));
  BridgeRpcError cancelled_err("cancelled", "wait_result: cancelled 'motion'");
  assert(rpc_failure_status(cancelled_err) == "cancelled");
  assert(rpc_failure_status(std::runtime_error("wait_result: cancelled 'motion'")) == "cancelled");
  std::cout << "ROS bridge diagnostics passed\n";
}
