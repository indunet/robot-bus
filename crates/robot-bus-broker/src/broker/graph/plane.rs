//! Broker graph services: topology, topic types, demand, and worker lookup.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use prost::Message;

use crate::console_topics;
use crate::message_bus::{Publisher, Subscriber};
use crate::robot_bus_interfaces::msg::v1::{
    GraphAvailability, GraphLookup, GraphLookupResult, TopicDemand, TopicDemandSnapshot,
    TopicSubscriberCount, TopicTypeRegister, TopologyRegister, TopologyUnregister,
};
use crate::worker_thread::WorkerThread;
use crate::zmq_helpers::HighWaterMark;

use super::gauge::{Availability, WorkerGauge, WorkerKind};
use super::state::GraphState;
use super::topic_lifecycle;
use super::topology_registry::EndpointKind;

/// Background graph plane: registration services, topic demand, and readiness.
pub struct GraphHandle {
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    workers: Vec<WorkerThread>,
}

impl GraphHandle {
    pub fn start(
        state: Arc<GraphState>,
        message_xpub: String,
        message_xsub: String,
        service_backend: String,
        availability: Receiver<Availability>,
    ) -> anyhow::Result<Self> {
        let demand_pub = match Publisher::new(Some(&message_xsub)) {
            Ok(p) => {
                if let Err(err) = p.set_send_timeout_ms(50) {
                    log::warn!("topic demand publisher sndtimeo: {err}");
                }
                Some(Arc::new(p))
            }
            Err(err) => {
                log::warn!("topic demand publisher connect failed: {err}");
                None
            }
        };

        let mut workers = Vec::with_capacity(console_topics::CONTROL_SUBSCRIBE.len() + 1);
        for &service_name in console_topics::CONTROL_SUBSCRIBE {
            let worker_state = Arc::clone(&state);
            let worker_pub = demand_pub.clone();
            let handler = Arc::new(move |payload: &[u8]| {
                handle_message(&worker_state, worker_pub.as_ref(), service_name, payload)
            });
            workers.push(WorkerThread::spawn_service(
                service_name,
                handler,
                service_backend.clone(),
            )?);
        }
        let lookup_gauge = Arc::clone(&state.workers);
        workers.push(WorkerThread::spawn_service(
            console_topics::GRAPH_LOOKUP,
            Arc::new(move |payload: &[u8]| lookup(&lookup_gauge, payload)),
            service_backend,
        )?);

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("rbus-graph".into())
            .spawn(move || {
                let sub = match Subscriber::with_hwm(Some(&message_xpub), HighWaterMark::STREAM) {
                    Ok(s) => s,
                    Err(err) => {
                        log::error!("graph plane subscribe failed: {err}");
                        return;
                    }
                };
                for topic in console_topics::CONTROL_SUBSCRIBE {
                    if let Err(err) = sub.subscribe(topic) {
                        log::error!("graph plane subscribe {topic}: {err}");
                        return;
                    }
                }
                let mut next_snapshot = Instant::now();
                while !stop_flag.load(Ordering::Relaxed) {
                    match sub.receive(Some(Duration::from_millis(200))) {
                        Ok((topic, payload)) => {
                            let _ = handle_message(&state, demand_pub.as_ref(), &topic, &payload);
                        }
                        Err(crate::errors::BusError::Timeout(_)) => {}
                        Err(err) => {
                            log::warn!("graph plane receive: {err}");
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                    publish_expired(&state, demand_pub.as_ref());
                    publish_availability(demand_pub.as_ref(), &availability);
                    if Instant::now() >= next_snapshot {
                        publish_demand_snapshot(demand_pub.as_ref(), &state);
                        topic_lifecycle::reap_stale_topics(&state);
                        next_snapshot = Instant::now() + Duration::from_secs(1);
                    }
                }
            })?;
        Ok(Self {
            stop,
            handle: Some(handle),
            workers,
        })
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn stop(mut self) {
        self.request_stop();
        if let Some(handle) = self.handle.take() {
            join_with_timeout(handle, Duration::from_secs(2));
        }
        for worker in self.workers.drain(..) {
            worker.stop();
        }
    }
}

impl Drop for GraphHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            join_with_timeout(handle, Duration::from_secs(2));
        }
        for worker in self.workers.drain(..) {
            worker.stop();
        }
    }
}

fn join_with_timeout(handle: thread::JoinHandle<()>, limit: Duration) {
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = handle.join();
        let _ = tx.send(());
    });
    match rx.recv_timeout(limit) {
        Ok(()) => {}
        Err(_) => log::warn!("graph plane thread did not exit within {limit:?}"),
    }
}

fn lookup(gauge: &WorkerGauge, payload: &[u8]) -> Vec<u8> {
    let workers = GraphLookup::decode(payload)
        .ok()
        .and_then(|msg| {
            let kind = WorkerKind::parse(&msg.kind)?;
            let name = msg.name.trim();
            if name.is_empty() {
                return None;
            }
            Some(gauge.get(kind, name))
        })
        .unwrap_or(0);
    GraphLookupResult { workers }.encode_to_vec()
}

