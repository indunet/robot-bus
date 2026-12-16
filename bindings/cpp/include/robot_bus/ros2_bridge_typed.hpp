#pragma once

/// CRTP helpers: custom mappers only implement convert methods; library wires ROS↔bus.
/// Include after `ros2_bridge.hpp` definitions of WireContext / Mapper bases.
/// Requires `ROBOT_BUS_HAS_ROS2`.

#include <robot_bus/ros2_bridge_pool.hpp>
#include <robot_bus/typed.hpp>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <future>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <thread>
#include <type_traits>
#include <unordered_map>
#include <utility>
#include <vector>

namespace robot_bus {

/// Decode a bus-side protobuf message; the library owns the bytes, mappers see messages.
template <typename P>
P bridge_decode_pb(BytesView view) {
  P msg;
  if (!msg.ParseFromArray(view.data, static_cast<int>(view.size))) {
    throw BridgeDecodeError("protobuf ParseFromArray failed");
  }
  return msg;
}

/// Topic: Derived provides `ros_to_bus` / `bus_to_ros`.
template <typename Derived, typename RosMsg, typename BusMsg = void>
class TypedTopicMapper : public TopicMapper {
 public:
  std::string bus_type_name() const override {
    if constexpr (!std::is_void_v<BusMsg>) return std::string(BusMsg::descriptor()->full_name());
    return {};
  }
  bool supports_lazy() const override { return true; }

  rclcpp::SubscriptionBase::SharedPtr create_ros2_to_bus_subscription(
      rclcpp::Node::SharedPtr ros_node, const std::string &ros_topic,
      std::shared_ptr<TopicPublisher> bus_pub, std::shared_ptr<std::mutex> mtx,
      const rclcpp::QoS &qos, std::shared_ptr<DropStats> drop_stats = {},
      std::shared_ptr<RouteHealth> health = {}) override {
    auto *self = static_cast<Derived *>(this);
    return ros_node->template create_subscription<RosMsg>(
        ros_topic, qos,
        [self, bus_pub, mtx, drop_stats, health,
         topic = ros_topic](typename RosMsg::ConstSharedPtr msg) {
          forward_ros_to_bus(
              drop_stats, topic, [self, msg]() { return self->ros_to_bus(*msg); },
              [bus_pub, mtx](const std::vector<uint8_t> &bytes) {
                std::lock_guard<std::mutex> lock(*mtx);
                bus_pub->publish(bytes);
              },
              health);
        });
  }

  void attach(TopicWireContext &ctx) override {
    if (ctx.direction == Direction::Ros2ToBus) {
      auto pub = std::make_shared<TopicPublisher>(
          ctx.bus_qos_depth > 0
          ? ctx.bus_node.create_publisher(ctx.bus_topic.c_str(), ctx.bus_qos_depth)
          : ctx.bus_node.create_publisher(ctx.bus_topic.c_str()));
      auto mtx = std::make_shared<std::mutex>();
      auto sub = create_ros2_to_bus_subscription(ctx.ros_node, ctx.ros_topic, pub, mtx, ctx.qos,
                                                 ctx.drop_stats, ctx.health);
      ctx.retain(std::move(pub));
      ctx.retain(std::move(mtx));
      ctx.retain(std::move(sub));
    } else {
      auto *self = static_cast<Derived *>(this);
      auto ros_pub = ctx.ros_node->template create_publisher<RosMsg>(ctx.ros_topic, ctx.qos);
      auto weak_pub = std::weak_ptr<rclcpp::Publisher<RosMsg>>(ros_pub);
      auto stats = ctx.drop_stats;
      auto health = ctx.health;
      auto topic = ctx.ros_topic;
      ctx.retain(std::make_shared<SubscriptionHandle>(ctx.bus_node.create_subscription(
          ctx.bus_topic.c_str(),
          [self, weak_pub, stats, health, topic](BytesView payload) {
            auto pub = weak_pub.lock();
            if (!pub) {
              return;
            }
            forward_bus_to_ros(
                stats, topic, [self, payload]() { return self->bus_to_ros(payload); },
                [pub](RosMsg msg) { pub->publish(std::move(msg)); }, health);
          },
          nullptr, ctx.bus_qos_depth)));
      ctx.retain(std::move(ros_pub));
    }
  }
};

/// Service: Derived declares `using BusReq = ...; using BusResp = ...;` (protobuf types) and
/// provides `ros_req_to_bus` / `bus_req_to_ros` / `ros_resp_to_bus` / `bus_resp_to_ros`
/// (+ optional `error_response`). The library encodes / decodes the bytes.
template <typename Derived, typename RosSrv>
class TypedServiceMapper : public ServiceMapper {
 public:
  using Request = typename RosSrv::Request;
  using Response = typename RosSrv::Response;

