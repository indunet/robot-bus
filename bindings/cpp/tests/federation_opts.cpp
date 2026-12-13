#include "harness.hpp"

#include <string>

int main() {
  using namespace robot_bus;
  using namespace robot_bus::test;

  // Only a null pointer leaves the C API address unspecified.
  {
    auto opts = ephemeral_tcp_opts(1, 0);
    opts.api_listen = "";
    ROBOT_BUS_CHECK(robot_bus_broker_start(&opts) == nullptr);
  }

  // The console and HTTP discovery share a listener even with only the alias set.
  {
    auto opts = ephemeral_tcp_opts(1, 0);
    opts.console_listen = opts.api_listen;
    opts.api_listen = nullptr;
    Broker broker(opts);
    ROBOT_BUS_CHECK(broker.api_listen().rfind("127.0.0.1:", 0) == 0);
    broker.stop();
  }

  // Older C callers keep the same layout but cannot configure the old links.
  {
    RobotBusBrokerOptions opts{};
    opts.reserved_count_1 = 1;
    bool threw = false;
    try {
      Broker broker(opts);
    } catch (const Error &e) {
      threw = true;
      ROBOT_BUS_CHECK(std::string(e.what()).find("Use peers") != std::string::npos);
    }
    ROBOT_BUS_CHECK(threw);
  }

  // Join a running broker by its discovery API.
  {
    auto target_opts = ephemeral_tcp_opts(1, 0);
    Broker target(target_opts);
    const auto address = target.api_listen();
    const char *peers[] = {address.c_str()};
    RobotBusBrokerOptions opts = ephemeral_tcp_opts(1, 1);
    opts.broker_id = "broker-a";
    opts.peers = peers;
    opts.peer_count = 1;

    Broker broker(opts);
    ROBOT_BUS_CHECK(broker.message_xsub_bind().rfind("tcp://", 0) == 0);
    broker.stop();
  }

  return 0;
}
