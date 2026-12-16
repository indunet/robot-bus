use std::any::Any;
use std::time::Duration;

use crate::mapper::{BusQos, Direction, TopicMapper, TopicWireContext};
use robot_bus::errors::BusError;
use robot_bus::runtime::TopicPublisherRaw;

use super::*;

fn ros_qos() -> RosQos {
    RosQos::keep_last(10).reliable()
}

fn bus_qos() -> BusQos {
    BusQos::stream()
}

struct DummyTopicMapper;
impl TopicMapper for DummyTopicMapper {
    fn create_ros2_to_bus_subscription(
        &self,
        _ros_node: &rclrs::Node,
        _bus_pub: TopicPublisherRaw,
        _ros_topic: &str,
        _qos: RosQos,
        _route_health: std::sync::Arc<crate::drop_stats::RouteHealth>,
    ) -> std::result::Result<Box<dyn Any + Send + Sync>, BusError> {
        Err(BusError::Protocol("dummy".into()))
    }
    fn attach_bus_to_ros(&self, _ctx: TopicWireContext<'_>) -> std::result::Result<(), BusError> {
        Err(BusError::Protocol("dummy".into()))
    }
}

#[test]
fn per_route_custom_topic_mapper_accepted() {
    Ros2Bridge::new("t")
        .from_ros("/a", ros_qos())
        .to_bus("/a", bus_qos())
        .mapper(DummyTopicMapper)
        .add();
}

#[test]
fn compact_topics_use_directional_qos_and_register_protobuf_names() {
    let b = Ros2Bridge::new("t")
        .ros_to_bus(
            "/imu",
            crate::mappers::sensor_msgs::imu::SensorMsgsImuMapper,
        )
        .bus_to_ros("/text", crate::StdMsgsStringMapper);
    let routes = &b.routes;
    assert_eq!(routes.len(), 2);
    assert_eq!(
        routes[0].mapper.bus_type_name().as_deref(),
        Some("sensor_msgs.msg.v1.Imu")
    );
    assert_eq!(routes[0].ros_qos, RosQos::sensor_data());
    assert_eq!(routes[1].ros_qos, RosQos::default());
    for route in routes {
        assert_eq!(route.ros_topic, route.bus_topic);
        assert_eq!(route.bus_qos, BusQos::stream());
        assert!(!route.lazy);
    }
}

#[test]
fn builtin_concrete_mapper() {
    let b = Ros2Bridge::new("t")
        .from_ros("/a", ros_qos())
        .to_bus("/a", bus_qos())
        .mapper(crate::StdMsgsStringMapper)
        .add();
    assert!(
        b.routes[0].type_name.contains("StdMsgsStringMapper"),
        "{}",
        b.routes[0].type_name
    );
}

#[test]
fn builtin_service_concrete_mapper() {
    Ros2Bridge::new("t")
        .service()
        .from_ros("/a", ros_qos())
        .to_bus("/a", bus_qos())
        .mapper(crate::TriggerServiceMapper)
        .add();
}

#[test]
fn builtin_service_timeout_override() {
    Ros2Bridge::new("t")
        .service()
        .from_ros("/a", ros_qos())
        .to_bus("/a", bus_qos())
        .mapper(crate::TriggerServiceMapper)
        .timeout(Duration::from_millis(250))
        .add();
}

#[test]
fn service_from_bus_to_ros() {
    let b = Ros2Bridge::new("t")
        .service()
        .from_bus("/a", bus_qos())
        .to_ros("/a", ros_qos())
        .mapper(crate::TriggerServiceMapper)
        .add();
    assert_eq!(b.services[0].direction, Direction::BusToRos2);
    assert_eq!(b.services[0].ros_qos, ros_qos());
    assert_eq!(b.services[0].bus_qos, bus_qos());
}

#[test]
fn lazy_defaults_off() {
    let b = Ros2Bridge::new("t")
        .from_ros("/a", ros_qos())
        .to_bus("/a", bus_qos())
        .mapper(DummyTopicMapper)
        .add();
    assert!(!b.routes[0].lazy);
}

#[test]
fn lazy_opt_in_ros2_to_bus() {
    let b = Ros2Bridge::new("t")
        .from_ros("/cam", ros_qos())
        .to_bus("/cam", bus_qos())
        .mapper(DummyTopicMapper)
        .lazy()
        .add();
    assert!(b.routes[0].lazy);
    assert_eq!(b.routes[0].direction, Direction::Ros2ToBus);
}

