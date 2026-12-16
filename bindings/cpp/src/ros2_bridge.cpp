#include "ros2_bridge_internal.hpp"
#include "demand_tracker.hpp"

#include <robot_bus/robot_bus_interfaces/msg/v1/console_status.pb.h>

#include <rclcpp/rclcpp.hpp>
#include <rclcpp_action/rclcpp_action.hpp>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <random>
#include <cstdio>
#include <csignal>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <map>
#include <set>
#include <thread>
#include <tuple>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

namespace robot_bus {
using ros2_bridge_detail::ConsoleRoute;
using ros2_bridge_detail::LazyTopic;
using ros2_bridge_detail::action_type_name;
using ros2_bridge_detail::log_route_table;
using ros2_bridge_detail::make_bus_node;
using ros2_bridge_detail::make_topic_console_route;
using ros2_bridge_detail::service_type_name;
using ros2_bridge_detail::should_enable_ros_subscription;
using ros2_bridge_detail::wire_action;
using ros2_bridge_detail::wire_service;
using ros2_bridge_detail::wire_topic;

void TopicMapper::attach(TopicWireContext &ctx) {
  (void)ctx;
  throw Error("custom TopicMapper must override attach()");
}

rclcpp::SubscriptionBase::SharedPtr TopicMapper::create_ros2_to_bus_subscription(
    rclcpp::Node::SharedPtr, const std::string &, std::shared_ptr<TopicPublisher>,
    std::shared_ptr<std::mutex>, const rclcpp::QoS &, std::shared_ptr<DropStats>,
    std::shared_ptr<RouteHealth>) {
  throw Error("custom TopicMapper does not support .lazy()");
}

void ServiceMapper::attach(ServiceWireContext &ctx) {
  (void)ctx;
  throw Error(std::string("custom ServiceMapper must override attach(); type=") + type_name());
}

void ActionMapper::attach(ActionWireContext &ctx) {
  (void)ctx;
  throw Error(std::string("custom ActionMapper must override attach(); type=") + type_name());
}

namespace {
std::atomic<bool> g_signal_stop{false};
void ros2_bridge_on_signal(int) { g_signal_stop.store(true); }

constexpr auto kSpinSlice = std::chrono::milliseconds(10);
}  // namespace

struct Ros2Bridge::Impl {
  /// Declared first so it is destroyed last: an owned context is shut down only after every
  /// node and entity below is gone.
  struct ContextGuard {
    bool owns = false;
    ~ContextGuard() {
      if (owns && rclcpp::ok()) {
        rclcpp::shutdown();
      }
    }
  } context_guard;
  /// Topic forwarding, lazy demand and console traffic.
  Node bus_node;
  /// Bridged service / action calls. Handlers there may block for seconds, so they get
  /// their own node and thread and never stall topic forwarding on `bus_node`.
  Node rpc_node;
  rclcpp::Node::SharedPtr ros_node;
  rclcpp::executors::MultiThreadedExecutor::SharedPtr executor;
  rclcpp::CallbackGroup::SharedPtr callback_group;
  std::vector<rclcpp::SubscriptionBase::SharedPtr> ros_subs;
  std::vector<rclcpp::PublisherBase::SharedPtr> ros_pubs;
  std::vector<rclcpp::ServiceBase::SharedPtr> ros_srvs;
  std::vector<rclcpp::ClientBase::SharedPtr> ros_clients;
  std::vector<std::shared_ptr<rclcpp_action::ServerBase>> ros_actions;
  std::vector<std::shared_ptr<rclcpp_action::ClientBase>> ros_action_clients;
  std::vector<std::shared_ptr<TopicPublisher>> bus_pubs;
  std::vector<std::shared_ptr<std::mutex>> bus_pub_mutexes;
  std::vector<std::shared_ptr<ServiceClient>> bus_clients;
  std::vector<std::shared_ptr<ActionClient>> bus_action_clients;
  /// Custom mapper entities (`TopicMapper::attach` / service / action).
  std::vector<std::shared_ptr<void>> keep_alive;
  std::vector<LazyTopic> lazy_routes;
  std::unordered_set<std::string> eager_bus_topics;
  DemandTracker demand;
  std::optional<std::chrono::steady_clock::time_point> first_spin;
  std::atomic<bool> halt{false};
  std::atomic<bool> stop{false};
  std::thread spin_thread;
  std::thread rpc_thread;
  std::mutex error_mutex;
  std::string executor_error;
  std::shared_ptr<DropStats> drop_stats = std::make_shared<DropStats>();
  std::vector<ConsoleRoute> console_routes;
  std::string bridge_id;
  std::string bridge_name;
  std::shared_ptr<TopicPublisher> bridges_pub;
  std::shared_ptr<TopicPublisher> events_pub;
  std::optional<std::chrono::steady_clock::time_point> last_snapshot;
  uint64_t event_seq = 0;

