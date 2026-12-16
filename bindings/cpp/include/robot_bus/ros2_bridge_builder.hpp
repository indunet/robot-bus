#pragma once

#include <robot_bus/ros2_bridge_mappers.hpp>

#include <chrono>
#include <cstdint>
#include <memory>
#include <type_traits>
#include <utility>

namespace robot_bus {

class Ros2Bridge;
class Ros2BridgeBuilder;
class Ros2BridgeFromRos;
class Ros2BridgeFromRosToBus;
class Ros2BridgeRos2ToBusReady;
class Ros2BridgeFromBus;
class Ros2BridgeFromBusToRos;
class Ros2BridgeBusToRosReady;
class Ros2BridgeService;
class Ros2BridgeServiceFromRos;
class Ros2BridgeServiceFromBus;
class Ros2BridgeServicePair;
class Ros2BridgeServiceReady;
class Ros2BridgeAction;
class Ros2BridgeActionFromRos;
class Ros2BridgeActionFromBus;
class Ros2BridgeActionPair;
class Ros2BridgeActionReady;

namespace detail {

enum class TopicBuiltin { StdMsgsString, SensorMsgsImage };
enum class ServiceBuiltin { Trigger, SetBool };
enum class ActionBuiltin { Fibonacci };

struct TopicRouteSpec {
  std::string ros_topic;
  std::string bus_topic;
  Direction direction = Direction::Ros2ToBus;
  TopicBuiltin builtin = TopicBuiltin::StdMsgsString;
  std::shared_ptr<TopicMapper> custom;
  bool lazy = false;
  bool watch_idle = true;
  uint64_t idle_after_ms = 15000;
  RosQos ros_qos = RosQos::ros_default();
  BusQos bus_qos = BusQos::stream();
  bool is_custom() const { return static_cast<bool>(custom); }
};

struct ServiceRouteSpec {
  std::string ros_service;
  std::string bus_service;
  Direction direction = Direction::Ros2ToBus;
  double timeout_secs = kServiceCallTimeoutSecs;
  std::size_t concurrency = kServiceConcurrency;
  ServiceBuiltin builtin = ServiceBuiltin::Trigger;
  std::shared_ptr<ServiceMapper> custom;
  RosQos ros_qos = RosQos::ros_default();
  BusQos bus_qos = BusQos::stream();
  std::shared_ptr<RouteHealth> health;
  bool is_custom() const { return static_cast<bool>(custom); }
};

struct ActionRouteSpec {
  std::string ros_action;
  std::string bus_action;
  Direction direction = Direction::Ros2ToBus;
  double accept_timeout_secs = kActionAcceptTimeoutSecs;
  /// `< 0` means the goal may run until it finishes or the caller cancels it.
  double result_timeout_secs = -1.0;
  std::size_t concurrency = kActionConcurrency;
  ActionBuiltin builtin = ActionBuiltin::Fibonacci;
  std::shared_ptr<ActionMapper> custom;
  RosQos ros_qos = RosQos::ros_default();
  BusQos bus_qos = BusQos::stream();
  std::shared_ptr<RouteHealth> health;
  bool is_custom() const { return static_cast<bool>(custom); }
};

enum class BusTransportKind { Tcp, Ipc, IpcAt, Discover };

struct BusTransport {
  BusTransportKind kind = BusTransportKind::Tcp;
  std::string host = "localhost";
  std::string ipc_path;
  std::string api_url;
  double discover_timeout_secs = 0.0;
  std::string broker_id;
};

struct BuilderState {
  std::string name;
  BusTransport bus;
  std::vector<TopicRouteSpec> routes;
  std::vector<ServiceRouteSpec> services;
  std::vector<ActionRouteSpec> actions;
  RosContextPolicy ros_context = RosContextPolicy::Shared;
};

}  // namespace detail

/// After `from_ros`: only `to_bus`.
class Ros2BridgeFromRos {
 public:
  Ros2BridgeFromRos(std::shared_ptr<detail::BuilderState> state, std::string ros_topic,
                    RosQos ros_qos)
      : state_(std::move(state)), ros_topic_(std::move(ros_topic)), ros_qos_(ros_qos) {}

  Ros2BridgeFromRos(const Ros2BridgeFromRos &) = delete;
  Ros2BridgeFromRos &operator=(const Ros2BridgeFromRos &) = delete;
  Ros2BridgeFromRos(Ros2BridgeFromRos &&) noexcept = default;
  Ros2BridgeFromRos &operator=(Ros2BridgeFromRos &&) noexcept = default;

  Ros2BridgeFromRosToBus to_bus(std::string bus_topic, BusQos bus_qos) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_topic_;
  RosQos ros_qos_;
};

/// After `to_bus`: only `mapper`.
class Ros2BridgeFromRosToBus {
 public:
  Ros2BridgeFromRosToBus(std::shared_ptr<detail::BuilderState> state, std::string ros_topic,
                         RosQos ros_qos, std::string bus_topic, BusQos bus_qos)
      : state_(std::move(state)),
        ros_topic_(std::move(ros_topic)),
        ros_qos_(ros_qos),
        bus_topic_(std::move(bus_topic)),
        bus_qos_(bus_qos) {}

