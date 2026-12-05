#pragma once

// Subscriber-count bookkeeping for lazy ROS2→bus routes.
// Kept out of the ROS headers so the stub test can run it without rclcpp.

#include <chrono>
#include <cstdint>
#include <optional>
#include <string>
#include <unordered_map>

namespace robot_bus {

/// `keep` is whether the ROS subscription should exist after this tick.
/// `zero_since` is the start of a pending teardown, if the count is zero and
/// the subscription is still being held.
struct LazyHold {
  bool keep = false;
  std::optional<std::chrono::steady_clock::time_point> zero_since;
};

inline LazyHold hold_lazy_subscription(
    bool want, bool has_sub, std::optional<std::chrono::steady_clock::time_point> zero_since,
    std::chrono::steady_clock::time_point now, std::chrono::steady_clock::duration delay) {
  if (want || !has_sub) {
    return LazyHold{want, std::nullopt};
  }
  const auto since = zero_since.value_or(now);
  if (now - since >= delay) {
    return LazyHold{false, std::nullopt};
  }
  return LazyHold{true, since};
}

/// Counts from `/robot_bus/topic_demand` and the 1 Hz snapshot.
///
/// A revision older than `applied_revision` does not change counts. Every
/// decoded message still refreshes `last_demand_at`.
class DemandTracker {
 public:
  std::optional<bool> console_live() const { return console_live_; }

  uint32_t subscribers(const std::string &topic) const {
    const auto it = counts_.find(topic);
    return it == counts_.end() ? 0 : it->second;
  }

  void note_started(std::chrono::steady_clock::time_point now) {
    if (!started_at_.has_value()) {
      started_at_ = now;
    }
  }

  void apply_count(const std::string &topic, uint32_t subscribers, uint64_t revision,
                   std::chrono::steady_clock::time_point now) {
    mark_live(now);
    if (revision < applied_revision_) {
      return;
    }
    applied_revision_ = revision;
    if (subscribers == 0) {
      counts_.erase(topic);
    } else {
      counts_[topic] = subscribers;
    }
  }

  void apply_snapshot(std::unordered_map<std::string, uint32_t> counts, uint64_t revision,
                      std::chrono::steady_clock::time_point now) {
    mark_live(now);
    if (revision < applied_revision_) {
      return;
    }
    applied_revision_ = revision;
    counts_.clear();
    for (const auto &entry : counts) {
      if (entry.second > 0) {
        counts_[entry.first] = entry.second;
      }
    }
  }

  /// Startup silence becomes "no console". Silence after a live console falls
  /// back to eager and clears the revision watermark.
  void tick(std::chrono::steady_clock::time_point now,
            std::chrono::steady_clock::duration detect_timeout,
            std::chrono::steady_clock::duration loss_timeout) {
    if (!console_live_.has_value()) {
      if (started_at_.has_value() && now - *started_at_ >= detect_timeout) {
        console_live_ = false;
      }
      return;
    }
    if (*console_live_ && last_demand_at_.has_value() && now - *last_demand_at_ >= loss_timeout) {
      console_live_ = false;
      applied_revision_ = 0;
      counts_.clear();
    }
  }

 private:
  void mark_live(std::chrono::steady_clock::time_point now) {
    last_demand_at_ = now;
    console_live_ = true;
  }

  std::unordered_map<std::string, uint32_t> counts_;
  uint64_t applied_revision_ = 0;
  std::optional<bool> console_live_;
  std::optional<std::chrono::steady_clock::time_point> last_demand_at_;
  std::optional<std::chrono::steady_clock::time_point> started_at_;
};

}  // namespace robot_bus
