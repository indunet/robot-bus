#include "harness.hpp"

#include <atomic>
#include <chrono>
#include <future>
#include <string>
#include <thread>
#include <utility>
#include <vector>

namespace {

std::string bytes_to_string(const std::vector<uint8_t> &body) {
  return std::string(reinterpret_cast<const char *>(body.data()), body.size());
}

std::string bytes_to_string(robot_bus::BytesView payload) {
  return std::string(reinterpret_cast<const char *>(payload.data), payload.size);
}

}  // namespace

int main() {
  using namespace robot_bus;
  using namespace robot_bus::test;

  Context ctx;
  RobotBusBrokerOptions opts = ephemeral_tcp_opts(0, 1);  // keep inproc (+ ipc)
  Broker broker(ctx, opts);
  std::this_thread::sleep_for(std::chrono::milliseconds(150));

  {
    std::atomic<int> hits{0};
    auto sub = Node::inproc_with_context(ctx, "inproc-sub");
    auto sub_h = sub.create_subscription("/inproc/demo", [&](BytesView payload) {
      ROBOT_BUS_CHECK(bytes_to_string(payload) == "hello-inproc");
      hits.fetch_add(1);
    });
    sub.start();
    std::this_thread::sleep_for(std::chrono::milliseconds(100));

    auto pub = Node::inproc_with_context(ctx, "inproc-pub");
    auto topic = pub.create_publisher("/inproc/demo");
    const char *msg = "hello-inproc";
    topic.publish(BytesView(reinterpret_cast<const uint8_t *>(msg), 12));

    auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(3);
    while (hits.load() < 1 && std::chrono::steady_clock::now() < deadline) {
      std::this_thread::sleep_for(std::chrono::milliseconds(20));
    }
    ROBOT_BUS_CHECK(hits.load() >= 1);

    sub.stop();
    (void)sub_h;
  }

  {
    auto server = Node::inproc_with_context(ctx, "inproc-action-server");
    auto act = server.create_action_server(
        "/inproc/action", [](BytesView body, const ActionGoalContext &ctx) {
          const std::string payload = bytes_to_string(body);
          if (payload == "fail") throw std::runtime_error("handler failure");
          if (payload == "cancel") {
            ctx.publish_feedback(ctx.goal_id());
            const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
            while (!ctx.cancel_requested() && std::chrono::steady_clock::now() < deadline) {
              std::this_thread::sleep_for(std::chrono::milliseconds(5));
            }
            return std::vector<uint8_t>{static_cast<uint8_t>(ctx.cancel_requested())};
          }
          const std::string fb = "step:" + payload;
          const std::string res = "done:" + payload;
          ctx.publish_feedback(fb);
          return std::vector<uint8_t>(res.begin(), res.end());
        });
    server.start();
    std::this_thread::sleep_for(std::chrono::milliseconds(100));

    auto client_node = Node::inproc_with_context(ctx, "inproc-action-client");
    auto client = client_node.create_action_client("/inproc/action");
    std::vector<std::string> feedback;
    const std::string goal_body = "move";
    auto handle = client.send_goal(
        goal_body,
        [&](const ActionMessage &message) { feedback.push_back(bytes_to_string(message.body)); },
        nullptr, 3.0);

    ROBOT_BUS_CHECK(handle.action_name() == "/inproc/action");
    ROBOT_BUS_CHECK(!handle.goal_id().empty());
    auto result_message = handle.wait_result(3.0);
    ROBOT_BUS_CHECK(result_message.kind == "RESULT");
    ROBOT_BUS_CHECK(bytes_to_string(result_message.body) == "done:move");
    ROBOT_BUS_CHECK(feedback.size() == 1);
    ROBOT_BUS_CHECK(feedback[0] == "step:move");

    std::promise<std::string> started;
    auto first = started.get_future();
    auto cancel_goal = client.send_goal(
        std::string("cancel"),
        [&](const ActionMessage &message) { started.set_value(bytes_to_string(message.body)); },
        "cpp-cancel", 3.0);
    ROBOT_BUS_CHECK(first.wait_for(std::chrono::seconds(2)) == std::future_status::ready);
    ROBOT_BUS_CHECK(first.get() == "cpp-cancel");
    cancel_goal.cancel();
    ROBOT_BUS_CHECK(cancel_goal.wait_result(3.0).body == std::vector<uint8_t>{1});

    auto failed = client.send_goal(std::string("fail"), {}, nullptr, 3.0);
    bool aborted = false;
    try {
      (void)failed.wait_result(3.0);
    } catch (const std::exception &e) {
      aborted = std::string(e.what()).find("handler failed") != std::string::npos;
    }
    ROBOT_BUS_CHECK(aborted);

    server.shutdown();
    server.wait();
    (void)act;
  }

  broker.stop();
  return 0;
}