  Ros2BridgeFromRosToBus(const Ros2BridgeFromRosToBus &) = delete;
  Ros2BridgeFromRosToBus &operator=(const Ros2BridgeFromRosToBus &) = delete;
  Ros2BridgeFromRosToBus(Ros2BridgeFromRosToBus &&) noexcept = default;
  Ros2BridgeFromRosToBus &operator=(Ros2BridgeFromRosToBus &&) noexcept = default;

  Ros2BridgeRos2ToBusReady mapper(StdMsgsStringMapper) &&;
  Ros2BridgeRos2ToBusReady mapper(SensorMsgsImageMapper) &&;
  Ros2BridgeRos2ToBusReady mapper(std::shared_ptr<TopicMapper> mapper) &&;
  template <typename M, typename = std::enable_if_t<std::is_base_of<TopicMapper, M>::value>>
  Ros2BridgeRos2ToBusReady mapper(M mapper) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_topic_;
  RosQos ros_qos_;
  std::string bus_topic_;
  BusQos bus_qos_;
};

/// ROS2→bus: `lazy()` / `add()`.
class Ros2BridgeRos2ToBusReady {
 public:
  Ros2BridgeRos2ToBusReady(std::shared_ptr<detail::BuilderState> state, std::string ros_topic,
                           RosQos ros_qos, std::string bus_topic, BusQos bus_qos,
                           detail::TopicBuiltin builtin, std::shared_ptr<TopicMapper> custom)
      : state_(std::move(state)),
        ros_topic_(std::move(ros_topic)),
        ros_qos_(ros_qos),
        bus_topic_(std::move(bus_topic)),
        bus_qos_(bus_qos),
        builtin_(builtin),
        custom_(std::move(custom)) {}

  Ros2BridgeRos2ToBusReady(const Ros2BridgeRos2ToBusReady &) = delete;
  Ros2BridgeRos2ToBusReady &operator=(const Ros2BridgeRos2ToBusReady &) = delete;
  Ros2BridgeRos2ToBusReady(Ros2BridgeRos2ToBusReady &&) noexcept = default;
  Ros2BridgeRos2ToBusReady &operator=(Ros2BridgeRos2ToBusReady &&) noexcept = default;

  Ros2BridgeRos2ToBusReady &&lazy() && {
    lazy_ = true;
    return std::move(*this);
  }

  /// Silence threshold. Also the grace after this route becomes enabled.
  Ros2BridgeRos2ToBusReady &&idle_after(std::chrono::milliseconds after) && {
    if (after.count() <= 0) {
      throw Error("ros2 bridge route: idle_after must be positive; use no_idle_watch() to disable");
    }
    watch_idle_ = true;
    idle_after_ms_ = static_cast<uint64_t>(after.count());
    return std::move(*this);
  }

  /// Do not warn when this route is quiet.
  Ros2BridgeRos2ToBusReady &&no_idle_watch() && {
    watch_idle_ = false;
    idle_after_ms_ = 0;
    return std::move(*this);
  }

  Ros2BridgeBuilder add() &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_topic_;
  RosQos ros_qos_;
  std::string bus_topic_;
  BusQos bus_qos_;
  detail::TopicBuiltin builtin_ = detail::TopicBuiltin::StdMsgsString;
  std::shared_ptr<TopicMapper> custom_;
  bool lazy_ = false;
  bool watch_idle_ = true;
  uint64_t idle_after_ms_ = 15000;
};

/// After `from_bus`: only `to_ros`.
class Ros2BridgeFromBus {
 public:
  Ros2BridgeFromBus(std::shared_ptr<detail::BuilderState> state, std::string bus_topic,
                    BusQos bus_qos)
      : state_(std::move(state)), bus_topic_(std::move(bus_topic)), bus_qos_(bus_qos) {}

  Ros2BridgeFromBus(const Ros2BridgeFromBus &) = delete;
  Ros2BridgeFromBus &operator=(const Ros2BridgeFromBus &) = delete;
  Ros2BridgeFromBus(Ros2BridgeFromBus &&) noexcept = default;
  Ros2BridgeFromBus &operator=(Ros2BridgeFromBus &&) noexcept = default;

  Ros2BridgeFromBusToRos to_ros(std::string ros_topic, RosQos ros_qos) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string bus_topic_;
  BusQos bus_qos_;
};

class Ros2BridgeFromBusToRos {
 public:
  Ros2BridgeFromBusToRos(std::shared_ptr<detail::BuilderState> state, std::string ros_topic,
                         RosQos ros_qos, std::string bus_topic, BusQos bus_qos)
      : state_(std::move(state)),
        ros_topic_(std::move(ros_topic)),
        ros_qos_(ros_qos),
        bus_topic_(std::move(bus_topic)),
        bus_qos_(bus_qos) {}

  Ros2BridgeFromBusToRos(const Ros2BridgeFromBusToRos &) = delete;
  Ros2BridgeFromBusToRos &operator=(const Ros2BridgeFromBusToRos &) = delete;
  Ros2BridgeFromBusToRos(Ros2BridgeFromBusToRos &&) noexcept = default;
  Ros2BridgeFromBusToRos &operator=(Ros2BridgeFromBusToRos &&) noexcept = default;

