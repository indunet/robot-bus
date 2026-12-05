//! Builtin Trigger service bridge smoke (ROS ↔ bus) under sourced ROS 2.
//!
//! Run: `cargo test --features ws,ros2 --test ros2_bridge -- --nocapture`

use std::thread;
use std::time::{Duration, Instant};

use crate::common::{ephemeral_robot_bus_config, lock_brokers};
use rclrs::CreateBasicExecutor;
use robot_bus::RobotBusBroker;
use robot_bus::std_srvs::srv::v1::{Trigger, TriggerRequest, TriggerResponse};
use robot_bus::{Node, NodeOptions};
use robot_bus_ros2::vendor::std_srvs::srv as ros_srv;
use robot_bus_ros2::{BusQos, Ros2Bridge, RosQos, TriggerServiceMapper};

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

#[test]
fn trigger_ros2_to_bus_roundtrip() {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(ephemeral_robot_bus_config()).expect("broker");
    let opts = node_options_from_broker(&broker);

    let ros_svc = format!("/robot_bus_trigger_smoke_{}", std::process::id());
    let bus_svc = format!("trigger_smoke_{}", std::process::id());

    let mut bus_server = Node::with_options("trigger_bus_server", opts.clone());
    bus_server
        .create_service::<Trigger, _>(
            &bus_svc,
            |_req: TriggerRequest| TriggerResponse {
                success: true,
                message: "from-bus".into(),
            },
            None,
        )
        .expect("bus Trigger server");

    let mut bridge = Ros2Bridge::new(format!("trigger_bridge_{}", std::process::id()))
        .bus_options(opts)
        .service()
        .from_ros(&ros_svc, RosQos::keep_last(10).reliable())
        .to_bus(&bus_svc, BusQos::stream())
        .mapper(TriggerServiceMapper)
        .timeout(Duration::from_secs(3))
        .add()
        .build()
        .expect("build bridge");

    let client_name = format!("trigger_client_{}", std::process::id());
    let ctx = rclrs::Context::default_from_env().expect("ROS context");
    let mut exec = ctx.create_basic_executor();
    let node = exec
        .create_node(client_name.as_str())
        .expect("ros client node");
    let client = node
        .create_client::<ros_srv::Trigger>(ros_svc.as_str())
        .expect("ros Trigger client");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !client.service_is_ready().unwrap_or(false) {
        if Instant::now() > deadline {
            panic!("ROS Trigger service not ready: {ros_svc}");
        }
        let _ = bus_server.spin_once(Some(Duration::from_millis(5)));
        let _ = bridge.spin_once(Duration::from_millis(5));
        let _ = exec.spin(rclrs::SpinOptions::spin_once().timeout(Duration::from_millis(20)));
    }

    let (tx, rx) = std::sync::mpsc::channel();
    let _ = client
        .call_then(
            ros_srv::Trigger_Request {
                structure_needs_at_least_one_member: 0,
            },
            move |resp: ros_srv::Trigger_Response| {
                let _ = tx.send(resp);
            },
        )
        .expect("call_then");

    let resp_deadline = Instant::now() + Duration::from_secs(5);
    let resp = loop {
        if let Ok(r) = rx.try_recv() {
            break r;
        }
        if Instant::now() > resp_deadline {
            panic!("timed out waiting for Trigger response");
        }
        let _ = bus_server.spin_once(Some(Duration::from_millis(5)));
        let _ = bridge.spin_once(Duration::from_millis(5));
        let _ = exec.spin(rclrs::SpinOptions::spin_once().timeout(Duration::from_millis(20)));
    };

    assert!(resp.success, "resp={resp:?}");
    assert_eq!(resp.message, "from-bus");
}

