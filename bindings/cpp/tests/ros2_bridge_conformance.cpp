// Cross-language conformance (tests/ros2_bridge_conformance). Reads the TSV exported by
// scripts/export_ros2_conformance.py; needs neither ROS nor a broker.
//
//   ros2_bridge_conformance <dir with *.tsv>
#include <robot_bus/ros2_bridge_health.hpp>
#include "../src/demand_tracker.hpp"

#include <cstdio>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

namespace {

std::vector<std::string> split_tabs(const std::string &line) {
  std::vector<std::string> out;
  std::string field;
  std::istringstream in(line);
  while (std::getline(in, field, '\t')) out.push_back(field);
  return out;
}

/// The scenario files spell the NUL separator as the two characters `\0`.
std::string unescape_nul(const std::string &s) {
  std::string out;
  for (std::size_t i = 0; i < s.size(); ++i) {
    if (s[i] == '\\' && i + 1 < s.size() && s[i + 1] == '0') {
      out.push_back('\0');
      ++i;
    } else {
      out.push_back(s[i]);
    }
  }
  return out;
}

int run_rpc_error_body(const std::string &path) {
  std::ifstream in(path);
  if (!in) {
    std::fprintf(stderr, "cannot open %s\n", path.c_str());
    return 1;
  }
  int failures = 0, cases = 0;
  std::string line;
  while (std::getline(in, line)) {
    if (line.empty()) continue;
    const auto f = split_tabs(line);  // name, status, message, body
    if (f.size() != 4) {
      std::fprintf(stderr, "bad row: %s\n", line.c_str());
      return 1;
    }
    ++cases;
    const auto body = robot_bus::bridge_rpc_error_body(f[1], f[2]);
    const std::string got(body.begin(), body.end());
    if (got != unescape_nul(f[3])) {
      std::fprintf(stderr, "FAIL rpc_error_body/%s\n", f[0].c_str());
      ++failures;
    }
  }
  std::printf("rpc_error_body: %d cases, %d failures\n", cases, failures);
  return cases > 0 && failures == 0 ? 0 : 1;
}

int run_demand(const std::string &path) {
  std::ifstream in(path);
  int failures = 0, cases = 0;
  std::string line;
  while (std::getline(in, line)) {
    const auto f = split_tabs(line);
    if (f.size() != 6) return 1;
    ++cases;
    robot_bus::DemandTracker tracker;
    const auto now = std::chrono::steady_clock::now();
    tracker.apply_snapshot({{"/old", 2}}, 90, now, "A");
    tracker.apply_snapshot({}, std::stoull(f[2]), now, f[1], {f[3]});
    tracker.apply_count("/old", 3, 89, now, "A");
    if (tracker.subscribers(f[4]) != std::stoul(f[5])) {
      std::fprintf(stderr, "FAIL demand/%s\n", f[0].c_str());
      ++failures;
    }
  }
  std::printf("demand: %d cases, %d failures\n", cases, failures);
  return cases > 0 && failures == 0 ? 0 : 1;
}

}  // namespace

int main(int argc, char **argv) {
  if (argc != 2) {
    std::fprintf(stderr, "usage: %s <dir with *.tsv>\n", argv[0]);
    return 2;
  }
  const std::string dir = argv[1];
  return run_rpc_error_body(dir + "/rpc_error_body.tsv") | run_demand(dir + "/demand.tsv");
}