fn publish_availability(publisher: Option<&Arc<Publisher>>, rx: &Receiver<Availability>) {
    let Some(publisher) = publisher else {
        while rx.try_recv().is_ok() {}
        return;
    };
    while let Ok(event) = rx.try_recv() {
        let payload = GraphAvailability {
            kind: event.kind.as_str().to_string(),
            name: event.name,
            workers: event.workers,
        }
        .encode_to_vec();
        if let Err(err) = publisher.publish(console_topics::GRAPH_AVAILABILITY, &payload) {
            log::warn!("publish graph availability: {err}");
        }
    }
}

fn publish_demand_snapshot(publisher: Option<&Arc<Publisher>>, state: &GraphState) {
    let Some(publisher) = publisher else {
        return;
    };
    let (revision, topics) = state.topology.subscriber_demand_snapshot();
    let payload = TopicDemandSnapshot {
        revision,
        broker_instance: state.demand_instance.clone(),
        transport_filters: state
            .transport_filters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|name| {
                !name.is_empty()
                    && !console_topics::is_reserved_name(name)
                    && !crate::runtime::retained_topic::is_internal_topic(name)
            })
            .cloned()
            .collect(),
        topics: topics
            .into_iter()
            .map(|(topic, subscribers)| TopicSubscriberCount { topic, subscribers })
            .collect(),
    }
    .encode_to_vec();
    if let Err(err) = publisher.publish(console_topics::TOPIC_DEMAND_SNAPSHOT, &payload) {
        log::warn!("publish topic demand snapshot: {err}");
    }
}

fn publish_topic_demand(publisher: &Publisher, state: &GraphState, topic: &str) {
    let (revision, subscribers) = state.topology.subscriber_demand(topic);
    state.topology.forget_pending_demand(topic);
    let payload = TopicDemand {
        broker_instance: state.demand_instance.clone(),
        topic: topic.to_string(),
        subscribers,
        revision,
    }
    .encode_to_vec();
    if let Err(err) = publisher.publish(console_topics::TOPIC_DEMAND, &payload) {
        log::warn!("publish topic demand {topic}: {err}");
    }
}

fn publish_expired(state: &GraphState, demand_pub: Option<&Arc<Publisher>>) {
    for _ in 0..4 {
        state.topology.sweep_expired();
        let publishers = state.topology.take_expired_publishers();
        let topics = state.topology.take_pending_demand_topics();
        if publishers.is_empty() && topics.is_empty() {
            break;
        }
        for (topic, endpoint_id) in publishers {
            topic_lifecycle::clear_publisher(state, &topic, &endpoint_id);
        }
        if let Some(publisher) = demand_pub {
            for topic in topics {
                publish_topic_demand(publisher, state, &topic);
            }
        }
    }
}

fn handle_message(
    state: &GraphState,
    demand_pub: Option<&Arc<Publisher>>,
    topic: &str,
    payload: &[u8],
) -> Vec<u8> {
    match topic {
        console_topics::TOPOLOGY_REGISTER => {
            let Ok(msg) = TopologyRegister::decode(payload) else {
                log::warn!("invalid TopologyRegister on {topic}");
                return Vec::new();
            };
            let endpoint_id = msg.endpoint_id.trim();
            let node_name = msg.node_name.trim();
            let topic_name = msg.topic.trim();
            let Some(kind) = EndpointKind::parse(&msg.kind) else {
                return Vec::new();
            };
            if endpoint_id.is_empty() || node_name.is_empty() || topic_name.is_empty() {
                return Vec::new();
            }
            state
                .topology
                .register(endpoint_id, node_name, kind, topic_name);
            if kind == EndpointKind::Publisher {
                topic_lifecycle::note_publisher(state, topic_name, endpoint_id);
            }
            if kind == EndpointKind::Subscriber {
                if let Some(pub_) = demand_pub {
                    publish_topic_demand(pub_, state, topic_name);
                }
            }
            Vec::new()
        }
        console_topics::TOPOLOGY_UNREGISTER => {
            let Ok(msg) = TopologyUnregister::decode(payload) else {
                log::warn!("invalid TopologyUnregister on {topic}");
                return Vec::new();
            };
            let endpoint_id = msg.endpoint_id.trim();
            if endpoint_id.is_empty() {
                return Vec::new();
            }
            if let Some(rec) = state.topology.unregister(endpoint_id) {
                if rec.kind == EndpointKind::Publisher {
                    topic_lifecycle::clear_publisher(state, &rec.topic, endpoint_id);
                }
                if rec.kind == EndpointKind::Subscriber {
                    if let Some(pub_) = demand_pub {
                        publish_topic_demand(pub_, state, &rec.topic);
                    }
                }
            }
            Vec::new()
        }
        console_topics::TOPIC_TYPE_REGISTER => {
            let Ok(msg) = TopicTypeRegister::decode(payload) else {
                log::warn!("invalid TopicTypeRegister on {topic}");
                return Vec::new();
            };
            let topic_name = msg.topic.trim();
            let type_name = msg.type_name.trim();
            if topic_name.is_empty() || type_name.is_empty() {
                return Vec::new();
            }
            let outcome = topic_lifecycle::claim_topic_type(state, topic_name, type_name);
            topic_lifecycle::encode_type_result(&outcome)
        }
        _ => Vec::new(),
    }
}