  void attach(ServiceWireContext &ctx) override {
    auto *self = static_cast<Derived *>(this);
    const double timeout = ctx.timeout_secs;
    auto health = ctx.health;
    if (ctx.direction == Direction::Ros2ToBus) {
      // One bus client per concurrent call: a client serialises on its socket.
      std::vector<std::shared_ptr<ServiceClient>> bus_clients;
      for (std::size_t i = 0; i < ctx.concurrency; ++i) {
        bus_clients.push_back(std::make_shared<ServiceClient>(
            ctx.bus_node.create_client(ctx.bus_service.c_str(), ctx.bus_qos.hwm())));
      }
      auto clients = std::make_shared<BridgeClientPool<ServiceClient>>(std::move(bus_clients));
      // Deferred-response callback: the reply is sent explicitly below, so a failure
      // with no `error_response` can send nothing and the ROS caller times out,
      // instead of reading a default-constructed Response as a real result.
      auto srv = ctx.ros_node->template create_service<RosSrv>(
          ctx.ros_service,
          [self, clients, timeout, health, name = ctx.ros_service](
              std::shared_ptr<rclcpp::Service<RosSrv>> service,
              std::shared_ptr<rmw_request_id_t> header, std::shared_ptr<Request> request) {
            RpcObservation call(health);
            std::optional<Response> reply;
            std::string status = "failed";
            std::string failure;
            try {
              auto req_bytes = encode_pb(self->ros_req_to_bus(*request));
              std::vector<uint8_t> resp_bytes;
              {
                const auto deadline = bridge_deadline(timeout);
                auto lease = clients->acquire(deadline);
                if (!lease) {
                  throw BridgeRpcError("timeout", "timed out waiting for a free bus client");
                }
                resp_bytes = lease->call(req_bytes, bridge_remaining_secs(deadline));
              }
              reply = self->bus_resp_to_ros(bridge_decode_pb<typename Derived::BusResp>(resp_bytes));
              call.finish();
            } catch (const std::exception &e) {
              status = rpc_failure_status(e);
              failure = e.what();
            } catch (...) {
              failure = "bus call failed";
            }
            if (!reply) {
              call.finish(status, failure, /*log=*/false);
              try {
                reply = self->error_response("bus call failed: " + failure);
              } catch (...) {
                reply.reset();
              }
              if (!health || health->should_log_warn()) {
                if (reply) {
                  RCLCPP_WARN(ros2_bridge_logger(),
                              "service %s: bus call failed: %s; replied with the mapper's "
                              "error_response",
                              name.c_str(), failure.c_str());
                } else {
                  RCLCPP_ERROR(ros2_bridge_logger(),
                               "service %s: bus call failed: %s; no reply sent, the ROS client "
                               "will time out (add error_response to the mapper to reply instead)",
                               name.c_str(), failure.c_str());
                }
              }
            }
            if (reply) service->send_response(*header, *reply);
          },
          service_rmw_qos(ctx.ros_qos), ctx.callback_group);
      ctx.retain(std::move(clients));
      ctx.retain(std::move(srv));
    } else {
      auto ros_client = ctx.ros_node->template create_client<RosSrv>(
          ctx.ros_service, service_rmw_qos(ctx.ros_qos), ctx.callback_group);
      ctx.retain(ros_client);
      ctx.retain(std::make_shared<ServiceHandle>(ctx.bus_node.create_service(
          ctx.bus_service.c_str(),
          [self, ros_client, timeout, health](BytesView body) -> std::vector<uint8_t> {
            RpcObservation call(health);
            try {
              if (!ros_client->wait_for_service(std::chrono::duration<double>(timeout)))
                throw BridgeRpcError("timeout", "timed out waiting for ROS service");
              auto req = std::make_shared<Request>(
                  self->bus_req_to_ros(bridge_decode_pb<typename Derived::BusReq>(body)));
              auto future = ros_client->async_send_request(req);
              if (future.wait_for(std::chrono::duration<double>(timeout)) != std::future_status::ready) {
                ros_client->remove_pending_request(future);
                throw BridgeRpcError("timeout", "timed out waiting for ROS response");
              }
              auto out = encode_pb(self->ros_resp_to_bus(*future.get()));
              call.finish();
              return out;
            } catch (const std::exception &e) {
              auto status = rpc_failure_status(e);
              call.finish(status, e.what());
              return bridge_rpc_error_body(status, e.what());
            } catch (...) {
              call.finish("failed", "ROS service failed");
              return bridge_rpc_error_body("failed", "ROS service failed");
            }
          },
          nullptr, ctx.bus_qos.hwm())));
    }
  }