/// ROS caller -> bus service that does not exist: the bridge call fails.
/// Trigger has a natural failure shape, so the caller must see `success = false`.
#[test]
fn trigger_ros2_to_bus_failure_replies_with_error_response() {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(ephemeral_robot_bus_config()).expect("broker");
    let opts = node_options_from_broker(&broker);

    let ros_svc = format!("/robot_bus_trigger_fail_{}", std::process::id());
    let bus_svc = format!("trigger_fail_{}", std::process::id());

    let mut bridge = Ros2Bridge::new(format!("trigger_fail_bridge_{}", std::process::id()))
        .bus_options(opts)
        .service()
        .from_ros(&ros_svc, RosQos::keep_last(10).reliable())
        .to_bus(&bus_svc, BusQos::stream())
        .mapper(TriggerServiceMapper)
        .timeout(Duration::from_secs(1))
        .add()
        .build()
        .expect("build bridge");

    let ctx = rclrs::Context::default_from_env().expect("ROS context");
    let mut exec = ctx.create_basic_executor();
    let node = exec
        .create_node(format!("trigger_fail_client_{}", std::process::id()).as_str())
        .expect("ros client node");
    let client = node
        .create_client::<ros_srv::Trigger>(ros_svc.as_str())
        .expect("ros Trigger client");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !client.service_is_ready().unwrap_or(false) {
        assert!(Instant::now() < deadline, "ROS Trigger service not ready");
        let _ = bridge.spin_once(Duration::from_millis(5));
        let _ = exec.spin(rclrs::SpinOptions::spin_once().timeout(Duration::from_millis(20)));
    }

    let (tx, rx) = std::sync::mpsc::channel();
    let _ = client
        .call_then(
            ros_srv::Trigger_Request {
                structure_needs_at_least_one_member: 0,
            },
            move |resp: ros_srv::Trigger_Response| {
                let _ = tx.send(resp);
            },
        )
        .expect("call_then");

    let resp_deadline = Instant::now() + Duration::from_secs(6);
    let resp = loop {
        if let Ok(r) = rx.try_recv() {
            break r;
        }
        assert!(Instant::now() < resp_deadline, "no Trigger response at all");
        let _ = bridge.spin_once(Duration::from_millis(5));
        let _ = exec.spin(rclrs::SpinOptions::spin_once().timeout(Duration::from_millis(20)));
    };
    assert!(
        !resp.success,
        "failure must not look like success: {resp:?}"
    );
    assert!(resp.message.contains("bus call failed"), "resp={resp:?}");
}

/// A service type whose response has no failure field and whose mapper has no
/// `error_response`.
#[cfg(feature = "demo")]
#[derive(Clone)]
struct AddTwoIntsNoErrorResponse {
    _lifetime: std::sync::Arc<()>,
}

#[cfg(feature = "demo")]
#[derive(Clone, PartialEq, prost::Message)]
struct NoErrReq {
    #[prost(int64, tag = "1")]
    a: i64,
    #[prost(int64, tag = "2")]
    b: i64,
}

#[cfg(feature = "demo")]
#[derive(Clone, PartialEq, prost::Message)]
struct NoErrResp {
    #[prost(int64, tag = "1")]
    sum: i64,
}

#[cfg(feature = "demo")]
impl robot_bus_ros2::TypedServiceMapper for AddTwoIntsNoErrorResponse {
    type Ros = ros_env::example_interfaces::srv::AddTwoInts;
    type BusReq = NoErrReq;
    type BusResp = NoErrResp;

    fn type_name(&self) -> &str {
        "example_interfaces/srv/AddTwoInts"
    }
    fn ros_req_to_bus(
        &self,
        req: &ros_env::example_interfaces::srv::AddTwoInts_Request,
    ) -> robot_bus::Result<NoErrReq> {
        Ok(NoErrReq { a: req.a, b: req.b })
    }
    fn bus_req_to_ros(
        &self,
        _req: &NoErrReq,
    ) -> robot_bus::Result<ros_env::example_interfaces::srv::AddTwoInts_Request> {
        unreachable!("bus -> ROS direction is not used")
    }
    fn ros_resp_to_bus(
        &self,
        resp: &ros_env::example_interfaces::srv::AddTwoInts_Response,
    ) -> robot_bus::Result<NoErrResp> {
        Ok(NoErrResp { sum: resp.sum })
    }
    fn bus_resp_to_ros(
        &self,
        resp: &NoErrResp,
    ) -> robot_bus::Result<ros_env::example_interfaces::srv::AddTwoInts_Response> {
        Ok(ros_env::example_interfaces::srv::AddTwoInts_Response { sum: resp.sum })
    }
}