  Ros2BridgeBusToRosReady mapper(StdMsgsStringMapper) &&;
  Ros2BridgeBusToRosReady mapper(SensorMsgsImageMapper) &&;
  Ros2BridgeBusToRosReady mapper(std::shared_ptr<TopicMapper> mapper) &&;
  template <typename M, typename = std::enable_if_t<std::is_base_of<TopicMapper, M>::value>>
  Ros2BridgeBusToRosReady mapper(M mapper) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_topic_;
  RosQos ros_qos_;
  std::string bus_topic_;
  BusQos bus_qos_;
};

class Ros2BridgeBusToRosReady {
 public:
  Ros2BridgeBusToRosReady(std::shared_ptr<detail::BuilderState> state, std::string ros_topic,
                          RosQos ros_qos, std::string bus_topic, BusQos bus_qos,
                          detail::TopicBuiltin builtin, std::shared_ptr<TopicMapper> custom)
      : state_(std::move(state)),
        ros_topic_(std::move(ros_topic)),
        ros_qos_(ros_qos),
        bus_topic_(std::move(bus_topic)),
        bus_qos_(bus_qos),
        builtin_(builtin),
        custom_(std::move(custom)) {}

  Ros2BridgeBusToRosReady(const Ros2BridgeBusToRosReady &) = delete;
  Ros2BridgeBusToRosReady &operator=(const Ros2BridgeBusToRosReady &) = delete;
  Ros2BridgeBusToRosReady(Ros2BridgeBusToRosReady &&) noexcept = default;
  Ros2BridgeBusToRosReady &operator=(Ros2BridgeBusToRosReady &&) noexcept = default;

  /// Silence threshold. Also the grace after this route becomes enabled.
  Ros2BridgeBusToRosReady &&idle_after(std::chrono::milliseconds after) && {
    if (after.count() <= 0) {
      throw Error("ros2 bridge route: idle_after must be positive; use no_idle_watch() to disable");
    }
    watch_idle_ = true;
    idle_after_ms_ = static_cast<uint64_t>(after.count());
    return std::move(*this);
  }

  /// Do not warn when this route is quiet.
  Ros2BridgeBusToRosReady &&no_idle_watch() && {
    watch_idle_ = false;
    idle_after_ms_ = 0;
    return std::move(*this);
  }

  Ros2BridgeBuilder add() &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_topic_;
  RosQos ros_qos_;
  std::string bus_topic_;
  BusQos bus_qos_;
  detail::TopicBuiltin builtin_ = detail::TopicBuiltin::StdMsgsString;
  std::shared_ptr<TopicMapper> custom_;
  bool watch_idle_ = true;
  uint64_t idle_after_ms_ = 15000;
};

template <typename M, typename>
inline Ros2BridgeRos2ToBusReady Ros2BridgeFromRosToBus::mapper(M mapper) && {
  return std::move(*this).mapper(
      std::shared_ptr<TopicMapper>(std::make_shared<M>(std::move(mapper))));
}

template <typename M, typename>
inline Ros2BridgeBusToRosReady Ros2BridgeFromBusToRos::mapper(M mapper) && {
  return std::move(*this).mapper(
      std::shared_ptr<TopicMapper>(std::make_shared<M>(std::move(mapper))));
}

/// After `.service()`: only `from_ros` / `from_bus`.
class Ros2BridgeService {
 public:
  explicit Ros2BridgeService(std::shared_ptr<detail::BuilderState> state)
      : state_(std::move(state)) {}

  Ros2BridgeService(const Ros2BridgeService &) = delete;
  Ros2BridgeService &operator=(const Ros2BridgeService &) = delete;
  Ros2BridgeService(Ros2BridgeService &&) noexcept = default;
  Ros2BridgeService &operator=(Ros2BridgeService &&) noexcept = default;

  Ros2BridgeServiceFromRos from_ros(std::string ros_service, RosQos ros_qos) &&;
  Ros2BridgeServiceFromBus from_bus(std::string bus_service, BusQos bus_qos) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
};

class Ros2BridgeServiceFromRos {
 public:
  Ros2BridgeServiceFromRos(std::shared_ptr<detail::BuilderState> state, std::string ros_service,
                           RosQos ros_qos)
      : state_(std::move(state)), ros_service_(std::move(ros_service)), ros_qos_(ros_qos) {}

  Ros2BridgeServiceFromRos(const Ros2BridgeServiceFromRos &) = delete;
  Ros2BridgeServiceFromRos &operator=(const Ros2BridgeServiceFromRos &) = delete;
  Ros2BridgeServiceFromRos(Ros2BridgeServiceFromRos &&) noexcept = default;
  Ros2BridgeServiceFromRos &operator=(Ros2BridgeServiceFromRos &&) noexcept = default;