 protected:
  /// Reply used when a ROS client's call cannot be bridged (timeout / decode / bus error).
  /// ROS services have no error channel, so default is no reply: the caller times out.
  /// Override with `Response error_response(const std::string &)` (or return
  /// `std::optional<Response>`) when the response type can express failure.
  std::optional<Response> error_response(const std::string & /*message*/) const {
    return std::nullopt;
  }
};

/// Action (Ros2ToBus + BusToRos2): Derived declares `BusGoal` / `BusFeedback` / `BusResultMsg`
/// (protobuf types) and provides the six goal/feedback/result converts.
template <typename Derived, typename RosAction>
class TypedActionMapper : public ActionMapper {
 public:
  using Goal = typename RosAction::Goal;
  using Feedback = typename RosAction::Feedback;
  using Result = typename RosAction::Result;
  using GoalHandle = rclcpp_action::ServerGoalHandle<RosAction>;

  void attach(ActionWireContext &ctx) override {
    auto *self = static_cast<Derived *>(this);
    const double accept_timeout = ctx.accept_timeout_secs;
    const double result_timeout = ctx.result_timeout_secs;
    auto health = ctx.health;
    if (ctx.direction == Direction::Ros2ToBus) {
      std::vector<std::shared_ptr<ActionClient>> bus_clients;
      for (std::size_t i = 0; i < ctx.concurrency; ++i) {
        bus_clients.push_back(std::make_shared<ActionClient>(
            ctx.bus_node.create_action_client(ctx.bus_action.c_str(), ctx.bus_qos.hwm())));
      }
      auto clients = std::make_shared<BridgeClientPool<ActionClient>>(std::move(bus_clients));

      auto live = std::make_shared<std::mutex>();
      auto bus_goals = std::make_shared<
          std::unordered_map<const void *, std::shared_ptr<ActionGoalHandle>>>();

      auto handle_goal = [](const rclcpp_action::GoalUUID &, std::shared_ptr<const Goal>) {
        return rclcpp_action::GoalResponse::ACCEPT_AND_EXECUTE;
      };
      auto handle_cancel = [live, bus_goals](const std::shared_ptr<GoalHandle> gh) {
        std::lock_guard<std::mutex> lock(*live);
        auto it = bus_goals->find(gh.get());
        if (it != bus_goals->end() && it->second) {
          try {
            it->second->cancel();
          } catch (...) {
          }
        }
        return rclcpp_action::CancelResponse::ACCEPT;
      };
      // Goals run on a bounded pool; jobs own the mapper through `owner`, so a goal that is
      // still running when the bridge is torn down never touches a freed mapper.
      auto owner = std::static_pointer_cast<Derived>(this->shared_from_this());
      auto pool = std::make_shared<BridgeWorkerPool>(ctx.concurrency, 64);
      std::weak_ptr<BridgeWorkerPool> weak_pool = pool;
      auto handle_accepted = [owner, weak_pool, clients, accept_timeout, result_timeout, live,
                              bus_goals, health](const std::shared_ptr<GoalHandle> goal_handle) {
        auto submit = [owner, clients, accept_timeout, result_timeout, live, bus_goals, goal_handle,
                       health]() {
          RpcObservation call(health);
          const auto goal = goal_handle->get_goal();
          try {
            auto goal_bytes = encode_pb(owner->ros_goal_to_bus(*goal));
            auto handle = std::make_shared<ActionGoalHandle>([&]() {
              const auto deadline = bridge_deadline(accept_timeout);
              auto lease = clients->acquire(deadline);
              if (!lease) {
                throw BridgeRpcError("timeout", "timed out waiting for a free bus client");
              }
              // send_goal's timeout cancels the bus goal. Negative means no limit.
              // wait_result uses the same value so this thread unblocks with it;
              // the two clocks overlap, they are not applied one after the other.
              return lease->send_goal(
                  goal_bytes,
                  [owner, goal_handle](const ActionMessage &message) {
                    if (message.kind != "FEEDBACK") {
                      return;
                    }
                    try {
                      auto feedback = std::make_shared<Feedback>(
                          owner->bus_feedback_to_ros(
                              bridge_decode_pb<typename Derived::BusFeedback>(message.body)));
                      goal_handle->publish_feedback(feedback);
                    } catch (...) {
                    }
                  },
                  nullptr, result_timeout);
            }());
            {
              std::lock_guard<std::mutex> lock(*live);
              (*bus_goals)[goal_handle.get()] = handle;
            }
            if (goal_handle->is_canceling()) handle->cancel();
            auto result_msg = handle->wait_result(result_timeout);
            if (result_msg.kind != "RESULT") {
              if (goal_handle->is_canceling()) {
                call.finish("cancelled");
                goal_handle->canceled(std::make_shared<Result>());
              } else {
                call.finish("failed", "missing bus action result");
                goal_handle->abort(std::make_shared<Result>());
              }
            } else {
              auto result = std::make_shared<Result>(owner->bus_result_to_ros(
                  bridge_decode_pb<typename Derived::BusResultMsg>(result_msg.body)));
              if (goal_handle->is_canceling()) {
                call.finish("cancelled");
                goal_handle->canceled(result);
              } else {
                call.finish();
                goal_handle->succeed(result);
              }
            }
          } catch (const std::exception &e) {
            auto status = rpc_failure_status(e);
            call.finish(status, e.what());
            // rclcpp permits canceled() only after a ROS cancellation request.
            if (goal_handle->is_canceling()) {
              goal_handle->canceled(std::make_shared<Result>());
            } else {
              goal_handle->abort(std::make_shared<Result>());
            }
          } catch (...) {
            call.finish("failed", "bus action failed");
            if (goal_handle->is_canceling()) {
              goal_handle->canceled(std::make_shared<Result>());
            } else {
              goal_handle->abort(std::make_shared<Result>());
            }
          }
          std::lock_guard<std::mutex> lock(*live);
          bus_goals->erase(goal_handle.get());
        };
        auto locked = weak_pool.lock();
        if (!locked || !locked->try_submit(submit)) {
          RpcObservation rejected(health);
          rejected.finish("failed", "bridge action queue full or stopped");
          try {
            goal_handle->abort(std::make_shared<Result>());
          } catch (...) {
          }
        }
      };

      auto server = rclcpp_action::create_server<RosAction>(
          ctx.ros_node, ctx.ros_action, handle_goal, handle_cancel, handle_accepted,
          action_server_qos(ctx.ros_qos), ctx.callback_group);
      ctx.retain(std::move(clients));
      ctx.retain(std::move(server));
      ctx.retain(std::move(pool));
    } else {
      auto ros_client = rclcpp_action::create_client<RosAction>(
          ctx.ros_node, ctx.ros_action, ctx.callback_group, action_client_qos(ctx.ros_qos));
      auto mtx = std::make_shared<std::mutex>();
      ctx.retain(ros_client);
      ctx.retain(mtx);
      ctx.retain(std::make_shared<ActionServerHandle>(ctx.bus_node.create_action_server(
          ctx.bus_action.c_str(),
          [self, ros_client, mtx, accept_timeout, result_timeout, health](
              BytesView body, const ActionGoalContext &actx) -> std::vector<uint8_t> {
            RpcObservation call(health);
            using GoalPtr = typename rclcpp_action::ClientGoalHandle<RosAction>::SharedPtr;
            GoalPtr goal_handle;
            bool cancel_sent = false;
            try {
              auto goal = self->bus_goal_to_ros(bridge_decode_pb<typename Derived::BusGoal>(body));
              // One deadline for the server and for acceptance. The result wait
              // starts afterwards and is unlimited when result_timeout < 0.
              const auto accept_deadline = bridge_deadline(accept_timeout);
              auto accept_left = [&](const char *what) {
                const auto now = std::chrono::steady_clock::now();
                if (now >= accept_deadline) throw BridgeRpcError("timeout", what);
                return std::chrono::duration<double>(accept_deadline - now);
              };
              constexpr auto kCancelSlice = std::chrono::duration_cast<std::chrono::steady_clock::duration>(
                  std::chrono::milliseconds(20));
              auto check_cancel = [&] {
                if (actx.cancel_requested())
                  throw BridgeRpcError("cancelled", "cancelled before ROS goal acceptance");
              };
              do {
                check_cancel();
              } while (!ros_client->wait_for_action_server(std::min(
                  std::chrono::duration<double>(kCancelSlice),
                  accept_left("timed out waiting for ROS action server"))));
              typename rclcpp_action::Client<RosAction>::SendGoalOptions opts;
              // The second side to arrive (acceptance or abandonment) owns cancellation.
              auto responded_or_abandoned = std::make_shared<std::atomic<bool>>(false);
              auto cancel_late = [weak = std::weak_ptr(ros_client)](const GoalPtr &handle) {
                if (auto client = weak.lock(); client && handle) {
                  try { client->async_cancel_goal(handle); } catch (...) {}
                }
              };
              opts.goal_response_callback = [responded_or_abandoned, cancel_late](GoalPtr handle) {
                if (responded_or_abandoned->exchange(true)) cancel_late(handle);
              };
              opts.feedback_callback =
                  [self, actx, health](typename rclcpp_action::ClientGoalHandle<RosAction>::SharedPtr,
                               const std::shared_ptr<const Feedback> feedback) {
                    try { actx.publish_feedback(encode_pb(self->ros_feedback_to_bus(*feedback))); }
                    catch (...) { if (health) health->record_convert_fail(); }
                  };
              std::shared_future<GoalPtr> goal_future;
              {
                std::lock_guard<std::mutex> lock(*mtx);
                check_cancel();
                accept_left("timed out before sending ROS action goal");
                goal_future = ros_client->async_send_goal(goal, opts);
              }
              try {
                while (goal_future.wait_for(std::min(std::chrono::duration<double>(kCancelSlice),
                           accept_left("timed out waiting for ROS goal acceptance"))) !=
                       std::future_status::ready) {
                  check_cancel();
                }
              } catch (...) {
                if (responded_or_abandoned->exchange(true)) cancel_late(goal_future.get());
                throw;
              }
              goal_handle = goal_future.get();
              if (!goal_handle) throw BridgeRpcError("rejected", "ROS action rejected goal");
              auto result_future = ros_client->async_get_result(goal_handle);
              const bool result_limited = result_timeout >= 0.0;
              const auto result_deadline = result_limited ? bridge_deadline(result_timeout)
                                                          : std::chrono::steady_clock::time_point::max();
              for (;;) {
                const auto now = std::chrono::steady_clock::now();
                if (result_limited && now >= result_deadline)
                  throw BridgeRpcError("timeout", "timed out waiting for ROS action result");
                const auto slice =
                    result_limited ? std::min(kCancelSlice, result_deadline - now) : kCancelSlice;
                if (result_future.wait_for(slice) == std::future_status::ready) break;
                if (actx.cancel_requested() && !cancel_sent) {
                  ros_client->async_cancel_goal(goal_handle);
                  cancel_sent = true;
                }
              }
              auto wrapped = result_future.get();
              switch (wrapped.code) {
                case rclcpp_action::ResultCode::SUCCEEDED: break;
                case rclcpp_action::ResultCode::CANCELED:
                  throw BridgeRpcError("cancelled", "ROS action cancelled");
                case rclcpp_action::ResultCode::ABORTED:
                  throw BridgeRpcError("aborted", "ROS action aborted");
                default: throw BridgeRpcError("failed", "unknown ROS action result status");
              }
              if (!wrapped.result) throw BridgeRpcError("failed", "missing ROS action result");
              auto out = encode_pb(self->ros_result_to_bus(*wrapped.result));
              call.finish();
              return out;
            } catch (const std::exception &e) {
              auto status = rpc_failure_status(e);
              if (status == "timeout" && goal_handle && !cancel_sent) {
                try { ros_client->async_cancel_goal(goal_handle); } catch (...) {}
              }
              call.finish(status, e.what());
              return bridge_rpc_error_body(status, e.what());
            } catch (...) {
              call.finish("failed", "ROS action failed");
              return bridge_rpc_error_body("failed", "ROS action failed");
            }
          },
          nullptr, ctx.bus_qos.hwm())));
    }
  }
};

}  // namespace robot_bus