  Impl(Node bus, Node rpc) : bus_node(std::move(bus)), rpc_node(std::move(rpc)) {}

  ~Impl() {
    halt.store(true, std::memory_order_relaxed);
    if (executor) {
      executor->cancel();
    }
    if (spin_thread.joinable()) {
      spin_thread.join();
    }
    if (rpc_thread.joinable()) {
      rpc_thread.join();
    }
    if (executor && ros_node) {
      executor->remove_node(ros_node);
    }
  }

  void set_executor_error(const std::string &message) {
    std::lock_guard<std::mutex> lock(error_mutex);
    if (executor_error.empty()) {
      executor_error = message;
    }
  }

  /// Throws when the ROS or RPC background thread died.
  void check_executor() {
    std::lock_guard<std::mutex> lock(error_mutex);
    if (!executor_error.empty()) {
      throw Error(executor_error);
    }
  }

  void apply_lazy() {
    if (lazy_routes.empty()) {
      return;
    }
    const auto now = std::chrono::steady_clock::now();
    if (first_spin.has_value()) {
      demand.note_started(*first_spin);
    }
    const auto detect = std::chrono::duration_cast<std::chrono::steady_clock::duration>(
        std::chrono::duration<double>(kConsoleDetectTimeoutSecs));
    const auto loss = std::chrono::duration_cast<std::chrono::steady_clock::duration>(
        std::chrono::duration<double>(kConsoleLossTimeoutSecs));
    const auto delay = std::chrono::duration_cast<std::chrono::steady_clock::duration>(
        std::chrono::duration<double>(kLazyUnsubscribeDelaySecs));
    demand.tick(now, detect, loss);
    for (auto &route : lazy_routes) {
      const uint32_t n = demand.subscribers(route.bus_topic);
      const bool want = should_enable_ros_subscription(true, demand.console_live(), n);
      const auto hold =
          hold_lazy_subscription(want, static_cast<bool>(route.sub), route.zero_since, now, delay);
      route.zero_since = hold.zero_since;
      if (hold.keep && !route.sub) {
        try {
          route.sub = route.create();
        } catch (const std::exception &e) {
          (void)e;
        }
      } else if (!hold.keep && route.sub) {
        route.sub.reset();
      }
    }
  }

  void subscribe_demand() {
    auto *self = this;
    keep_alive.push_back(std::make_shared<SubscriptionHandle>(bus_node.create_subscription(
        kTopicDemand, [self](BytesView payload) {
          robot_bus_interfaces::msg::v1::TopicDemand msg;
          if (!msg.ParseFromArray(payload.data, static_cast<int>(payload.size))) {
            return;
          }
          self->demand.apply_count(msg.topic(), msg.subscribers(), msg.revision(),
                                   std::chrono::steady_clock::now(), msg.broker_instance());
        })));
    keep_alive.push_back(std::make_shared<SubscriptionHandle>(bus_node.create_subscription(
        kTopicDemandSnapshot, [self](BytesView payload) {
          robot_bus_interfaces::msg::v1::TopicDemandSnapshot list;
          if (!list.ParseFromArray(payload.data, static_cast<int>(payload.size))) {
            return;
          }
          std::unordered_map<std::string, uint32_t> counts;
          counts.reserve(static_cast<std::size_t>(list.topics_size()));
          for (const auto &t : list.topics()) {
            counts.emplace(t.topic(), t.subscribers());
          }
          self->demand.apply_snapshot(std::move(counts), list.revision(),
                                      std::chrono::steady_clock::now(), list.broker_instance(),
                                      {list.transport_filters().begin(), list.transport_filters().end()});
        })));
  }

