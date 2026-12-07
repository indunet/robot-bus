//! Opt-in `.lazy()` ROS2→bus topic subscribe (requires sourced ROS 2).
//!
//! Run: `cargo test --features ws,ros2 --test ros2_bridge -- --nocapture`

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::common::{ephemeral_robot_bus_config, lock_brokers};
use rclrs::CreateBasicExecutor;
use robot_bus::RobotBusBroker;
use robot_bus::std_msgs::msg::v1::String as BusString;
use robot_bus::{Node, NodeOptions};
use robot_bus_ros2::{BusQos, Ros2Bridge, RosQos, StdMsgsStringMapper, TypedTopicMapper};
use robot_bus_ros2::{CONSOLE_DETECT_TIMEOUT, LAZY_UNSUBSCRIBE_DELAY};

fn node_options_from_broker(broker: &RobotBusBroker) -> NodeOptions {
    NodeOptions {
        message_xsub: Some(broker.message.xsub_bind.clone()),
        message_xpub: Some(broker.message.xpub_bind.clone()),
        service_frontend: Some(broker.service.frontend_bind.clone()),
        service_backend: Some(broker.service.backend_bind.clone()),
        action_frontend: Some(broker.action.frontend_bind.clone()),
        action_backend: Some(broker.action.backend_bind.clone()),
        ..NodeOptions::default()
    }
}

fn console_on_config() -> robot_bus::RobotBusConfig {
    let mut config = ephemeral_robot_bus_config();
    config.console.enabled = true;
    config.console.tank_enabled = false;
    config
}

fn ros_qos() -> RosQos {
    RosQos::keep_last(10).reliable()
}

fn bus_qos() -> BusQos {
    BusQos::stream()
}

fn drain_bridge(bridge: &mut Ros2Bridge, n: usize) {
    for _ in 0..n {
        let _ = bridge.spin_once(Duration::from_millis(20));
    }
}

fn wait_until(bridge: &mut Ros2Bridge, timeout: Duration, pred: impl Fn(&Ros2Bridge) -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if pred(bridge) {
            return;
        }
        assert!(Instant::now() < deadline, "timeout waiting for lazy state");
        let _ = bridge.spin_once(Duration::from_millis(20));
    }
}

#[test]
fn eager_has_ros_subscription_at_build() {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(ephemeral_robot_bus_config()).expect("broker");
    let opts = node_options_from_broker(&broker);
    let topic = format!("/lazy_eager_{}", std::process::id());

    let bridge = Ros2Bridge::new(format!("eager_bridge_{}", std::process::id()))
        .bus_options(opts)
        .from_ros(&topic, ros_qos())
        .to_bus(&topic, bus_qos())
        .mapper(StdMsgsStringMapper)
        .add()
        .build()
        .expect("build");

    assert!(
        bridge.has_ros_subscription(&topic),
        "eager ROS2→bus must subscribe at build"
    );

    broker.stop().expect("stop");
}