#[test]
fn from_bus_to_ros() {
    let b = Ros2Bridge::new("t")
        .from_bus("/a", bus_qos())
        .to_ros("/a", ros_qos())
        .mapper(DummyTopicMapper)
        .add();
    assert_eq!(b.routes[0].direction, Direction::BusToRos2);
    assert!(!b.routes[0].lazy);
}

#[test]
fn lazy_and_eager_routes_independent() {
    let b = Ros2Bridge::new("t")
        .from_ros("/a", ros_qos())
        .to_bus("/a", bus_qos())
        .mapper(DummyTopicMapper)
        .add()
        .from_ros("/b", ros_qos())
        .to_bus("/b", bus_qos())
        .mapper(DummyTopicMapper)
        .lazy()
        .add();
    assert!(!b.routes[0].lazy);
    assert!(b.routes[1].lazy);
}

#[test]
fn qos_stored_per_endpoint() {
    let ros = RosQos::keep_last(20).best_effort();
    let bus = BusQos::depth(4);
    let b = Ros2Bridge::new("t")
        .from_ros("/a", ros)
        .to_bus("/a", bus)
        .mapper(DummyTopicMapper)
        .add();
    assert_eq!(b.routes[0].ros_qos, ros);
    assert_eq!(b.routes[0].bus_qos, bus);

    let latched = RosQos::keep_last(1).reliable().transient_local();
    let b2 = Ros2Bridge::new("t")
        .from_ros("/tf_static", latched)
        .to_bus("/tf_static", bus)
        .mapper(DummyTopicMapper)
        .add();
    assert_eq!(b2.routes[0].ros_qos, latched);
    assert!(b2.routes[0].ros_qos.is_transient_local());
}

fn topic(b: Ros2BridgeBuilder, ros: &str, bus: &str) -> Ros2BridgeBuilder {
    b.from_ros(ros, ros_qos())
        .to_bus(bus, bus_qos())
        .mapper(DummyTopicMapper)
        .add()
}

fn bus_topic(b: Ros2BridgeBuilder, bus: &str, ros: &str) -> Ros2BridgeBuilder {
    b.from_bus(bus, bus_qos())
        .to_ros(ros, ros_qos())
        .mapper(DummyTopicMapper)
        .add()
}

#[test]
fn add_never_fails_and_valid_config_has_no_problems() {
    let b = bus_topic(topic(Ros2Bridge::new("t"), "/a", "/a"), "/cmd", "/cmd");
    assert!(b.problems().is_empty(), "{:?}", b.problems());
    assert!(b.validate().is_ok());
}

#[test]
fn empty_bridge_is_rejected_at_build_time() {
    let problems = Ros2Bridge::new("t").problems();
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("at least one"), "{problems:?}");
}

#[test]
fn duplicate_route_is_reported() {
    let b = topic(topic(Ros2Bridge::new("t"), "/a", "/a"), "/a", "/a");
    let err = b.validate().unwrap_err().to_string();
    assert!(err.contains("added twice"), "{err}");
}

#[test]
fn bus_topic_in_both_directions_is_a_loop() {
    let b = bus_topic(
        topic(Ros2Bridge::new("t"), "/a", "/shared"),
        "/shared",
        "/b",
    );
    let err = b.validate().unwrap_err().to_string();
    assert!(err.contains("both directions"), "{err}");
}

#[test]
fn ros_topic_in_both_directions_is_a_loop() {
    let b = bus_topic(
        topic(Ros2Bridge::new("t"), "/shared", "/x"),
        "/y",
        "/shared",
    );
    let err = b.validate().unwrap_err().to_string();
    assert!(err.contains("ROS topic '/shared'"), "{err}");
}

#[test]
fn two_ros_topics_cannot_feed_one_bus_topic() {
    let b = topic(topic(Ros2Bridge::new("t"), "/a", "/bus"), "/b", "/bus");
    let err = b.validate().unwrap_err().to_string();
    assert!(err.contains("fed by two ROS topics"), "{err}");
}

#[test]
fn fan_out_from_one_ros_topic_is_allowed() {
    let b = topic(topic(Ros2Bridge::new("t"), "/a", "/bus1"), "/a", "/bus2");
    assert!(b.problems().is_empty(), "{:?}", b.problems());
}