  Ros2BridgeServicePair to_bus(std::string bus_service, BusQos bus_qos) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_service_;
  RosQos ros_qos_;
};

class Ros2BridgeServiceFromBus {
 public:
  Ros2BridgeServiceFromBus(std::shared_ptr<detail::BuilderState> state, std::string bus_service,
                           BusQos bus_qos)
      : state_(std::move(state)), bus_service_(std::move(bus_service)), bus_qos_(bus_qos) {}

  Ros2BridgeServiceFromBus(const Ros2BridgeServiceFromBus &) = delete;
  Ros2BridgeServiceFromBus &operator=(const Ros2BridgeServiceFromBus &) = delete;
  Ros2BridgeServiceFromBus(Ros2BridgeServiceFromBus &&) noexcept = default;
  Ros2BridgeServiceFromBus &operator=(Ros2BridgeServiceFromBus &&) noexcept = default;

  Ros2BridgeServicePair to_ros(std::string ros_service, RosQos ros_qos) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string bus_service_;
  BusQos bus_qos_;
};

class Ros2BridgeServicePair {
 public:
  Ros2BridgeServicePair(std::shared_ptr<detail::BuilderState> state, std::string ros_service,
                        std::string bus_service, RosQos ros_qos, BusQos bus_qos,
                        Direction direction)
      : state_(std::move(state)),
        ros_service_(std::move(ros_service)),
        bus_service_(std::move(bus_service)),
        ros_qos_(ros_qos),
        bus_qos_(bus_qos),
        direction_(direction) {}

  Ros2BridgeServicePair(const Ros2BridgeServicePair &) = delete;
  Ros2BridgeServicePair &operator=(const Ros2BridgeServicePair &) = delete;
  Ros2BridgeServicePair(Ros2BridgeServicePair &&) noexcept = default;
  Ros2BridgeServicePair &operator=(Ros2BridgeServicePair &&) noexcept = default;

  Ros2BridgeServiceReady mapper(TriggerServiceMapper) &&;
  Ros2BridgeServiceReady mapper(SetBoolServiceMapper) &&;
  Ros2BridgeServiceReady mapper(std::shared_ptr<ServiceMapper> mapper) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_service_;
  std::string bus_service_;
  RosQos ros_qos_;
  BusQos bus_qos_;
  Direction direction_;
};

class Ros2BridgeServiceReady {
 public:
  Ros2BridgeServiceReady(std::shared_ptr<detail::BuilderState> state, std::string ros_service,
                         std::string bus_service, Direction direction, RosQos ros_qos,
                         BusQos bus_qos, detail::ServiceBuiltin builtin,
                         std::shared_ptr<ServiceMapper> custom)
      : state_(std::move(state)),
        ros_service_(std::move(ros_service)),
        bus_service_(std::move(bus_service)),
        direction_(direction),
        ros_qos_(ros_qos),
        bus_qos_(bus_qos),
        builtin_(builtin),
        custom_(std::move(custom)) {}

  Ros2BridgeServiceReady(const Ros2BridgeServiceReady &) = delete;
  Ros2BridgeServiceReady &operator=(const Ros2BridgeServiceReady &) = delete;
  Ros2BridgeServiceReady(Ros2BridgeServiceReady &&) noexcept = default;
  Ros2BridgeServiceReady &operator=(Ros2BridgeServiceReady &&) noexcept = default;

  Ros2BridgeServiceReady &&timeout(double timeout_secs) && {
    timeout_secs_ = timeout_secs;
    return std::move(*this);
  }

  /// Calls bridged in parallel on this route (default `kServiceConcurrency`). Each slot
  /// owns its own bus client; calls beyond it wait for a free slot.
  Ros2BridgeServiceReady &&concurrency(std::size_t n) && {
    concurrency_ = n == 0 ? 1 : n;
    return std::move(*this);
  }

  Ros2BridgeBuilder add() &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_service_;
  std::string bus_service_;
  Direction direction_;
  RosQos ros_qos_ = RosQos::ros_default();
  BusQos bus_qos_ = BusQos::stream();
  double timeout_secs_ = kServiceCallTimeoutSecs;
  std::size_t concurrency_ = kServiceConcurrency;
  detail::ServiceBuiltin builtin_ = detail::ServiceBuiltin::Trigger;
  std::shared_ptr<ServiceMapper> custom_;
};

/// After `.action()`: only `from_ros` / `from_bus`.
class Ros2BridgeAction {
 public:
  explicit Ros2BridgeAction(std::shared_ptr<detail::BuilderState> state)
      : state_(std::move(state)) {}

  Ros2BridgeAction(const Ros2BridgeAction &) = delete;
  Ros2BridgeAction &operator=(const Ros2BridgeAction &) = delete;
  Ros2BridgeAction(Ros2BridgeAction &&) noexcept = default;
  Ros2BridgeAction &operator=(Ros2BridgeAction &&) noexcept = default;

  Ros2BridgeActionFromRos from_ros(std::string ros_action, RosQos ros_qos) &&;
  Ros2BridgeActionFromBus from_bus(std::string bus_action, BusQos bus_qos) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
};

class Ros2BridgeActionFromRos {
 public:
  Ros2BridgeActionFromRos(std::shared_ptr<detail::BuilderState> state, std::string ros_action,
                          RosQos ros_qos)
      : state_(std::move(state)), ros_action_(std::move(ros_action)), ros_qos_(ros_qos) {}

