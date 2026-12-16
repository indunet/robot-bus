use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::Sender;

use prost::Message;

use crate::drop_stats::RouteHealth;
use crate::mapper::{
    ActionWireContext, BusQos, Direction, RosQos, ServiceWireContext, TopicMapper, TopicWireContext,
};
use robot_bus::console_topics;
use robot_bus::errors::Result;
use robot_bus::robot_bus_interfaces::msg::v1::{TopicDemand, TopicDemandSnapshot};
use robot_bus::runtime::{
    MessageCallback, Node, QosProfile, SubscriptionHandle, TopicPublisherRaw,
};

use super::specs::{ActionRouteSpec, DemandEvent, LazyRos2ToBus, RouteSpec, ServiceRouteSpec};

pub(super) fn create_ros2_to_bus_publisher(
    bus_node: &mut Node,
    bus_topic: &str,
    qos: BusQos,
) -> Result<TopicPublisherRaw> {
    let pub_ =
        bus_node.create_publisher_raw_with_qos(bus_topic, QosProfile::keep_last(qos.hwm()))?;
    if let Err(e) = pub_.set_send_timeout_ms(0) {
        log::warn!("ros→bus {bus_topic} send timeout: {e}");
    }
    Ok(pub_)
}

pub(super) fn create_ros2_to_bus_sub(
    ros_node: &rclrs::Node,
    bus_pub: TopicPublisherRaw,
    mapper: &Arc<dyn TopicMapper>,
    ros_topic: &str,
    qos: RosQos,
    route_health: Arc<RouteHealth>,
) -> Result<Box<dyn Any + Send + Sync>> {
    mapper.create_ros2_to_bus_subscription(ros_node, bus_pub, ros_topic, qos, route_health)
}

pub(super) fn subscribe_demand(
    bus_node: &mut Node,
    demand_tx: Sender<DemandEvent>,
) -> Result<Vec<SubscriptionHandle>> {
    let tx_demand = demand_tx.clone();
    let demand_cb: MessageCallback = Arc::new(move |payload| match TopicDemand::decode(payload) {
        Ok(msg) => {
            let _ = tx_demand.send(DemandEvent::Count {
                instance: msg.broker_instance,
                topic: msg.topic,
                subscribers: msg.subscribers,
                revision: msg.revision,
            });
        }
        Err(err) => log::warn!("decode TopicDemand: {err}"),
    });
    let h1 = bus_node.create_subscription_raw(console_topics::TOPIC_DEMAND, demand_cb, None)?;

    let tx_topics = demand_tx;
    let topics_cb: MessageCallback =
        Arc::new(move |payload| match TopicDemandSnapshot::decode(payload) {
            Ok(list) => {
                let counts = list
                    .topics
                    .into_iter()
                    .map(|t| (t.topic, t.subscribers))
                    .collect();
                let _ = tx_topics.send(DemandEvent::Snapshot {
                    counts,
                    revision: list.revision,
                    instance: list.broker_instance,
                    filters: list.transport_filters,
                });
            }
            Err(err) => log::warn!("decode TopicDemandSnapshot: {err}"),
        });
    let h2 =
        bus_node.create_subscription_raw(console_topics::TOPIC_DEMAND_SNAPSHOT, topics_cb, None)?;
    Ok(vec![h1, h2])
}

pub(super) fn wire_route(
    ros_node: &rclrs::Node,
    bus_node: &mut Node,
    bus_pubs: &mut HashMap<String, TopicPublisherRaw>,
    lazy_routes: &mut HashMap<String, LazyRos2ToBus>,
    eager_bus_topics: &mut HashSet<String>,
    route: &RouteSpec,
    ros_subs: &mut Vec<Box<dyn Any + Send + Sync>>,
    ros_entities: &mut Vec<Box<dyn Any + Send + Sync>>,
    route_health: Arc<RouteHealth>,
) -> Result<()> {
    let mapper = Arc::clone(&route.mapper);
    let ros_topic = route.ros_topic.clone();
    let bus_topic = route.bus_topic.clone();
    let ros_qos = route.ros_qos;
    let bus_qos = route.bus_qos;

    if let Some(name) = mapper.bus_type_name() {
        bus_node.register_topic_type(&bus_topic, &name);
    }
    match route.direction {
        Direction::BusToRos2 => {
            mapper.attach_bus_to_ros(TopicWireContext {
                ros_node,
                bus_node,
                ros_topic: ros_topic.as_str(),
                bus_topic: bus_topic.as_str(),
                ros_qos,
                bus_qos,
                ros_entities,
                route_health,
            })?;
        }
        Direction::Ros2ToBus => {
            let bus_pub = create_ros2_to_bus_publisher(bus_node, bus_topic.as_str(), bus_qos)?;
            bus_pubs.insert(bus_topic.clone(), bus_pub.clone());
            if route.lazy {
                lazy_routes.insert(
                    bus_topic,
                    LazyRos2ToBus {
                        ros_topic,
                        mapper,
                        ros_qos,
                        sub: None,
                        zero_since: None,
                        create_failed: false,
                        health: Arc::clone(&route_health),
                    },
                );
            } else {
                let sub = create_ros2_to_bus_sub(
                    ros_node,
                    bus_pub,
                    &mapper,
                    &ros_topic,
                    ros_qos,
                    route_health,
                )?;
                ros_subs.push(sub);
                eager_bus_topics.insert(bus_topic);
            }
        }
    }

    Ok(())
}

pub(super) fn wire_service_route(
    ros_node: &rclrs::Node,
    bus_node: &mut Node,
    route: &ServiceRouteSpec,
    ros_entities: &mut Vec<Box<dyn Any + Send + Sync>>,
    route_health: Arc<RouteHealth>,
) -> Result<()> {
    route.mapper.attach(ServiceWireContext {
        ros_node,
        bus_node,
        ros_service: route.ros_service.as_str(),
        bus_service: route.bus_service.as_str(),
        direction: route.direction,
        timeout: route.timeout,
        concurrency: route.concurrency,
        ros_qos: route.ros_qos,
        bus_qos: route.bus_qos,
        ros_entities,
        route_health,
    })
}

pub(super) fn wire_action_route(
    ros_node: &rclrs::Node,
    bus_node: &mut Node,
    route: &ActionRouteSpec,
    ros_entities: &mut Vec<Box<dyn Any + Send + Sync>>,
    route_health: Arc<RouteHealth>,
) -> Result<()> {
    route.mapper.attach(ActionWireContext {
        ros_node,
        bus_node,
        ros_action: route.ros_action.as_str(),
        bus_action: route.bus_action.as_str(),
        direction: route.direction,
        accept_timeout: route.accept_timeout,
        result_timeout: route.result_timeout,
        concurrency: route.concurrency,
        ros_qos: route.ros_qos,
        bus_qos: route.bus_qos,
        ros_entities,
        route_health,
    })
}