  bool route_enabled(const ConsoleRoute &route) const {
    if (!route.lazy) {
      return true;
    }
    for (const auto &lazy : lazy_routes) {
      if (lazy.bus_topic == route.bus_name) {
        return static_cast<bool>(lazy.sub);
      }
    }
    return eager_bus_topics.count(route.bus_name) != 0;
  }

  void publish_observe() {
    const auto now = std::chrono::steady_clock::now();
    if (last_snapshot.has_value() &&
        (now - *last_snapshot) < std::chrono::duration<double>(kSnapshotIntervalSecs)) {
      return;
    }
    last_snapshot = now;
    if (!bridges_pub) {
      return;
    }
    robot_bus_interfaces::msg::v1::BridgeSnapshot snap;
    snap.set_bridge_id(bridge_id);
    snap.set_bridge_name(bridge_name);
    for (const auto &route : console_routes) {
      const bool enabled = route_enabled(route);
      const auto health = route.health;
      auto *proto = snap.add_routes();
      proto->set_kind(route.kind);
      proto->set_direction(route.direction);
      proto->set_ros_name(route.ros_name);
      proto->set_bus_name(route.bus_name);
      proto->set_type_name(route.type_name);
      proto->set_ros_qos(route.ros_qos);
      proto->set_bus_qos(route.bus_qos);
      proto->set_lazy(route.lazy);
      proto->set_enabled(enabled);
      if (health) {
        health->set_enabled(enabled);
        proto->set_rx(health->rx.load(std::memory_order_relaxed));
        proto->set_tx(health->tx.load(std::memory_order_relaxed));
        proto->set_convert_fail(health->convert_fail.load(std::memory_order_relaxed));
        proto->set_decode_fail(health->decode_fail.load(std::memory_order_relaxed));
        proto->set_publish_fail(health->publish_fail.load(std::memory_order_relaxed));
        proto->set_last_rx_ms(health->last_rx_ms.load(std::memory_order_relaxed));
        proto->set_idle(route.watch_idle && health->is_idle(enabled));
        const auto rpc = health->rpc_snapshot();
        proto->set_calls(rpc.calls); proto->set_failures(rpc.failures);
        proto->set_timeouts(rpc.timeouts); proto->set_cancelled(rpc.cancelled);
        proto->set_rejected(rpc.rejected); proto->set_last_error(rpc.last_error);
        proto->set_last_status(rpc.last_status);
      }
    }
    const auto bytes = snap.SerializeAsString();
    try {
      bridges_pub->publish(std::vector<uint8_t>(bytes.begin(), bytes.end()));
    } catch (...) {
    }
    for (const auto &route : console_routes) {
      if (!route.watch_idle || !route.health) {
        continue;
      }
      const bool enabled = route_enabled(route);
      route.health->set_enabled(enabled);
      if (!route.health->take_idle_event(enabled)) {
        continue;
      }
      const std::string msg =
          "no traffic on " + route.direction + " " + route.ros_name + " for " +
          idle_duration_label(route.idle_after_ms) +
          "; check source traffic, connection, direction and ROS QoS";
      RCLCPP_WARN(ros2_bridge_logger(), "ros2_bridge/%s: %s", bridge_name.c_str(), msg.c_str());
      if (!events_pub) {
        continue;
      }
      ++event_seq;
      robot_bus_interfaces::msg::v1::ConsoleEvent ev;
      ev.set_id("bridge-idle-" + std::to_string(event_seq));
      ev.set_ts(RouteHealth::unix_ms());
      ev.set_level("WARN");
      ev.set_source("ros2_bridge/" + bridge_name);
      ev.set_message(msg);
      const auto ev_bytes = ev.SerializeAsString();
      try {
        events_pub->publish(std::vector<uint8_t>(ev_bytes.begin(), ev_bytes.end()));
      } catch (...) {
      }
    }
  }
};

Ros2Bridge::Ros2Bridge(std::unique_ptr<Impl> impl) : impl_(std::move(impl)) {}

Ros2Bridge::~Ros2Bridge() = default;

Ros2Bridge::Ros2Bridge(Ros2Bridge &&) noexcept = default;

Ros2Bridge &Ros2Bridge::operator=(Ros2Bridge &&) noexcept = default;

void Ros2Bridge::spin() {
  while (impl_ && !impl_->stop.load()) {
    spin_once(-1.0);
  }
}

void Ros2Bridge::run() {
  const auto prev_int = std::signal(SIGINT, ros2_bridge_on_signal);
  const auto prev_term = std::signal(SIGTERM, ros2_bridge_on_signal);
  g_signal_stop.store(false);
  try {
    while (impl_ && !impl_->stop.load() && !g_signal_stop.load() && rclcpp::ok()) {
      spin_once(0.1);
    }
  } catch (...) {
    std::signal(SIGINT, prev_int);
    std::signal(SIGTERM, prev_term);
    throw;
  }
  std::signal(SIGINT, prev_int);
  std::signal(SIGTERM, prev_term);
}

void Ros2Bridge::stop() {
  if (impl_) {
    impl_->stop.store(true);
  }
}

void Ros2Bridge::spin_once(double timeout_secs) {
  if (!impl_) {
    throw Error("Ros2Bridge is empty");
  }
  if (!impl_->first_spin.has_value()) {
    impl_->first_spin = std::chrono::steady_clock::now();
  }
  // A negative timeout means "one slice" (spin() loops), never an unbounded wait: the
  // lazy-route fallback, console snapshots and idle events all run between slices.
  const bool bounded = timeout_secs >= 0.0;
  const auto deadline =
      std::chrono::steady_clock::now() +
      std::chrono::duration_cast<std::chrono::steady_clock::duration>(
          std::chrono::duration<double>(bounded ? timeout_secs : 0.0));
  for (;;) {
    impl_->check_executor();
    auto wait = std::chrono::duration_cast<std::chrono::steady_clock::duration>(kSpinSlice);
    if (bounded) {
      const auto remaining = deadline - std::chrono::steady_clock::now();
      wait = remaining < wait ? std::max(remaining, std::chrono::steady_clock::duration::zero())
                              : wait;
    }
    bool worked = false;
    try {
      worked = impl_->bus_node.spin_once(std::chrono::duration<double>(wait).count());
    } catch (const Error &e) {
      // Ros2ToBus-only bridges leave the bus node with nothing to poll. Wait out the slice
      // instead of returning at once, otherwise spin() burns a full core.
      const std::string msg = e.what();
      if (msg.find("nothing registered") == std::string::npos) {
        throw;
      }
      std::this_thread::sleep_for(wait);
    }
    impl_->check_executor();
    impl_->apply_lazy();
    impl_->publish_observe();
    if (worked || !bounded || std::chrono::steady_clock::now() >= deadline) {
      return;
    }
  }
}

bool Ros2Bridge::has_ros_subscription(const std::string &bus_topic) const {
  if (!impl_) {
    return false;
  }
  for (const auto &route : impl_->lazy_routes) {
    if (route.bus_topic == bus_topic) {
      return static_cast<bool>(route.sub);
    }
  }
  return impl_->eager_bus_topics.count(bus_topic) != 0;
}

DropStatsSnapshot Ros2Bridge::drop_stats() const {
  if (!impl_ || !impl_->drop_stats) {
    return {};
  }
  return impl_->drop_stats->snapshot();
}

namespace {

/// Hyphenated random (v4) UUID, the same shape the Rust and Python bridges report.
std::string make_bridge_id() {
  std::random_device rd;
  std::mt19937_64 gen((static_cast<uint64_t>(rd()) << 32) ^ rd());
  uint64_t hi = gen(), lo = gen();
  hi = (hi & 0xFFFFFFFFFFFF0FFFULL) | 0x0000000000004000ULL;  // version 4
  lo = (lo & 0x3FFFFFFFFFFFFFFFULL) | 0x8000000000000000ULL;  // variant 10xx
  char buf[37];
  std::snprintf(buf, sizeof buf, "%08x-%04x-%04x-%04x-%012llx",
                static_cast<unsigned>(hi >> 32), static_cast<unsigned>((hi >> 16) & 0xFFFF),
                static_cast<unsigned>(hi & 0xFFFF), static_cast<unsigned>(lo >> 48),
                static_cast<unsigned long long>(lo & 0xFFFFFFFFFFFFULL));
  return buf;
}

/// Everything wrong with the configured routes (empty when valid); mirrors Rust/Python.
std::vector<std::string> validate_routes(const detail::BuilderState &state) {
  std::vector<std::string> problems;
  if (state.routes.empty() && state.services.empty() && state.actions.empty()) {
    problems.push_back("Ros2Bridge requires at least one topic route, service, or action");
  }

  // Each topic is bridged in one direction only (otherwise the bridge would re-publish its
  // own output), and a bus topic has one ROS source.
  std::set<std::tuple<std::string, std::string, int>> seen;
  std::map<std::string, Direction> bus_dirs;
  std::map<std::string, Direction> ros_dirs;
  std::map<std::string, std::string> bus_sources;
  for (const auto &r : state.routes) {
    if (!seen.emplace(r.ros_topic, r.bus_topic, static_cast<int>(r.direction)).second) {
      problems.push_back(std::string("topic route ") + direction_label(r.direction) + " " +
                         r.ros_topic + " <-> " + r.bus_topic + " is added twice");
    }
    auto bd = bus_dirs.emplace(r.bus_topic, r.direction).first;
    if (bd->second != r.direction) {
      problems.push_back("bus topic '" + r.bus_topic + "' is bridged in both directions (feedback loop)");
    }
    auto rd = ros_dirs.emplace(r.ros_topic, r.direction).first;
    if (rd->second != r.direction) {
      problems.push_back("ROS topic '" + r.ros_topic + "' is bridged in both directions (feedback loop)");
    }
    if (r.direction == Direction::Ros2ToBus) {
      auto src = bus_sources.emplace(r.bus_topic, r.ros_topic).first;
      if (src->second != r.ros_topic) {
        problems.push_back("bus topic '" + r.bus_topic + "' is fed by two ROS topics ('" +
                           src->second + "' and '" + r.ros_topic + "')");
      }
    }
  }

  // The side the bridge *serves* must be unique: two servers cannot share a name.
  std::set<std::string> served;
  for (const auto &r : state.services) {
    const bool ros_side = r.direction == Direction::Ros2ToBus;
    const auto &name = ros_side ? r.ros_service : r.bus_service;
    if (!served.insert(std::string("service|") + (ros_side ? "ROS|" : "bus|") + name).second) {
      problems.push_back(std::string(ros_side ? "ROS" : "bus") + " service '" + name +
                         "' is served by two routes");
    }
  }
  for (const auto &r : state.actions) {
    const bool ros_side = r.direction == Direction::Ros2ToBus;
    const auto &name = ros_side ? r.ros_action : r.bus_action;
    if (!served.insert(std::string("action|") + (ros_side ? "ROS|" : "bus|") + name).second) {
      problems.push_back(std::string(ros_side ? "ROS" : "bus") + " action '" + name +
                         "' is served by two routes");
    }
  }
  return problems;
}

}  // namespace

Ros2Bridge Ros2BridgeBuilder::build() && {
  if (!state_) {
    throw Error("Ros2Bridge builder already consumed");
  }
  auto state = std::move(state_);
  if (auto problems = validate_routes(*state); !problems.empty()) {
    std::string msg = "invalid ros2 bridge configuration:";
    for (const auto &p : problems) {
      msg += "\n  - " + p;
    }
    throw Error(msg);
  }

  bool owns_context = false;
  if (!rclcpp::ok()) {
    rclcpp::init(0, nullptr);
    owns_context = state->ros_context == RosContextPolicy::Owned;
  }

  auto impl = std::make_unique<Ros2Bridge::Impl>(make_bus_node(*state, "_bus"),
                                                 make_bus_node(*state, "_rpc"));
  impl->context_guard.owns = owns_context;
  impl->ros_node = std::make_shared<rclcpp::Node>(state->name);
  impl->callback_group =
      impl->ros_node->create_callback_group(rclcpp::CallbackGroupType::Reentrant);
  impl->executor = std::make_shared<rclcpp::executors::MultiThreadedExecutor>();
  impl->executor->add_node(impl->ros_node);

  for (const auto &route : state->routes) {
    auto health = std::make_shared<RouteHealth>();
    health->latched = route.ros_qos.is_transient_local();
    wire_topic(impl->ros_node, impl->bus_node, route, impl->ros_subs, impl->ros_pubs,
               impl->bus_pubs, impl->bus_pub_mutexes, impl->keep_alive, impl->lazy_routes,
               impl->eager_bus_topics, impl->drop_stats, health);
    impl->console_routes.push_back(make_topic_console_route(route, health));
  }
  for (auto svc : state->services) {
    svc.health = std::make_shared<RouteHealth>();
    wire_service(impl->ros_node, impl->rpc_node, svc, impl->callback_group, impl->ros_srvs,
                 impl->ros_clients, impl->bus_clients, impl->keep_alive);
    impl->console_routes.push_back(ConsoleRoute{
        "service",
        direction_label(svc.direction),
        svc.ros_service,
        svc.bus_service,
        service_type_name(svc),
        qos_console_label(svc.ros_qos),
        qos_console_label(svc.bus_qos),
        false,
        false,
        0,
        svc.health});
  }
  for (auto act : state->actions) {
    act.health = std::make_shared<RouteHealth>();
    wire_action(impl->ros_node, impl->rpc_node, act, impl->callback_group, impl->ros_actions,
                impl->ros_action_clients, impl->bus_action_clients, impl->keep_alive);
    impl->console_routes.push_back(ConsoleRoute{
        "action",
        direction_label(act.direction),
        act.ros_action,
        act.bus_action,
        action_type_name(act),
        qos_console_label(act.ros_qos),
        qos_console_label(act.bus_qos),
        false,
        false,
        0,
        act.health});
  }

  log_route_table(state->name, impl->console_routes);
  impl->bridge_name = state->name;
  impl->bridge_id = make_bridge_id();
  impl->bridges_pub = std::make_shared<TopicPublisher>(impl->bus_node.create_publisher(kBridges));
  impl->events_pub = std::make_shared<TopicPublisher>(impl->bus_node.create_publisher(kEvents));

  if (!impl->lazy_routes.empty()) {
    impl->subscribe_demand();
  }

  auto *raw = impl.get();
  raw->spin_thread = std::thread([raw]() {
    // Humble MultiThreadedExecutor::spin() often ignores cancel() from another
    // thread. Timed spin_once lets ~Impl join after halt is set.
    try {
      while (!raw->halt.load(std::memory_order_relaxed) && rclcpp::ok()) {
        raw->executor->spin_once(std::chrono::milliseconds(50));
      }
    } catch (const std::exception &e) {
      raw->set_executor_error(std::string("ROS executor failed: ") + e.what());
    } catch (...) {
      raw->set_executor_error("ROS executor failed");
    }
  });
  if (!state->services.empty() || !state->actions.empty()) {
    raw->rpc_thread = std::thread([raw]() {
      while (!raw->halt.load(std::memory_order_relaxed)) {
        try {
          raw->rpc_node.spin_once(0.05);
        } catch (const Error &e) {
          const std::string msg = e.what();
          if (msg.find("nothing registered") == std::string::npos) {
            raw->set_executor_error(std::string("bridge RPC node failed: ") + msg);
            return;
          }
          std::this_thread::sleep_for(std::chrono::milliseconds(50));
        }
      }
    });
  }

  return Ros2Bridge(std::move(impl));
}

}  // namespace robot_bus