#[test]
fn lazy_waits_for_bus_subscriber_then_tears_down() {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(console_on_config()).expect("broker");
    let opts = node_options_from_broker(&broker);
    let topic = format!("/lazy_cam_{}", std::process::id());

    let mut bridge = Ros2Bridge::new(format!("lazy_bridge_{}", std::process::id()))
        .bus_options(opts.clone())
        .from_ros(&topic, ros_qos())
        .to_bus(&topic, bus_qos())
        .mapper(StdMsgsStringMapper)
        .lazy()
        .add()
        .build()
        .expect("build");

    assert!(
        !bridge.has_ros_subscription(&topic),
        "lazy route must not subscribe at build"
    );
    drain_bridge(&mut bridge, 10);
    assert!(
        !bridge.has_ros_subscription(&topic),
        "lazy route stays off with zero bus subscribers"
    );

    let received: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let received_cb = Arc::clone(&received);
    let mut listener = Node::with_options("lazy_listener", opts.clone());
    let sub = listener
        .create_subscription_raw(
            &topic,
            Arc::new(move |payload| {
                received_cb.lock().expect("lock").push(payload.to_vec());
            }),
            None,
        )
        .expect("bus sub");

    wait_until(&mut bridge, Duration::from_secs(3), |b| {
        b.has_ros_subscription(&topic)
    });

    let mut listener2 = Node::with_options("lazy_listener_2", opts);
    let sub2 = listener2
        .create_subscription_raw(&topic, Arc::new(|_| {}), None)
        .expect("bus sub 2");
    drain_bridge(&mut bridge, 15);
    let _ = listener.spin_once(Some(Duration::from_millis(20)));
    let _ = listener2.spin_once(Some(Duration::from_millis(20)));
    assert!(
        bridge.has_ros_subscription(&topic),
        "second subscriber must keep the ROS sub alive"
    );

    listener.destroy_subscription(sub).expect("destroy 1");
    drain_bridge(&mut bridge, 20);
    assert!(
        bridge.has_ros_subscription(&topic),
        "remaining subscriber still needs the ROS sub"
    );

    listener2.destroy_subscription(sub2).expect("destroy 2");
    let tore_down_at = Instant::now();
    let hold_until = Instant::now() + Duration::from_millis(1000);
    while Instant::now() < hold_until {
        let _ = bridge.spin_once(Duration::from_millis(20));
    }
    assert!(
        bridge.has_ros_subscription(&topic),
        "ROS sub must stay up during the unsubscribe delay"
    );
    wait_until(
        &mut bridge,
        LAZY_UNSUBSCRIBE_DELAY + Duration::from_secs(2),
        |b| !b.has_ros_subscription(&topic),
    );
    assert!(
        tore_down_at.elapsed() + Duration::from_millis(500) >= LAZY_UNSUBSCRIBE_DELAY,
        "tore the ROS sub down before the unsubscribe delay"
    );

    drop(received.lock().expect("lock"));
    broker.stop().expect("stop");
}

#[test]
fn lazy_and_eager_routes_independent_at_runtime() {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(console_on_config()).expect("broker");
    let opts = node_options_from_broker(&broker);
    let eager = format!("/lazy_mix_eager_{}", std::process::id());
    let lazy = format!("/lazy_mix_lazy_{}", std::process::id());

    let mut bridge = Ros2Bridge::new(format!("mix_bridge_{}", std::process::id()))
        .bus_options(opts)
        .from_ros(&eager, ros_qos())
        .to_bus(&eager, bus_qos())
        .mapper(StdMsgsStringMapper)
        .add()
        .from_ros(&lazy, ros_qos())
        .to_bus(&lazy, bus_qos())
        .mapper(StdMsgsStringMapper)
        .lazy()
        .add()
        .build()
        .expect("build");

    assert!(bridge.has_ros_subscription(&eager));
    assert!(!bridge.has_ros_subscription(&lazy));
    drain_bridge(&mut bridge, 5);
    assert!(bridge.has_ros_subscription(&eager));
    assert!(!bridge.has_ros_subscription(&lazy));

    broker.stop().expect("stop");
}

#[test]
fn no_console_lazy_stays_off_until_a_subscriber() {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(ephemeral_robot_bus_config()).expect("broker");
    let opts = node_options_from_broker(&broker);
    let topic = format!("/lazy_noconsole_{}", std::process::id());

    let mut bridge = Ros2Bridge::new(format!("noconsole_bridge_{}", std::process::id()))
        .bus_options(opts.clone())
        .from_ros(&topic, ros_qos())
        .to_bus(&topic, bus_qos())
        .mapper(StdMsgsStringMapper)
        .lazy()
        .add()
        .build()
        .expect("build");

    assert!(!bridge.has_ros_subscription(&topic));
    // The graph plane still publishes demand when the console HTTP server is off,
    // so the route must not fall back to an eager ROS subscription.
    let deadline = Instant::now() + CONSOLE_DETECT_TIMEOUT + Duration::from_secs(1);
    while Instant::now() < deadline {
        let _ = bridge.spin_once(Duration::from_millis(20));
        assert!(
            !bridge.has_ros_subscription(&topic),
            "lazy route subscribed with no bus subscriber"
        );
    }

    let mut listener = Node::with_options("noconsole_listener", opts);
    let _sub = listener
        .create_subscription_raw(&topic, Arc::new(|_| {}), None)
        .expect("bus sub");
    wait_until(&mut bridge, Duration::from_secs(3), |b| {
        b.has_ros_subscription(&topic)
    });

    broker.stop().expect("stop");
}

