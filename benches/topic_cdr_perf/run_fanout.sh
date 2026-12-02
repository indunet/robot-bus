#!/usr/bin/env bash
# Run on one host in an isolated, sourced ROS 2 Humble environment.
set -euo pipefail

if [[ $# != 3 ]]; then
  echo "usage: bash $0 <robot_bus_perf> <ros2_perf_bench> <new-output-directory>" >&2
  exit 2
fi
bus_bin=$(realpath "$1")
ros_bin=$(realpath "$2")
if [[ ! -x "$bus_bin" || ! -x "$ros_bin" || "${ROS_DISTRO:-}" != humble ]]; then
  echo "source Humble and its benchmark overlay, and supply both Release binaries" >&2
  exit 2
fi
repo="$(cd "$(dirname "$0")/../.." && pwd)"
read -r -a workloads <<< "${TOPIC_CDR_FANOUT_WORKLOADS:-64:10000 921600:10 921600:30}"
read -r -a counts <<< "${TOPIC_CDR_FANOUT_COUNTS:-1 2 4 8}"
rounds="${TOPIC_CDR_FANOUT_ROUNDS:-3}"
seconds="${TOPIC_CDR_FANOUT_SECONDS:-3}"
[[ "$rounds" =~ ^[1-9][0-9]*$ && "$seconds" =~ ^[1-9][0-9]*$ ]]
(( ${#counts[@]} && ${#workloads[@]} ))
declare -A seen
for n in "${counts[@]}"; do
  [[ "$n" =~ ^[1-9][0-9]*$ && ! ${seen[$n]+set} ]]
  seen[$n]=1
done
for workload in "${workloads[@]}"; do
  [[ "$workload" =~ ^[1-9][0-9]*:[1-9][0-9]*$ && ! ${seen[$workload]+set} ]]
  seen[$workload]=1
done

mkdir -p "$(dirname "$3")"
mkdir "$3"
cd "$3"
cp "$repo/benches/ros2_perf/config/fastdds_shm_sensor.xml" fastdds_shm.xml
printf '%s\n' "${workloads[@]}" > workloads.txt
printf '%s\n' "${counts[@]}" > subscribers.txt
printf '%s\n' "$rounds" > rounds.txt
printf '%s\n' "$seconds" > seconds.txt

export TOPIC_CDR_FANOUT_SECONDS="$seconds"
export ROBOT_BUS_PERF_ONLY=cdr-fanout ROS2_PERF_ONLY=cdr-fanout
export ROS2_PERF_MODE=shm ROS2_PERF_EXECUTOR_THREADS=1
export RMW_IMPLEMENTATION=rmw_fastrtps_cpp ROS_DOMAIN_ID="${ROS_DOMAIN_ID:-128}" ROS_LOCALHOST_ONLY=0
export FASTRTPS_DEFAULT_PROFILES_FILE="$PWD/fastdds_shm.xml"
export RMW_FASTRTPS_PUBLICATION_MODE=SYNCHRONOUS
unset RMW_FASTRTPS_USE_QOS_FROM_XML

{
  date -Iseconds
  git -C "$repo" rev-parse HEAD
  git -C "$repo" status --short
  git -C "$repo" diff --binary HEAD
  sha256sum "$bus_bin" "$ros_bin" fastdds_shm.xml "$repo"/benches/topic_cdr_perf/*fanout*
  uname -a
  cat /etc/os-release
  lscpu
  awk '/^Cpus_allowed_list:/' /proc/self/status
  cat /sys/fs/cgroup/{cpuset.cpus.effective,cpu.max,memory.max} 2>/dev/null || true
  df -h /dev/shm
  rustc --version || true
  c++ --version || true
  dpkg-query -W ros-humble-fastrtps ros-humble-rclcpp ros-humble-rmw-fastrtps-cpp || true
  env | LC_ALL=C sort | awk '/^(TOPIC_CDR_FANOUT_|ROBOT_BUS_PERF_|ROS2_PERF_|ROS_|RMW_)/'
} > environment.log

udp_out() {
  awk '$1 == "Udp:" && $2 != "InDatagrams" {print $5}' /proc/net/snmp
}

printf 'round\tpayload\trate\tsubscribers\thistory\tworkload\tstart\tend\tudp_out\texit\n' > execution.tsv
for ((round = 1; round <= rounds; round++)); do
  if ((round % 2 == 1)); then paths=(bus shm); else paths=(shm bus); fi
  for workload in "${workloads[@]}"; do
    payload="${workload%:*}"
    rate="${workload#*:}"
    if ((payload <= 64)); then history=2048; else history=8; fi
    for n in "${counts[@]}"; do
      for path in "${paths[@]}"; do
        start=$(date -Iseconds)
        before=$(udp_out)
        status=0
        log="round-$round-p$payload-r$rate-n$n-$path.log"
        bin="$bus_bin"
        if [[ "$path" == shm ]]; then bin="$ros_bin"; fi
        TOPIC_CDR_FANOUT_RATE="$rate" TOPIC_CDR_FANOUT_SUBSCRIBERS="$n" \
          ROBOT_BUS_PERF_MSG_HWM="$history" ROS2_PERF_MSG_HISTORY="$history" \
          ROBOT_BUS_PERF_PAYLOAD_BYTES="$payload" ROS2_PERF_PAYLOAD_BYTES="$payload" \
          timeout "$((seconds * 3 + 60))" "$bin" > "$log" 2>&1 || status=$?
        printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$round" "$payload" "$rate" "$n" \
          "$history" "$path" "$start" "$(date -Iseconds)" "$(($(udp_out) - before))" "$status" >> execution.tsv
        printf 'round=%s payload=%s rate=%s subscribers=%s path=%s exit=%s\n' \
          "$round" "$payload" "$rate" "$n" "$path" "$status"
        if ((status != 0)); then exit "$status"; fi
      done
    done
  done
done
