//! Robot Bus performance harness. Writes Markdown reports under `bench-results/`.
//!
//! Sources live under `benches/robot_bus_perf/`.
//! Run: `just perf` or `cargo run --release --bin robot_bus_perf`

#[path = "federation.rs"]
mod federation;
mod fanout;
#[path = "native.rs"]
mod native;
#[path = "pacing.rs"]
mod pacing;
#[path = "support.rs"]
mod support;
#[path = "ws.rs"]
mod ws;

use std::thread;
use std::time::Duration;

use robot_bus::{Context};
use robot_bus::{RobotBusBroker};
use support::{
    ScenarioResult, env_summary, lock_broker, options_for, perf_broker_config, write_report,
};

use federation::bench_federation;
use native::{bench_action, bench_pubsub, bench_service};
use pacing::{act_iters, svc_iters};
use ws::{bench_ws_action, bench_ws_publish, bench_ws_service, bench_ws_subscribe};

fn perf_only() -> String {
    std::env::var("ROBOT_BUS_PERF_ONLY")
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Diagnostic: `ROBOT_BUS_PERF_IO_THREADS` sets the I/O threads of the shared context the
/// broker (and, unless separated, every node) runs in. The default is libzmq's one.
fn perf_context() -> Context {
    match std::env::var("ROBOT_BUS_PERF_IO_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        Some(threads) => Context::with_io_threads(threads),
        None => Context::new(),
    }
}

fn main() {
    let _guard = lock_broker();
    let only = perf_only();
    if only == "cdr-fanout" {
        // Diagnostics can narrow this to one path, e.g. `ROBOT_BUS_PERF_FANOUT_TRANSPORTS=tcp`.
        let selected = std::env::var("ROBOT_BUS_PERF_FANOUT_TRANSPORTS").ok();
        // `TOPIC_CDR_FANOUT_NODE_CONTEXTS=separate`: the publisher and every subscriber have a
        // ZeroMQ context of their own, and tcp/ipc use a broker from `RobotBusBroker::start`
        // (its private context and default I/O threads), as separate processes would. inproc
        // needs one shared context, so it always runs shared.
        let separate =
            std::env::var("TOPIC_CDR_FANOUT_NODE_CONTEXTS").as_deref() == Ok("separate");
        let ctx = perf_context();
        for transport in ["tcp", "ipc", "inproc"] {
            if selected
                .as_deref()
                .is_some_and(|list| !list.split(',').any(|name| name.trim() == transport))
            {
                continue;
            }
            let broker = if separate && transport != "inproc" {
                RobotBusBroker::start(perf_broker_config())
            } else {
                RobotBusBroker::start_with_context(&ctx, perf_broker_config())
            }
            .expect("start broker");
            let options = options_for(&broker, transport).expect("transport options");
            fanout::run(&ctx, transport, &options).expect("fan-out trial");
            broker.stop().expect("stop broker");
        }
        return;
    }
    let cdr = only == "cdr-topic";
    let only_message = cdr || matches!(only.as_str(), "message" | "msg" | "pubsub" | "pub/sub");
    let only_federation = matches!(only.as_str(), "federation" | "fed" | "federated");
    let only_local = matches!(only.as_str(), "local");
    let skip_rpc = only_message;
    let run_local = !only_federation;
    let run_federation = !only_local && !cdr;
    let svc_iters = svc_iters();
    let act_iters = act_iters();
    if cdr {
        println!(
            "RAW payload {}",
            serde_json::json!({
                "format": "cdr", "data_bytes": pacing::payload_len(), "prefix": pacing::cdr_prefix(),
            })
        );
    } else if skip_rpc {
        println!("ROBOT_BUS_PERF_ONLY=message — skipping service/action");
    } else {
        println!("service iters={svc_iters} action iters={act_iters}");
    }
    let mut results: Vec<ScenarioResult> = Vec::new();

    if run_local {
        println!("starting RobotBusBroker (bind_all + ws)…");
        let ctx = perf_context();
        let broker =
            RobotBusBroker::start_with_context(&ctx, perf_broker_config()).expect("start broker");
        thread::sleep(Duration::from_millis(300));

        for transport in ["tcp", "ipc", "inproc"] {
            println!("=== {transport} ===");
            match options_for(&broker, transport) {
                Ok(options) => {
                    record_result(&mut results, bench_pubsub(&ctx, transport, &options, cdr));
                    if !skip_rpc {
                        record_result(
                            &mut results,
                            bench_service(&ctx, transport, &options, svc_iters),
                        );
                        record_result(
                            &mut results,
                            bench_action(&ctx, transport, &options, act_iters),
                        );
                    }
                }
                Err(err) => {
                    for scenario in ["message pub/sub", "service call", "action send_goal"] {
                        if !skip_rpc || scenario == "message pub/sub" {
                            record_result(
                                &mut results,
                                ScenarioResult::skipped(transport, scenario, err.to_string()),
                            );
                        }
                    }
                }
            }
        }

        if !cdr {
            let ws_url = broker.api_url();
            println!("=== ws ({ws_url}) ===");
            record_result(&mut results, bench_ws_publish(&broker, &ws_url));
            record_result(&mut results, bench_ws_subscribe(&broker, &ws_url));
            if !skip_rpc {
                record_result(&mut results, bench_ws_service(&broker, &ws_url, svc_iters));
                record_result(&mut results, bench_ws_action(&broker, &ws_url, act_iters));
            }
        }

        broker.stop().expect("stop broker");
    } else {
        println!("ROBOT_BUS_PERF_ONLY=federation — skipping local tcp/ipc/inproc/ws");
    }

    if run_federation {
        println!("=== federation (tcp A→B) ===");
        for result in bench_federation(skip_rpc) {
            record_result(&mut results, result);
        }
    }

    if cdr
        || std::env::var("ROBOT_BUS_PERF_SKIP_REPORT")
            .map(|v| !v.is_empty() && v != "0")
            .unwrap_or(false)
    {
        println!("Skipping benchmark report generation");
        return;
    }

    let path = write_report(&results, &env_summary()).expect("write report");
    println!("wrote {} (and bench-results/en/perf-report.md)", path.display());
}

fn record_result(results: &mut Vec<ScenarioResult>, r: ScenarioResult) {
    println!(
        "RAW result {}",
        serde_json::json!({
            "transport": r.transport, "scenario": r.scenario, "sent": r.sent, "received": r.received,
            "elapsed_ns": r.elapsed.as_nanos() as u64, "publish_per_s": r.publish_per_s,
            "subscribe_per_s": r.subscribe_per_s, "delivery_pct": r.delivery_pct,
            "latency_count": r.latency.count, "p50_us": r.latency.p50_us, "p99_us": r.latency.p99_us, "note": r.note,
            "rpc_samples_ns": if r.kind == support::ScenarioKind::Rpc { r.latency.samples_ns.as_slice() } else { &[] },
        })
    );
    if let Some(note) = &r.note {
        println!("[{}/{}] SKIP: {note}", r.transport, r.scenario);
    } else if r.kind == support::ScenarioKind::Message {
        println!(
            "[{}/{}] sent={} recv={} pub={:.0}/s sub={:.0}/s delivery={:.1}% p50={:.0}µs p99={:.0}µs",
            r.transport,
            r.scenario,
            r.sent,
            r.received,
            r.publish_per_s,
            r.subscribe_per_s,
            r.delivery_pct,
            r.latency.p50_us,
            r.latency.p99_us,
        );
    } else {
        println!(
            "[{}/{}] n={} got={} {:.0}/s p50={:.0}µs p99={:.0}µs",
            r.transport,
            r.scenario,
            r.sent,
            r.received,
            r.subscribe_per_s,
            r.latency.p50_us,
            r.latency.p99_us,
        );
    }
    results.push(r);
}
