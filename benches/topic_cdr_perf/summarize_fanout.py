#!/usr/bin/env python3
"""Validate raw fan-out runs and write a CSV summary to stdout."""

import argparse
import csv
import itertools
import json
import math
import statistics
import sys
from collections import defaultdict
from pathlib import Path

CPU_FIELDS = ("process_cpu_pct", "publisher_cpu_pct", "other_threads_cpu_pct")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def percentile_us(values, percent):
    return sorted(values)[math.ceil(len(values) * percent / 100) - 1] / 1000 if values else None


def summarize_trial(trial, payload, rate, n, seconds):
    prefix = [0, 1] + [0] * 10 + list(payload.to_bytes(4, "little"))
    require((trial["data_bytes"], trial["target_hz"], trial["prefix"]) == (payload, rate, prefix),
            "unexpected CDR fixture or target rate")
    sent = trial["sent_ns"]
    start, end, settled = (trial[k] for k in ("start_ns", "send_end_ns", "settled_ns"))
    require(len(sent) == rate * seconds and start < end < settled and
            start <= sent[0] <= sent[-1] <= end and
            all(a <= b for a, b in zip(sent, sent[1:])), "invalid send window")
    require(len(trial["readers"]) == n, "wrong number of subscribers")
    received, during, arrivals = [], [], []
    duplicates = 0
    for reader in trial["readers"]:
        times = reader["arrivals_ns"]
        require(reader["invalid"] == 0 and reader["duplicates"] >= 0 and len(times) == len(sent),
                "invalid subscriber observations")
        require(all(t == 0 or t >= published for t, published in zip(times, sent)),
                "callback precedes publish")
        duplicates += reader["duplicates"]
        during.append(sum(0 < t <= end for t in times))
        received.append(sum(0 < t <= settled for t in times))
        arrivals.append(times)
    complete = []
    for published, callbacks in zip(sent, zip(*arrivals)):
        last = max(callbacks)
        if min(callbacks) > 0 and last <= settled:
            complete.append(last - published)

    elapsed = (end - start) / 1e9
    send_hz, min_recv_hz = len(sent) / elapsed, min(during) / elapsed
    min_delivery = 100 * min(received) / len(sent)
    all_delivery = 100 * len(complete) / len(sent)
    process_cpu = trial.get("process_cpu_ns")
    publisher_cpu = trial.get("publisher_cpu_ns")
    cpu_pct = (None,) * len(CPU_FIELDS)
    if process_cpu is not None or publisher_cpu is not None:
        require(type(process_cpu) is int and type(publisher_cpu) is int and
                0 <= publisher_cpu <= process_cpu, "invalid CPU time")
        cpu_pct = tuple(100 * value / (end - start)
                        for value in (process_cpu, publisher_cpu, process_cpu - publisher_cpu))
    return {
        "send_hz": send_hz,
        "min_recv_hz": min_recv_hz,
        "min_delivery_pct": min_delivery,
        "all_delivery_pct": all_delivery,
        "all_p50_us": percentile_us(complete, 50),
        "all_p99_us": percentile_us(complete, 99),
        "complete_samples": len(complete),
        "duplicates": duplicates,
        "passed": min(send_hz, min_recv_hz) >= rate * 0.90 and all_delivery >= 99,
        **dict(zip(CPU_FIELDS, cpu_pct)),
    }


def load(root):
    def lines(name):
        return (root / name).read_text().splitlines()

    settings = [tuple(map(int, line.split(":"))) for line in lines("workloads.txt")]
    counts = list(map(int, lines("subscribers.txt")))
    rounds = int(lines("rounds.txt")[0])
    seconds = int(lines("seconds.txt")[0])
    paths = {"bus": {"tcp", "ipc", "inproc"}, "shm": {"shm"}}
    expected = {
        (rnd, payload, rate, n, path)
        for rnd, (payload, rate), n, path in
        itertools.product(range(1, rounds + 1), settings, counts, paths)
    }
    groups = defaultdict(list)
    with (root / "execution.tsv").open() as index:
        for row in csv.DictReader(index, delimiter="\t"):
            rnd, payload, rate, n = (int(row[key]) for key in ("round", "payload", "rate", "subscribers"))
            path = row["workload"]
            run = (rnd, payload, rate, n, path)
            require(run in expected, f"unexpected or repeated run: {run}")
            expected.remove(run)
            require(int(row["exit"]) == 0, f"failed run: {run}")
            require(path != "shm" or int(row["udp_out"]) == 0, f"UDP traffic during SHM run: {run}")
            require(int(row["history"]) == (2048 if payload <= 64 else 8), f"unexpected history: {run}")
            log = root / f"round-{rnd}-p{payload}-r{rate}-n{n}-{path}.log"
            records = [json.loads(line[11:]) for line in log.read_text().splitlines()
                       if line.startswith("RAW fanout ")]
            require(len(records) == len(paths[path]) and
                    {record["transport"] for record in records} == paths[path],
                    f"unexpected set of transport records: {log.name}")
            for trial in records:
                key = (payload, rate, n, trial["transport"])
                try:
                    groups[key].append(summarize_trial(trial, payload, rate, n, seconds))
                except ValueError as exc:
                    raise ValueError(f"{log.name} {trial['transport']}: {exc}") from exc
    require(not expected, f"missing runs: {sorted(expected)}")
    return groups, rounds


def statistic(trials, name, op=statistics.median):
    values = [trial[name] for trial in trials]
    return op(values) if None not in values else None


def write_summary(groups, rounds, stream):
    summary = []
    for (payload, rate, n, path), trials in sorted(groups.items()):
        baseline = groups[(payload, rate, n, "shm")]
        row = dict(payload_bytes=payload, target_hz=rate, subscribers=n, transport=path)
        for field in ("send_hz", "min_recv_hz", "min_delivery_pct", "all_delivery_pct",
                      "all_p50_us", "all_p99_us", "complete_samples", "duplicates", *CPU_FIELDS):
            row[field] = statistic(trials, field)
        for field in ("all_p50_us", "all_p99_us", *CPU_FIELDS):
            row[field + "_min"] = statistic(trials, field, min)
            row[field + "_max"] = statistic(trials, field, max)
            shm = statistic(baseline, field)
            row[field + "_vs_shm"] = row[field] / shm if shm and row[field] is not None else None
        row["passed_rounds"] = f"{sum(t['passed'] for t in trials)}/{rounds}"
        summary.append(row)
    if summary:
        writer = csv.DictWriter(stream, fieldnames=summary[0].keys())
        writer.writeheader()
        writer.writerows(summary)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_directory", type=Path)
    args = parser.parse_args()
    try:
        write_summary(*load(args.run_directory), sys.stdout)
    except (OSError, KeyError, ValueError) as exc:
        parser.exit(1, f"fan-out validation failed: {exc}\n")


if __name__ == "__main__":
    main()