  Ros2BridgeActionFromRos(const Ros2BridgeActionFromRos &) = delete;
  Ros2BridgeActionFromRos &operator=(const Ros2BridgeActionFromRos &) = delete;
  Ros2BridgeActionFromRos(Ros2BridgeActionFromRos &&) noexcept = default;
  Ros2BridgeActionFromRos &operator=(Ros2BridgeActionFromRos &&) noexcept = default;

  Ros2BridgeActionPair to_bus(std::string bus_action, BusQos bus_qos) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_action_;
  RosQos ros_qos_;
};

class Ros2BridgeActionFromBus {
 public:
  Ros2BridgeActionFromBus(std::shared_ptr<detail::BuilderState> state, std::string bus_action,
                          BusQos bus_qos)
      : state_(std::move(state)), bus_action_(std::move(bus_action)), bus_qos_(bus_qos) {}

  Ros2BridgeActionFromBus(const Ros2BridgeActionFromBus &) = delete;
  Ros2BridgeActionFromBus &operator=(const Ros2BridgeActionFromBus &) = delete;
  Ros2BridgeActionFromBus(Ros2BridgeActionFromBus &&) noexcept = default;
  Ros2BridgeActionFromBus &operator=(Ros2BridgeActionFromBus &&) noexcept = default;

  Ros2BridgeActionPair to_ros(std::string ros_action, RosQos ros_qos) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string bus_action_;
  BusQos bus_qos_;
};

class Ros2BridgeActionPair {
 public:
  Ros2BridgeActionPair(std::shared_ptr<detail::BuilderState> state, std::string ros_action,
                       std::string bus_action, RosQos ros_qos, BusQos bus_qos,
                       Direction direction)
      : state_(std::move(state)),
        ros_action_(std::move(ros_action)),
        bus_action_(std::move(bus_action)),
        ros_qos_(ros_qos),
        bus_qos_(bus_qos),
        direction_(direction) {}

  Ros2BridgeActionPair(const Ros2BridgeActionPair &) = delete;
  Ros2BridgeActionPair &operator=(const Ros2BridgeActionPair &) = delete;
  Ros2BridgeActionPair(Ros2BridgeActionPair &&) noexcept = default;
  Ros2BridgeActionPair &operator=(Ros2BridgeActionPair &&) noexcept = default;

#ifdef ROBOT_BUS_FIBONACCI_MAPPER
  Ros2BridgeActionReady mapper(FibonacciActionMapper) &&;
#endif
  Ros2BridgeActionReady mapper(std::shared_ptr<ActionMapper> mapper) &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_action_;
  std::string bus_action_;
  RosQos ros_qos_;
  BusQos bus_qos_;
  Direction direction_;
};

class Ros2BridgeActionReady {
 public:
  Ros2BridgeActionReady(std::shared_ptr<detail::BuilderState> state, std::string ros_action,
                        std::string bus_action, Direction direction, RosQos ros_qos,
                        BusQos bus_qos, detail::ActionBuiltin builtin,
                        std::shared_ptr<ActionMapper> custom)
      : state_(std::move(state)),
        ros_action_(std::move(ros_action)),
        bus_action_(std::move(bus_action)),
        direction_(direction),
        ros_qos_(ros_qos),
        bus_qos_(bus_qos),
        builtin_(builtin),
        custom_(std::move(custom)) {}

  Ros2BridgeActionReady(const Ros2BridgeActionReady &) = delete;
  Ros2BridgeActionReady &operator=(const Ros2BridgeActionReady &) = delete;
  Ros2BridgeActionReady(Ros2BridgeActionReady &&) noexcept = default;
  Ros2BridgeActionReady &operator=(Ros2BridgeActionReady &&) noexcept = default;

  /// Seconds to discover the server and accept the goal (one shared deadline).
  /// Does not limit how long the goal may run. Default `kActionAcceptTimeoutSecs`.
  Ros2BridgeActionReady &&accept_timeout(double timeout_secs) && {
    accept_timeout_secs_ = timeout_secs;
    return std::move(*this);
  }

  /// Seconds the goal may run after acceptance. `< 0` means no limit (the default).
  /// On expiry the bridge cancels the goal.
  Ros2BridgeActionReady &&result_timeout(double timeout_secs) && {
    result_timeout_secs_ = timeout_secs;
    return std::move(*this);
  }

  /// Goals bridged in parallel on this route (default `kActionConcurrency`).
  Ros2BridgeActionReady &&concurrency(std::size_t n) && {
    concurrency_ = n == 0 ? 1 : n;
    return std::move(*this);
  }

  Ros2BridgeBuilder add() &&;

