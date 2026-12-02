#pragma once

#include <chrono>
#include <condition_variable>
#include <cstddef>
#include <deque>
#include <functional>
#include <memory>
#include <mutex>
#include <thread>
#include <utility>
#include <vector>

namespace robot_bus {

/// Fixed-size worker pool with a bounded queue, used for bridged RPC work (e.g. one
/// job per ROS action goal) instead of an unbounded `std::thread(...).detach()` per call.
///
/// The destructor stops accepting jobs, lets the workers drain what is already queued,
/// then joins them. Jobs must keep everything they touch alive themselves (capture
/// `shared_ptr`s, never raw pointers).
class BridgeWorkerPool {
 public:
  explicit BridgeWorkerPool(std::size_t threads = 4, std::size_t capacity = 64)
      : capacity_(capacity == 0 ? 1 : capacity) {
    if (threads == 0) threads = 1;
    workers_.reserve(threads);
    for (std::size_t i = 0; i < threads; ++i) {
      workers_.emplace_back([this] { run(); });
    }
  }

  BridgeWorkerPool(const BridgeWorkerPool &) = delete;
  BridgeWorkerPool &operator=(const BridgeWorkerPool &) = delete;

  ~BridgeWorkerPool() {
    {
      std::lock_guard<std::mutex> lock(mutex_);
      stopped_ = true;
    }
    cv_.notify_all();
    for (auto &worker : workers_) {
      if (worker.joinable()) worker.join();
    }
  }

  /// Queue `job`. Returns false (job not queued) when the queue is full or the pool stopped.
  bool try_submit(std::function<void()> job) {
    {
      std::lock_guard<std::mutex> lock(mutex_);
      if (stopped_ || queue_.size() >= capacity_) return false;
      queue_.push_back(std::move(job));
    }
    cv_.notify_one();
    return true;
  }

 private:
  void run() {
    for (;;) {
      std::function<void()> job;
      {
        std::unique_lock<std::mutex> lock(mutex_);
        cv_.wait(lock, [this] { return stopped_ || !queue_.empty(); });
        if (queue_.empty()) return;  // stopped and drained
        job = std::move(queue_.front());
        queue_.pop_front();
      }
      try {
        job();
      } catch (...) {
      }
    }
  }

  const std::size_t capacity_;
  std::mutex mutex_;
  std::condition_variable cv_;
  std::deque<std::function<void()>> queue_;
  bool stopped_ = false;
  std::vector<std::thread> workers_;
};

/// `now + secs` as a steady-clock deadline (`secs <= 0` yields an already-expired deadline).
inline std::chrono::steady_clock::time_point bridge_deadline(double secs) {
  using clock = std::chrono::steady_clock;
  return clock::now() + std::chrono::duration_cast<clock::duration>(
                            std::chrono::duration<double>(secs > 0.0 ? secs : 0.0));
}

/// Seconds left until `deadline`, never below 1 ms so a bus call still gets a real timeout.
inline double bridge_remaining_secs(std::chrono::steady_clock::time_point deadline) {
  const auto left = std::chrono::duration<double>(deadline - std::chrono::steady_clock::now());
  return left.count() > 0.001 ? left.count() : 0.001;
}

/// Fixed set of bus clients shared by the calls of one ROS→bus route.
///
/// A bus client serialises calls on its single socket, so one client per route means one
/// call in flight per route. With `.concurrency(n)` the route owns `n` clients; a call
/// checks one out for its duration and waits (up to its deadline) when all are in use.
/// Leases keep the pool alive through `shared_ptr`-captured owners; destroy the pool only
/// after every lease is gone.
template <typename Client>
class BridgeClientPool {
 public:
  class Lease {
   public:
    Lease() = default;
    Lease(BridgeClientPool *pool, std::shared_ptr<Client> client)
        : pool_(pool), client_(std::move(client)) {}
    Lease(const Lease &) = delete;
    Lease &operator=(const Lease &) = delete;
    Lease(Lease &&o) noexcept : pool_(o.pool_), client_(std::move(o.client_)) { o.pool_ = nullptr; }
    Lease &operator=(Lease &&o) noexcept {
      if (this != &o) {
        reset();
        pool_ = o.pool_;
        client_ = std::move(o.client_);
        o.pool_ = nullptr;
      }
      return *this;
    }
    ~Lease() { reset(); }

    explicit operator bool() const { return client_ != nullptr; }
    Client *operator->() const { return client_.get(); }
    Client &operator*() const { return *client_; }

   private:
    void reset() {
      if (pool_ && client_) pool_->release(std::move(client_));
      pool_ = nullptr;
      client_.reset();
    }
    BridgeClientPool *pool_ = nullptr;
    std::shared_ptr<Client> client_;
  };

  explicit BridgeClientPool(std::vector<std::shared_ptr<Client>> clients)
      : free_(std::move(clients)) {}

  BridgeClientPool(const BridgeClientPool &) = delete;
  BridgeClientPool &operator=(const BridgeClientPool &) = delete;

  /// Empty lease (`!lease`) when no client frees up before `deadline`.
  Lease acquire(std::chrono::steady_clock::time_point deadline) {
    std::unique_lock<std::mutex> lock(mutex_);
    if (!cv_.wait_until(lock, deadline, [this] { return !free_.empty(); })) return Lease();
    auto client = std::move(free_.back());
    free_.pop_back();
    return Lease(this, std::move(client));
  }

 private:
  void release(std::shared_ptr<Client> client) {
    {
      std::lock_guard<std::mutex> lock(mutex_);
      free_.push_back(std::move(client));
    }
    cv_.notify_one();
  }

  std::mutex mutex_;
  std::condition_variable cv_;
  std::vector<std::shared_ptr<Client>> free_;
};

}  // namespace robot_bus