/// Same failure, but the mapper cannot express it: the ROS caller must get no
/// reply (and so time out), never a default-valued `sum = 0`.
#[cfg(feature = "demo")]
#[test]
fn custom_service_failure_never_replies_even_after_next_call() {
    use prost::Message;
    use ros_env::example_interfaces::srv as ex_srv;

    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(ephemeral_robot_bus_config()).expect("broker");
    let opts = node_options_from_broker(&broker);

    let ros_svc = format!("/robot_bus_add_fail_{}", std::process::id());
    let bus_svc = format!("add_fail_{}", std::process::id());
    let mapper_lifetime = std::sync::Arc::new(());

    let mut bridge = Ros2Bridge::new(format!("add_fail_bridge_{}", std::process::id()))
        .bus_options(opts.clone())
        .service()
        .from_ros(&ros_svc, RosQos::keep_last(10).reliable())
        .to_bus(&bus_svc, BusQos::stream())
        .mapper(AddTwoIntsNoErrorResponse {
            _lifetime: std::sync::Arc::clone(&mapper_lifetime),
        })
        .timeout(Duration::from_secs(1))
        .add()
        .build()
        .expect("build bridge");
    let idle_mapper_refs = std::sync::Arc::strong_count(&mapper_lifetime);

    let ctx = rclrs::Context::default_from_env().expect("ROS context");
    let mut exec = ctx.create_basic_executor();
    let node = exec
        .create_node(format!("add_fail_client_{}", std::process::id()).as_str())
        .expect("ros client node");
    let client = node
        .create_client::<ex_srv::AddTwoInts>(ros_svc.as_str())
        .expect("ros AddTwoInts client");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !client.service_is_ready().unwrap_or(false) {
        assert!(
            Instant::now() < deadline,
            "ROS AddTwoInts service not ready"
        );
        let _ = bridge.spin_once(Duration::from_millis(5));
        let _ = exec.spin(rclrs::SpinOptions::spin_once().timeout(Duration::from_millis(20)));
    }

    let (tx, rx) = std::sync::mpsc::channel();
    let _ = client
        .call_then(
            ex_srv::AddTwoInts_Request { a: 2, b: 40 },
            move |resp: ex_srv::AddTwoInts_Response| {
                let _ = tx.send(resp);
            },
        )
        .expect("call_then");

    // Wait past the former cleanup deadline: 1s for the bus call plus 2s parked.
    let watch_until = Instant::now() + Duration::from_secs(4);
    while Instant::now() < watch_until {
        if let Ok(resp) = rx.try_recv() {
            panic!(
                "bridge failure must not reach the ROS caller as a response: sum={}",
                resp.sum
            );
        }
        let _ = bridge.spin_once(Duration::from_millis(5));
        let _ = exec.spin(rclrs::SpinOptions::spin_once().timeout(Duration::from_millis(20)));
    }
    assert_eq!(
        std::sync::Arc::strong_count(&mapper_lifetime),
        idle_mapper_refs,
        "the failed request must release its callback state"
    );

    let mut bus_server = Node::with_options("add_fail_bus_server", opts);
    bus_server
        .create_service_raw(
            &bus_svc,
            std::sync::Arc::new(|body| {
                let req = NoErrReq::decode(body).expect("decode AddTwoInts request");
                NoErrResp { sum: req.a + req.b }.encode_to_vec()
            }),
            None,
        )
        .expect("register bus AddTwoInts service");

    // A new request used to release the failed callback and send sum=0.
    let (next_tx, next_rx) = std::sync::mpsc::channel();
    let _ = client
        .call_then(
            ex_srv::AddTwoInts_Request { a: 20, b: 22 },
            move |resp: ex_srv::AddTwoInts_Response| {
                let _ = next_tx.send(resp);
            },
        )
        .expect("second call");
    let deadline = Instant::now() + Duration::from_secs(3);
    let next = loop {
        if let Ok(resp) = rx.try_recv() {
            panic!(
                "first request unexpectedly received sum={} after the second call",
                resp.sum
            );
        }
        if let Ok(resp) = next_rx.try_recv() {
            break resp;
        }
        assert!(
            Instant::now() < deadline,
            "second call did not get a response"
        );
        let _ = bus_server.spin_once(Some(Duration::from_millis(5)));
        let _ = exec.spin(rclrs::SpinOptions::spin_once().timeout(Duration::from_millis(20)));
    };
    assert_eq!(next.sum, 42);
}