 private:
  std::shared_ptr<detail::BuilderState> state_;
  std::string ros_action_;
  std::string bus_action_;
  Direction direction_;
  RosQos ros_qos_ = RosQos::ros_default();
  BusQos bus_qos_ = BusQos::stream();
  double accept_timeout_secs_ = kActionAcceptTimeoutSecs;
  double result_timeout_secs_ = -1.0;
  std::size_t concurrency_ = kActionConcurrency;
  detail::ActionBuiltin builtin_ = detail::ActionBuiltin::Fibonacci;
  std::shared_ptr<ActionMapper> custom_;
};

/// Fluent builder: `Ros2Bridge::New(name).from_ros(...).to_bus(...).mapper(...).add().build()`.
class Ros2BridgeBuilder {
 public:
  explicit Ros2BridgeBuilder(std::string name)
      : state_(std::make_shared<detail::BuilderState>()) {
    state_->name = std::move(name);
  }

  explicit Ros2BridgeBuilder(std::shared_ptr<detail::BuilderState> state)
      : state_(std::move(state)) {}

  Ros2BridgeBuilder(const Ros2BridgeBuilder &) = delete;
  Ros2BridgeBuilder &operator=(const Ros2BridgeBuilder &) = delete;
  Ros2BridgeBuilder(Ros2BridgeBuilder &&) noexcept = default;
  Ros2BridgeBuilder &operator=(Ros2BridgeBuilder &&) noexcept = default;

  Ros2BridgeBuilder &&bus_tcp(const std::string &host = "localhost") && {
    state_->bus.kind = detail::BusTransportKind::Tcp;
    state_->bus.host = host;
    return std::move(*this);
  }

  Ros2BridgeBuilder &&bus_ipc() && {
    state_->bus.kind = detail::BusTransportKind::Ipc;
    state_->bus.ipc_path.clear();
    return std::move(*this);
  }

  /// Who owns the rclcpp context (`Shared` by default).
  Ros2BridgeBuilder &&ros_context(RosContextPolicy policy) && {
    state_->ros_context = policy;
    return std::move(*this);
  }

  Ros2BridgeBuilder &&bus_ipc_at(const std::string &dir) && {
    state_->bus.kind = detail::BusTransportKind::IpcAt;
    state_->bus.ipc_path = dir;
    return std::move(*this);
  }

  /// HTTP discover then TCP. Empty `api_url` → default; `timeout_secs <= 0` uses default;
  /// empty `broker_id` = any.
  Ros2BridgeBuilder &&bus_discover(const std::string &api_url = {}, double timeout_secs = 0.0,
                                   const std::string &broker_id = {}) && {
    state_->bus.kind = detail::BusTransportKind::Discover;
    state_->bus.api_url = api_url;
    state_->bus.discover_timeout_secs = timeout_secs;
    state_->bus.broker_id = broker_id;
    return std::move(*this);
  }

  /// Same-name ROS sensor subscription → bus stream.
  template <typename M>
  Ros2BridgeBuilder ros_to_bus(const std::string &topic, M mapper) && {
    return std::move(*this).from_ros(topic, RosQos::sensor_data())
        .to_bus(topic, BusQos::stream()).mapper(std::move(mapper)).add();
  }

  /// Same-name bus stream → reliable ROS publisher.
  template <typename M>
  Ros2BridgeBuilder bus_to_ros(const std::string &topic, M mapper) && {
    return std::move(*this).from_bus(topic, BusQos::stream())
        .to_ros(topic, RosQos::ros_default()).mapper(std::move(mapper)).add();
  }

  Ros2BridgeFromRos from_ros(std::string ros_topic, RosQos ros_qos) && {
    auto state = std::move(state_);
    return Ros2BridgeFromRos(std::move(state), std::move(ros_topic), ros_qos);
  }

  Ros2BridgeFromBus from_bus(std::string bus_topic, BusQos bus_qos) && {
    auto state = std::move(state_);
    return Ros2BridgeFromBus(std::move(state), std::move(bus_topic), bus_qos);
  }

  Ros2BridgeService service() && {
    auto state = std::move(state_);
    return Ros2BridgeService(std::move(state));
  }

  Ros2BridgeAction action() && {
    auto state = std::move(state_);
    return Ros2BridgeAction(std::move(state));
  }

  Ros2Bridge build() &&;

