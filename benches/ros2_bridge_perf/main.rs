//! ROS 2 ↔ robot-bus bridge performance harness.
//!
//! Sources live under `benches/ros2_bridge_perf/`.
//! Run: `just perf-ros2-bridge` or
//! `cargo run --release -p robot-bus-ros2-perf --bin ros2_bridge_perf`

#[path = "../robot_bus_perf/support.rs"]
mod support;

mod config;
mod pacing;
mod report;
mod rpc;
mod topics;

fn main() {
    use std::thread;
    use std::time::Duration;

    use rclrs::{CreateBasicExecutor, SpinOptions};
    use robot_bus::{Context, RobotBusBroker};
    use robot_bus_ros2::{
        BusQos, FibonacciActionMapper, Ros2Bridge, RosQos, SensorMsgsImageMapper,
        StdMsgsStringMapper, TriggerServiceMapper,
    };

    use config::MSG_HWM;
    use report::write_reports;
    use rpc::{
        bench_bus_to_ros_fibonacci, bench_bus_to_ros_trigger, bench_ros_to_bus_fibonacci,
        bench_ros_to_bus_trigger,
    };
    use support::{lock_broker, options_for, perf_broker_config};
    use topics::{
        bench_bus_to_ros_image, bench_bus_to_ros_string, bench_ros_to_bus_image,
        bench_ros_to_bus_string,
    };

    let _guard = lock_broker();
    let only = std::env::var("ROS2_BRIDGE_PERF_ONLY")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let run_string = only.is_empty() || only == "string" || only == "str";
    let run_image = only.is_empty() || only == "image" || only == "img";
    let run_trigger = only.is_empty() || only == "trigger" || only == "svc";
    let run_fibonacci = only.is_empty() || only == "fibonacci" || only == "fib";
    let transport = std::env::var("ROS2_BRIDGE_PERF_TRANSPORT").unwrap_or_else(|_| "tcp".into());
    assert!(
        matches!(transport.as_str(), "tcp" | "ipc" | "inproc"),
        "ROS2_BRIDGE_PERF_TRANSPORT must be tcp, ipc or inproc"
    );

    println!("starting RobotBusBroker…");
    let ctx = Context::new();
    let broker = RobotBusBroker::start_with_context(&ctx, perf_broker_config()).expect("broker");
    thread::sleep(Duration::from_millis(300));

    let bus_options = options_for(&broker, &transport).expect("broker endpoints");
    let builder = Ros2Bridge::new("ros2_bridge_perf").bus_options(bus_options.clone());
    let builder = if transport == "inproc" {
        builder.bus_context(&ctx)
    } else {
        builder
    };
    println!("Bus transport: {transport}");

    let qos_ros = RosQos::keep_last(MSG_HWM as u32).best_effort();
    // Match the ROS peer's default reliable Action endpoints in both directions.
    let qos_action = RosQos::keep_last(MSG_HWM as u32).reliable();
    let qos_bus = BusQos::depth(MSG_HWM as u32);
    let mut bridge = builder
        .from_ros("/perf/r2b/str", qos_ros)
        .to_bus("/perf/r2b/str", qos_bus)
        .mapper(StdMsgsStringMapper)
        .add()
        .from_bus("/perf/b2r/str", qos_bus)
        .to_ros("/perf/b2r/str", qos_ros)
        .mapper(StdMsgsStringMapper)
        .add()
        .from_ros("/perf/r2b/img", qos_ros)
        .to_bus("/perf/r2b/img", qos_bus)
        .mapper(SensorMsgsImageMapper)
        .add()
        .from_bus("/perf/b2r/img", qos_bus)
        .to_ros("/perf/b2r/img", qos_ros)
        .mapper(SensorMsgsImageMapper)
        .add()
        .service()
        .from_ros("/perf/r2b/trigger", qos_ros)
        .to_bus("/perf/r2b/trigger", qos_bus)
        .mapper(TriggerServiceMapper)
        .add()
        .service()
        .from_bus("/perf/b2r/trigger", qos_bus)
        .to_ros("/perf/b2r/trigger", qos_ros)
        .mapper(TriggerServiceMapper)
        .add()
        .action()
        .from_ros("/perf/r2b/fib", qos_action)
        .to_bus("/perf/r2b/fib", qos_bus)
        .mapper(FibonacciActionMapper)
        .add()
        .action()
        .from_bus("/perf/b2r/fib", qos_bus)
        .to_ros("/perf/b2r/fib", qos_action)
        .mapper(FibonacciActionMapper)
        .add()
        .build()
        .expect("bridge build");

    let bridge_thread = thread::Builder::new()
        .name("bridge_spin".into())
        .spawn(move || {
            let _ = bridge.spin();
        })
        .expect("bridge thread");

    let ros_ctx = rclrs::Context::default_from_env().expect("rclrs context");
    let mut ros_exec = ros_ctx.create_basic_executor();
    let ros_node = ros_exec
        .create_node("ros2_bridge_perf_peer")
        .expect("ros node");
    let ros_commands = std::sync::Arc::clone(ros_exec.commands());
    let ros_thread = thread::Builder::new()
        .name("ros_peer_spin".into())
        .spawn(move || {
            let _ = ros_exec.spin(SpinOptions::default());
        })
        .expect("ros spin");

    thread::sleep(Duration::from_millis(400));

    let mut results = Vec::new();
    if run_string {
        results.push(bench_ros_to_bus_string(&ros_node, &ctx, &bus_options));
        results.push(bench_bus_to_ros_string(&ros_node, &ctx, &bus_options));
    }
    if run_image {
        results.push(bench_ros_to_bus_image(&ros_node, &ctx, &bus_options));
        results.push(bench_bus_to_ros_image(&ros_node, &ctx, &bus_options));
    }
    if run_trigger {
        results.push(bench_ros_to_bus_trigger(&ros_node, &ctx, &bus_options));
        results.push(bench_bus_to_ros_trigger(&ros_node, &ctx, &bus_options));
    }
    if run_fibonacci {
        results.push(bench_ros_to_bus_fibonacci(&ros_node, &ctx, &bus_options));
        results.push(bench_bus_to_ros_fibonacci(&ros_node, &ctx, &bus_options));
    }

    ros_commands.halt_spinning();
    let _ = ros_thread.join();
    drop(bridge_thread);
    broker.stop().expect("stop broker");

    for r in &results {
        if let Some(note) = &r.note {
            println!("[{transport}/{}] SKIP: {note}", r.scenario);
        } else {
            println!(
                "[{transport}/{}] sent={} recv={} pub={:.0}/s sub={:.0}/s delivery={:.1}% p50={:.0}µs p99={:.0}µs",
                r.scenario,
                r.sent,
                r.received,
                r.publish_per_s,
                r.subscribe_per_s,
                r.delivery_pct,
                r.latency.p50_us,
                r.latency.p99_us,
            );
        }
    }

    write_reports(&results, &transport).expect("write reports");
}