#[test]
fn trigger_bus_to_ros2_roundtrip_between_bridge_spins() {
    trigger_bus_to_ros2_roundtrip(false);
}

#[test]
fn trigger_bus_to_ros2_roundtrip_with_shared_bus_context() {
    trigger_bus_to_ros2_roundtrip(true);
}

fn trigger_bus_to_ros2_roundtrip(inproc: bool) {
    let _guard = lock_brokers();
    let bus_context = robot_bus::Context::new();
    let mut config = ephemeral_robot_bus_config();
    config.message.bind_all_transports = inproc;
    config.service.bind_all_transports = inproc;
    config.action.bind_all_transports = inproc;
    let broker = RobotBusBroker::start_with_context(&bus_context, config).expect("broker");
    let opts = if inproc {
        NodeOptions::inproc_at(
            broker
                .discover
                .inproc_prefix
                .as_deref()
                .expect("broker inproc prefix"),
        )
    } else {
        node_options_from_broker(&broker)
    };

    let ros_svc = format!("/robot_bus_trigger_b2r_{}", std::process::id());
    let bus_svc = format!("trigger_b2r_{}", std::process::id());

    let ctx = rclrs::Context::default_from_env().expect("ROS context");
    let mut exec = ctx.create_basic_executor();
    let node = exec
        .create_node(format!("trigger_ros_server_{}", std::process::id()).as_str())
        .expect("ros server node");
    let _srv = node
        .create_service::<ros_srv::Trigger, _>(ros_svc.as_str(), |_req| ros_srv::Trigger_Response {
            success: true,
            message: "from-ros".into(),
        })
        .expect("ros Trigger server");
    let ros_commands = std::sync::Arc::clone(exec.commands());
    let ros_spin = thread::spawn(move || {
        let _ = exec.spin(rclrs::SpinOptions::default());
    });

    let builder = Ros2Bridge::new(format!("trigger_b2r_bridge_{}", std::process::id()))
        .bus_options(opts.clone());
    let builder = if inproc {
        builder.bus_context(&bus_context)
    } else {
        builder
    };
    let mut bridge = builder
        .service()
        .from_bus(&bus_svc, BusQos::stream())
        .to_ros(&ros_svc, RosQos::keep_last(10).reliable())
        .mapper(TriggerServiceMapper)
        .timeout(Duration::from_secs(5))
        .add()
        .build()
        .expect("build bridge");

    let mut bus_client_node = Node::with_context_options(&bus_context, "trigger_bus_client", opts);
    let client = bus_client_node
        .create_client::<Trigger>(&bus_svc)
        .expect("bus Trigger client");

    // The bridge's topic loop is idle while the RPC request and reply are dispatched.
    bridge.spin_once(Duration::ZERO).expect("start bridge");
    let response = client.call(&TriggerRequest {}, Some(Duration::from_secs(8)));
    drop(bridge);
    ros_commands.halt_spinning();
    ros_spin.join().expect("join ROS server");

    let resp = response.expect("bus call");
    assert!(resp.success, "resp={resp:?}");
    assert_eq!(resp.message, "from-ros");
}