 private:
  friend class Ros2BridgeFromRos;
  friend class Ros2BridgeFromRosToBus;
  friend class Ros2BridgeRos2ToBusReady;
  friend class Ros2BridgeFromBus;
  friend class Ros2BridgeFromBusToRos;
  friend class Ros2BridgeBusToRosReady;
  friend class Ros2BridgeService;
  friend class Ros2BridgeServiceFromRos;
  friend class Ros2BridgeServiceFromBus;
  friend class Ros2BridgeServicePair;
  friend class Ros2BridgeServiceReady;
  friend class Ros2BridgeAction;
  friend class Ros2BridgeActionFromRos;
  friend class Ros2BridgeActionFromBus;
  friend class Ros2BridgeActionPair;
  friend class Ros2BridgeActionReady;
  std::shared_ptr<detail::BuilderState> state_;
};


inline Ros2BridgeFromRosToBus Ros2BridgeFromRos::to_bus(std::string bus_topic,
                                                       BusQos bus_qos) && {
  return Ros2BridgeFromRosToBus(std::move(state_), std::move(ros_topic_), ros_qos_,
                                std::move(bus_topic), bus_qos);
}

inline Ros2BridgeRos2ToBusReady Ros2BridgeFromRosToBus::mapper(StdMsgsStringMapper) && {
  return Ros2BridgeRos2ToBusReady(std::move(state_), std::move(ros_topic_), ros_qos_,
                                  std::move(bus_topic_), bus_qos_,
                                  detail::TopicBuiltin::StdMsgsString, nullptr);
}

inline Ros2BridgeRos2ToBusReady Ros2BridgeFromRosToBus::mapper(SensorMsgsImageMapper) && {
  return Ros2BridgeRos2ToBusReady(std::move(state_), std::move(ros_topic_), ros_qos_,
                                  std::move(bus_topic_), bus_qos_,
                                  detail::TopicBuiltin::SensorMsgsImage, nullptr);
}

inline Ros2BridgeRos2ToBusReady Ros2BridgeFromRosToBus::mapper(
    std::shared_ptr<TopicMapper> mapper) && {
  if (!mapper) {
    throw Error("ros2 bridge route: mapper shared_ptr must not be null");
  }
  return Ros2BridgeRos2ToBusReady(std::move(state_), std::move(ros_topic_), ros_qos_,
                                  std::move(bus_topic_), bus_qos_,
                                  detail::TopicBuiltin::StdMsgsString, std::move(mapper));
}

inline Ros2BridgeBuilder Ros2BridgeRos2ToBusReady::add() && {
  if (lazy_ && custom_ && !custom_->supports_lazy()) {
    throw Error(
        "ros2 bridge route: .lazy() is not supported for this custom TopicMapper "
        "(attach-only); use TypedTopicMapper");
  }
  detail::TopicRouteSpec spec;
  spec.ros_topic = std::move(ros_topic_);
  spec.bus_topic = std::move(bus_topic_);
  spec.direction = Direction::Ros2ToBus;
  spec.builtin = builtin_;
  spec.custom = std::move(custom_);
  spec.lazy = lazy_;
  spec.watch_idle = watch_idle_;
  spec.idle_after_ms = idle_after_ms_;
  spec.ros_qos = ros_qos_;
  spec.bus_qos = bus_qos_;
  state_->routes.push_back(std::move(spec));
  return Ros2BridgeBuilder(std::move(state_));
}

inline Ros2BridgeFromBusToRos Ros2BridgeFromBus::to_ros(std::string ros_topic,
                                                       RosQos ros_qos) && {
  return Ros2BridgeFromBusToRos(std::move(state_), std::move(ros_topic), ros_qos,
                                std::move(bus_topic_), bus_qos_);
}

inline Ros2BridgeBusToRosReady Ros2BridgeFromBusToRos::mapper(StdMsgsStringMapper) && {
  return Ros2BridgeBusToRosReady(std::move(state_), std::move(ros_topic_), ros_qos_,
                                 std::move(bus_topic_), bus_qos_,
                                 detail::TopicBuiltin::StdMsgsString, nullptr);
}

inline Ros2BridgeBusToRosReady Ros2BridgeFromBusToRos::mapper(SensorMsgsImageMapper) && {
  return Ros2BridgeBusToRosReady(std::move(state_), std::move(ros_topic_), ros_qos_,
                                 std::move(bus_topic_), bus_qos_,
                                 detail::TopicBuiltin::SensorMsgsImage, nullptr);
}

inline Ros2BridgeBusToRosReady Ros2BridgeFromBusToRos::mapper(
    std::shared_ptr<TopicMapper> mapper) && {
  if (!mapper) {
    throw Error("ros2 bridge route: mapper shared_ptr must not be null");
  }
  return Ros2BridgeBusToRosReady(std::move(state_), std::move(ros_topic_), ros_qos_,
                                 std::move(bus_topic_), bus_qos_,
                                 detail::TopicBuiltin::StdMsgsString, std::move(mapper));
}

inline Ros2BridgeBuilder Ros2BridgeBusToRosReady::add() && {
  detail::TopicRouteSpec spec;
  spec.ros_topic = std::move(ros_topic_);
  spec.bus_topic = std::move(bus_topic_);
  spec.direction = Direction::BusToRos2;
  spec.builtin = builtin_;
  spec.custom = std::move(custom_);
  spec.lazy = false;
  spec.watch_idle = watch_idle_;
  spec.idle_after_ms = idle_after_ms_;
  spec.ros_qos = ros_qos_;
  spec.bus_qos = bus_qos_;
  state_->routes.push_back(std::move(spec));
  return Ros2BridgeBuilder(std::move(state_));
}

inline Ros2BridgeServiceFromRos Ros2BridgeService::from_ros(std::string ros_service,
                                                            RosQos ros_qos) && {
  return Ros2BridgeServiceFromRos(std::move(state_), std::move(ros_service), ros_qos);
}

inline Ros2BridgeServiceFromBus Ros2BridgeService::from_bus(std::string bus_service,
                                                            BusQos bus_qos) && {
  return Ros2BridgeServiceFromBus(std::move(state_), std::move(bus_service), bus_qos);
}

inline Ros2BridgeServicePair Ros2BridgeServiceFromRos::to_bus(std::string bus_service,
                                                             BusQos bus_qos) && {
  return Ros2BridgeServicePair(std::move(state_), std::move(ros_service_), std::move(bus_service),
                               ros_qos_, bus_qos, Direction::Ros2ToBus);
}

inline Ros2BridgeServicePair Ros2BridgeServiceFromBus::to_ros(std::string ros_service,
                                                             RosQos ros_qos) && {
  return Ros2BridgeServicePair(std::move(state_), std::move(ros_service), std::move(bus_service_),
                               ros_qos, bus_qos_, Direction::BusToRos2);
}

inline Ros2BridgeServiceReady Ros2BridgeServicePair::mapper(TriggerServiceMapper) && {
  return Ros2BridgeServiceReady(std::move(state_), std::move(ros_service_),
                                std::move(bus_service_), direction_, ros_qos_, bus_qos_,
                                detail::ServiceBuiltin::Trigger, nullptr);
}

inline Ros2BridgeServiceReady Ros2BridgeServicePair::mapper(SetBoolServiceMapper) && {
  return Ros2BridgeServiceReady(std::move(state_), std::move(ros_service_),
                                std::move(bus_service_), direction_, ros_qos_, bus_qos_,
                                detail::ServiceBuiltin::SetBool, nullptr);
}

inline Ros2BridgeServiceReady Ros2BridgeServicePair::mapper(
    std::shared_ptr<ServiceMapper> mapper) && {
  if (!mapper) {
    throw Error("ros2 bridge service: mapper shared_ptr must not be null");
  }
  return Ros2BridgeServiceReady(std::move(state_), std::move(ros_service_),
                                std::move(bus_service_), direction_, ros_qos_, bus_qos_,
                                detail::ServiceBuiltin::Trigger, std::move(mapper));
}

inline Ros2BridgeBuilder Ros2BridgeServiceReady::add() && {
  detail::ServiceRouteSpec spec;
  spec.ros_service = std::move(ros_service_);
  spec.bus_service = std::move(bus_service_);
  spec.direction = direction_;
  spec.timeout_secs = timeout_secs_;
  spec.concurrency = concurrency_;
  spec.builtin = builtin_;
  spec.custom = std::move(custom_);
  spec.ros_qos = ros_qos_;
  spec.bus_qos = bus_qos_;
  state_->services.push_back(std::move(spec));
  return Ros2BridgeBuilder(std::move(state_));
}

inline Ros2BridgeActionFromRos Ros2BridgeAction::from_ros(std::string ros_action,
                                                         RosQos ros_qos) && {
  return Ros2BridgeActionFromRos(std::move(state_), std::move(ros_action), ros_qos);
}

inline Ros2BridgeActionFromBus Ros2BridgeAction::from_bus(std::string bus_action,
                                                         BusQos bus_qos) && {
  return Ros2BridgeActionFromBus(std::move(state_), std::move(bus_action), bus_qos);
}

inline Ros2BridgeActionPair Ros2BridgeActionFromRos::to_bus(std::string bus_action,
                                                           BusQos bus_qos) && {
  return Ros2BridgeActionPair(std::move(state_), std::move(ros_action_), std::move(bus_action),
                              ros_qos_, bus_qos, Direction::Ros2ToBus);
}

inline Ros2BridgeActionPair Ros2BridgeActionFromBus::to_ros(std::string ros_action,
                                                           RosQos ros_qos) && {
  return Ros2BridgeActionPair(std::move(state_), std::move(ros_action), std::move(bus_action_),
                              ros_qos, bus_qos_, Direction::BusToRos2);
}

#ifdef ROBOT_BUS_FIBONACCI_MAPPER
inline Ros2BridgeActionReady Ros2BridgeActionPair::mapper(FibonacciActionMapper) && {
  return Ros2BridgeActionReady(std::move(state_), std::move(ros_action_), std::move(bus_action_),
                               direction_, ros_qos_, bus_qos_, detail::ActionBuiltin::Fibonacci,
                               nullptr);
}
#endif

inline Ros2BridgeActionReady Ros2BridgeActionPair::mapper(
    std::shared_ptr<ActionMapper> mapper) && {
  if (!mapper) {
    throw Error("ros2 bridge action: mapper shared_ptr must not be null");
  }
  return Ros2BridgeActionReady(std::move(state_), std::move(ros_action_), std::move(bus_action_),
                               direction_, ros_qos_, bus_qos_, detail::ActionBuiltin::Fibonacci,
                               std::move(mapper));
}

inline Ros2BridgeBuilder Ros2BridgeActionReady::add() && {
  detail::ActionRouteSpec spec;
  spec.ros_action = std::move(ros_action_);
  spec.bus_action = std::move(bus_action_);
  spec.direction = direction_;
  spec.accept_timeout_secs = accept_timeout_secs_;
  spec.result_timeout_secs = result_timeout_secs_;
  spec.concurrency = concurrency_;
  spec.builtin = builtin_;
  spec.custom = std::move(custom_);
  spec.ros_qos = ros_qos_;
  spec.bus_qos = bus_qos_;
  state_->actions.push_back(std::move(spec));
  return Ros2BridgeBuilder(std::move(state_));
}

}  // namespace robot_bus
