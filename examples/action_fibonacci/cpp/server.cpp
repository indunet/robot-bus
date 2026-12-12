// Action server for /examples/fibonacci.
#include <robot_bus/node.hpp>
#include <robot_bus/typed.hpp>
#include <robot_bus/example_interfaces/action/v1/fibonacci.pb.h>

#include <iostream>
#include <string>
#include <utility>
#include <vector>

int main() {
  robot_bus::Node node("examples_fibonacci_server");
  auto act = robot_bus::create_action_server<
      example_interfaces::action::v1::FibonacciGoal,
      example_interfaces::action::v1::FibonacciFeedback,
      example_interfaces::action::v1::FibonacciResult>(
      node, "/examples/fibonacci",
      [](const example_interfaces::action::v1::FibonacciGoal &goal,
         const robot_bus::TypedActionGoalContext<example_interfaces::action::v1::FibonacciFeedback>
             &ctx) {
        const int order = goal.order() < 0 ? 0 : goal.order();
        example_interfaces::action::v1::FibonacciFeedback feedback;
        example_interfaces::action::v1::FibonacciResult result;
        for (int i = 0; i < order; ++i) {
          if (ctx.cancel_requested()) {
            break;
          }
          const int32_t value =
              i < 2 ? i : feedback.sequence(i - 1) + feedback.sequence(i - 2);
          feedback.add_sequence(value);
          result.add_sequence(value);
          ctx.publish_feedback(feedback);
        }
        return result;
      });
  (void)act;
  std::cout << "serving /examples/fibonacci (Ctrl+C to stop)\n";
  node.start();
  node.spin();
  return 0;
}