#[test]
fn service_served_twice_is_reported_once_with_all_other_problems() {
    let svc = |b: Ros2BridgeBuilder| {
        b.service()
            .from_ros("/s", ros_qos())
            .to_bus("/bus_s", bus_qos())
            .mapper(crate::TriggerServiceMapper)
            .add()
    };
    let b = topic(
        topic(svc(svc(Ros2Bridge::new("t"))), "/a", "/bus"),
        "/b",
        "/bus",
    );
    let problems = b.problems();
    assert_eq!(problems.len(), 2, "{problems:?}");
    let err = b.validate().unwrap_err().to_string();
    assert!(
        err.contains("served by two routes") && err.contains("fed by two"),
        "{err}"
    );
}

#[test]
fn bus_qos_cannot_express_reliability() {
    assert_eq!(BusQos::depth(0).hwm(), 1);
    assert_eq!(BusQos::stream().console_label(), "keep_last(8).best_effort");
}

/// Cross-language scenarios: `tests/ros2_bridge_conformance/scenarios/route_validation.yaml`.
mod conformance {
    use super::*;
    use crate::mapper::{ActionMapper, ActionWireContext, ServiceMapper, ServiceWireContext};
    use robot_bus::errors::Result as BusResult;
    use serde_yaml::Value;

    struct DummyService;
    impl ServiceMapper for DummyService {
        fn type_name(&self) -> &str {
            "test/srv/Dummy"
        }
        fn attach(&self, _ctx: ServiceWireContext<'_>) -> BusResult<()> {
            Err(BusError::Protocol("dummy".into()))
        }
    }

    struct DummyAction;
    impl ActionMapper for DummyAction {
        fn type_name(&self) -> &str {
            "test/action/Dummy"
        }
        fn attach(&self, _ctx: ActionWireContext<'_>) -> BusResult<()> {
            Err(BusError::Protocol("dummy".into()))
        }
    }

    fn add_route(b: Ros2BridgeBuilder, r: &Value) -> Ros2BridgeBuilder {
        let (ros, bus) = (r["ros"].as_str().unwrap(), r["bus"].as_str().unwrap());
        let to_bus = match r["dir"].as_str().unwrap() {
            "ros2bus" => true,
            "bus2ros" => false,
            other => panic!("unknown dir {other}"),
        };
        match r["kind"].as_str().unwrap() {
            "topic" if to_bus => b
                .from_ros(ros, ros_qos())
                .to_bus(bus, bus_qos())
                .mapper(DummyTopicMapper)
                .add(),
            "topic" => b
                .from_bus(bus, bus_qos())
                .to_ros(ros, ros_qos())
                .mapper(DummyTopicMapper)
                .add(),
            "service" if to_bus => b
                .service()
                .from_ros(ros, ros_qos())
                .to_bus(bus, bus_qos())
                .mapper(DummyService)
                .add(),
            "service" => b
                .service()
                .from_bus(bus, bus_qos())
                .to_ros(ros, ros_qos())
                .mapper(DummyService)
                .add(),
            "action" if to_bus => b
                .action()
                .from_ros(ros, ros_qos())
                .to_bus(bus, bus_qos())
                .mapper(DummyAction)
                .add(),
            "action" => b
                .action()
                .from_bus(bus, bus_qos())
                .to_ros(ros, ros_qos())
                .mapper(DummyAction)
                .add(),
            other => panic!("unknown kind {other}"),
        }
    }

    #[test]
    fn route_validation_scenarios() {
        let path = format!(
            "{}/../../tests/ros2_bridge_conformance/scenarios/route_validation.yaml",
            env!("CARGO_MANIFEST_DIR")
        );
        let doc: Value = serde_yaml::from_str(&std::fs::read_to_string(&path).expect(&path))
            .expect("route_validation.yaml");
        for case in doc["cases"].as_sequence().unwrap() {
            let name = case["name"].as_str().unwrap();
            let mut b = Ros2Bridge::new("conformance");
            for r in case["routes"].as_sequence().unwrap() {
                b = add_route(b, r);
            }
            let problems = b.problems();
            assert_eq!(
                problems.len(),
                case["count"].as_u64().unwrap() as usize,
                "case {name}: {problems:?}"
            );
            for needle in case["problems"].as_sequence().into_iter().flatten() {
                let needle = needle.as_str().unwrap();
                assert!(
                    problems.iter().any(|p| p.contains(needle)),
                    "case {name}: no problem contains {needle:?}: {problems:?}"
                );
            }
        }
    }
}
