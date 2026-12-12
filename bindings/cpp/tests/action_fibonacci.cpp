// Built-in Fibonacci action client round-trip.
#include "harness.hpp"

#include <robot_bus/example_interfaces/action/v1/fibonacci.pb.h>
#include <robot_bus/typed.hpp>

#include <iostream>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

int main() {
  using namespace robot_bus::test;
  static_assert(!std::is_copy_constructible_v<robot_bus::ActionGoalHandle>);
  static_assert(!std::is_copy_assignable_v<robot_bus::ActionGoalHandle>);
  static_assert(std::is_move_constructible_v<robot_bus::ActionGoalHandle>);
  static_assert(std::is_move_assignable_v<robot_bus::ActionGoalHandle>);

  auto bus = TestBus::start();
  auto server = bus.make_node("act_server");
  auto client_node = bus.make_node("act_client");

  using namespace example_interfaces::action::v1;
  auto act = robot_bus::create_action_server<FibonacciGoal, FibonacciFeedback, FibonacciResult>(
      server, "fibonacci",
      [](const FibonacciGoal &goal, const robot_bus::TypedActionGoalContext<FibonacciFeedback> &ctx) {
        FibonacciFeedback feedback;
        FibonacciResult result;
        for (int i = 0; i < goal.order() && !ctx.cancel_requested(); ++i) {
          const auto value = i < 2 ? i : result.sequence(i - 1) + result.sequence(i - 2);
          result.add_sequence(value);
          feedback.add_sequence(value);
          ctx.publish_feedback(feedback);
        }
        return result;
      });

  server.start();
  sleep_ms(150);

  auto client = client_node.create_action_client("fibonacci");
  example_interfaces::action::v1::FibonacciGoal goal;
  goal.set_order(5);
  std::string goal_bytes;
  ROBOT_BUS_CHECK(goal.SerializeToString(&goal_bytes));

  std::vector<robot_bus::ActionMessage> feedback_messages;
  auto original_handle = client.send_goal(
      goal_bytes,
      [&](const robot_bus::ActionMessage &message) { feedback_messages.push_back(message); },
      "cpp-fibonacci-goal", 10.0);
  auto handle = std::move(original_handle);

  ROBOT_BUS_CHECK(handle.goal_id() == "cpp-fibonacci-goal");
  ROBOT_BUS_CHECK(handle.action_name() == "fibonacci");
  auto result_message = handle.wait_result(10.0);

  ROBOT_BUS_CHECK(feedback_messages.size() == 5);
  ROBOT_BUS_CHECK(feedback_messages[0].kind == "FEEDBACK");
  ROBOT_BUS_CHECK(feedback_messages[0].goal_id == "cpp-fibonacci-goal");
  ROBOT_BUS_CHECK(result_message.kind == "RESULT");
  ROBOT_BUS_CHECK(result_message.goal_id == "cpp-fibonacci-goal");

  example_interfaces::action::v1::FibonacciFeedback feedback;
  ROBOT_BUS_CHECK(feedback.ParseFromArray(feedback_messages[3].body.data(),
                                          static_cast<int>(feedback_messages[3].body.size())));
  ROBOT_BUS_CHECK(feedback.sequence_size() == 4);
  ROBOT_BUS_CHECK(feedback.sequence(0) == 0);
  ROBOT_BUS_CHECK(feedback.sequence(3) == 2);

  example_interfaces::action::v1::FibonacciResult result;
  ROBOT_BUS_CHECK(result.ParseFromArray(result_message.body.data(),
                                        static_cast<int>(result_message.body.size())));
  ROBOT_BUS_CHECK(result.sequence_size() == 5);
  ROBOT_BUS_CHECK(result.sequence(4) == 3);

  server.shutdown();
  server.wait();
  bus.stop();
  (void)act;
  std::cout << "ok: action_fibonacci\n";
  return 0;
}