/// A bridge with only ROS→bus routes has nothing for the bus node to poll. `spin_once`
/// must still wait out the caller's timeout (instead of returning immediately and
/// leaving the caller's loop to burn a core) and must not clamp it to one slice.
#[test]
fn publish_only_bridge_spin_once_waits_for_timeout() {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(ephemeral_robot_bus_config()).expect("broker");
    let opts = node_options_from_broker(&broker);
    let topic = format!("/spin_wait_{}", std::process::id());

    let mut bridge = Ros2Bridge::new(format!("spin_wait_bridge_{}", std::process::id()))
        .bus_options(opts)
        .from_ros(&topic, ros_qos())
        .to_bus(&topic, bus_qos())
        .mapper(StdMsgsStringMapper)
        .add()
        .build()
        .expect("build");

    let started = std::time::Instant::now();
    let mut calls = 0u32;
    while started.elapsed() < Duration::from_millis(300) {
        bridge
            .spin_once(Duration::from_millis(50))
            .expect("spin_once");
        calls += 1;
    }
    // ~6 calls expected; a hot loop would make thousands.
    assert!(
        calls <= 12,
        "spin_once returned early {calls} times in 300ms"
    );

    let long = std::time::Instant::now();
    bridge
        .spin_once(Duration::from_millis(200))
        .expect("spin_once");
    assert!(
        long.elapsed() >= Duration::from_millis(180),
        "spin_once(200ms) returned after {:?}",
        long.elapsed()
    );

    broker.stop().expect("stop");
}

#[test]
fn lazy_forwards_after_bus_subscribe() {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(console_on_config()).expect("broker");
    let opts = node_options_from_broker(&broker);
    let topic = format!("/lazy_fwd_{}", std::process::id());

    let mut bridge = Ros2Bridge::new(format!("fwd_bridge_{}", std::process::id()))
        .bus_options(opts.clone())
        .from_ros(&topic, ros_qos())
        .to_bus(&topic, bus_qos())
        .mapper(StdMsgsStringMapper)
        .lazy()
        .add()
        .build()
        .expect("build");

    let got: Arc<Mutex<Option<BusString>>> = Arc::new(Mutex::new(None));
    let got_cb = Arc::clone(&got);
    let mut listener = Node::with_options("fwd_listener", opts);
    let _sub = listener
        .create_subscription::<BusString, _>(
            &topic,
            move |msg: BusString| {
                *got_cb.lock().expect("lock") = Some(msg);
            },
            None,
        )
        .expect("typed sub");

    wait_until(&mut bridge, Duration::from_secs(3), |b| {
        b.has_ros_subscription(&topic)
    });

    let ctx = rclrs::Context::default_from_env().expect("ROS context");
    let mut exec = ctx.create_basic_executor();
    let node = exec
        .create_node(format!("fwd_talker_{}", std::process::id()).as_str())
        .expect("ros talker");
    let mapper = StdMsgsStringMapper;
    let publisher = node
        .create_publisher::<ros_env::std_msgs::msg::String>(topic.as_str())
        .expect("ros typed pub");
    let bus = BusString {
        data: "hello-lazy".into(),
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let ros_msg = mapper.bus_to_ros(bus.clone()).expect("bus_to_ros");
        let _ = publisher.publish(ros_msg);
        let _ = exec.spin(rclrs::SpinOptions::spin_once().timeout(Duration::from_millis(20)));
        let _ = bridge.spin_once(Duration::from_millis(20));
        let _ = listener.spin_once(Some(Duration::from_millis(20)));
        if got
            .lock()
            .expect("lock")
            .as_ref()
            .is_some_and(|m| m.data == "hello-lazy")
        {
            break;
        }
        assert!(Instant::now() < deadline, "lazy bridge never forwarded");
    }

    broker.stop().expect("stop");
}
