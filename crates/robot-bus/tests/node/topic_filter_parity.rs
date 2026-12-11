//! Topic subscription filters must select the same topics on every transport.
//!
//! Both a native (ZeroMQ) node and a WebSocket node run the table in
//! `tests/topic_filter/cases.json`, which the TypeScript client tests also read:
//! a plain filter selects only the identical topic, a filter ending in `/`
//! selects its namespace, and an empty filter is refused. Before 3.5.1 the
//! native and WebSocket paths matched raw byte prefixes, so `/imu` also
//! delivered `/imu_raw` and typed callbacks decoded the wrong messages.

use std::collections::BTreeSet;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use robot_bus::{Node, NodeOptions, Publisher, RobotBusBroker};
use serde::Deserialize;

use crate::common::{ephemeral_robot_bus_config, lock_brokers};

const CASES: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/topic_filter/cases.json"
));
/// Payloads carry the topic they were published on, behind a marker so that
/// broker housekeeping traffic seen by a `/` subscription is ignored.
const MARKER: &str = "parity|";
const CONVERGE: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
struct Fixture {
    topics: Vec<String>,
    cases: Vec<Case>,
    invalid_filters: Vec<String>,
}

#[derive(Deserialize)]
struct Case {
    filter: String,
    matches: Vec<String>,
}

fn fixture() -> Fixture {
    serde_json::from_str(CASES).expect("tests/topic_filter/cases.json")
}

#[derive(Clone, Copy, Debug)]
enum Transport {
    Native,
    WebSocket,
}

fn node_for(transport: Transport, broker: &RobotBusBroker, name: &str) -> Node {
    match transport {
        Transport::Native => Node::with_options(
            name,
            NodeOptions {
                message_xsub: Some(format!(
                    "tcp://127.0.0.1:{}",
                    broker.discover.message_xsub_port
                )),
                message_xpub: Some(format!(
                    "tcp://127.0.0.1:{}",
                    broker.discover.message_xpub_port
                )),
                ..NodeOptions::tcp()
            },
        ),
        Transport::WebSocket => Node::ws_at(name, broker.api_url()),
    }
}

/// Subscribe to every `(filter, expected)` pair on one node, publish all
/// fixture topics until each expectation has arrived, keep publishing a few more
/// rounds, then require each subscription to have seen exactly its expectation.
fn assert_selects(
    transport: Transport,
    broker: &RobotBusBroker,
    publisher: &Publisher,
    topics: &[String],
    pairs: &[(&str, BTreeSet<String>)],
) {
    let mut node = node_for(transport, broker, "parity-reader");
    let mut inboxes = Vec::new();
    let mut handles = Vec::new();
    for (filter, _) in pairs {
        let (tx, rx) = mpsc::channel::<String>();
        let handle = node
            .create_subscription_raw(
                filter,
                Arc::new(move |payload| {
                    if let Some(topic) = std::str::from_utf8(payload)
                        .ok()
                        .and_then(|text| text.strip_prefix(MARKER))
                    {
                        let _ = tx.send(topic.to_owned());
                    }
                }),
                None,
            )
            .unwrap_or_else(|err| panic!("{transport:?} subscribe {filter:?}: {err}"));
        handles.push(handle);
        inboxes.push(rx);
    }

    let mut seen: Vec<BTreeSet<String>> = vec![BTreeSet::new(); pairs.len()];
    let publish_round = |node: &mut Node, seen: &mut Vec<BTreeSet<String>>| {
        for topic in topics {
            publisher
                .publish(topic, format!("{MARKER}{topic}").as_bytes())
                .unwrap();
        }
        node.spin_once(Some(Duration::from_millis(40))).unwrap();
        for (rx, seen) in inboxes.iter().zip(seen.iter_mut()) {
            seen.extend(rx.try_iter());
        }
    };

    // A subscription takes a moment to reach the broker, so the first rounds may
    // be missed. Publish until everything expected has arrived. When nothing is
    // expected anywhere, run for a fixed time instead.
    let deadline = Instant::now() + CONVERGE;
    let expects_something = pairs.iter().any(|(_, expected)| !expected.is_empty());
    if expects_something {
        while Instant::now() < deadline
            && pairs
                .iter()
                .zip(&seen)
                .any(|((_, expected), seen)| !expected.is_subset(seen))
        {
            publish_round(&mut node, &mut seen);
        }
    } else {
        let settle = Instant::now() + Duration::from_millis(1200);
        while Instant::now() < settle {
            publish_round(&mut node, &mut seen);
        }
    }
    // Anything the subscription should not have selected is published in the
    // same rounds, so give it time to (wrongly) show up.
    for _ in 0..5 {
        publish_round(&mut node, &mut seen);
    }
    node.spin_once(Some(Duration::from_millis(300))).unwrap();
    for (rx, seen) in inboxes.iter().zip(seen.iter_mut()) {
        seen.extend(rx.try_iter());
    }

    for ((filter, expected), seen) in pairs.iter().zip(&seen) {
        assert_eq!(
            seen, expected,
            "{transport:?}: filter {filter:?} selected the wrong topics"
        );
    }
    for handle in handles {
        node.destroy_subscription(handle).unwrap();
    }
    node.shutdown().ok();
}

fn run_table(transport: Transport) {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(ephemeral_robot_bus_config()).expect("start broker");
    let publisher = Publisher::new(Some(&broker.message.xsub_bind)).expect("publisher");
    let fixture = fixture();
    let owned: Vec<(String, BTreeSet<String>)> = fixture
        .cases
        .iter()
        .map(|case| (case.filter.clone(), case.matches.iter().cloned().collect()))
        .collect();
    let pairs: Vec<(&str, BTreeSet<String>)> = owned
        .iter()
        .map(|(filter, expected)| (filter.as_str(), expected.clone()))
        .collect();

    // One subscription at a time: the executor's single-callback fast path.
    for pair in &pairs {
        assert_selects(
            transport,
            &broker,
            &publisher,
            &fixture.topics,
            std::slice::from_ref(pair),
        );
    }
    // Every filter at once on one node: the general multi-callback path, where
    // overlapping filters such as `/imu`, `/imu/` and `/` must not leak into
    // each other.
    assert_selects(transport, &broker, &publisher, &fixture.topics, &pairs);

    broker.stop().expect("stop");
}

#[test]
fn native_node_matches_the_shared_filter_table() {
    run_table(Transport::Native);
}

#[test]
fn websocket_node_matches_the_shared_filter_table() {
    run_table(Transport::WebSocket);
}

#[test]
fn every_transport_rejects_an_empty_filter() {
    let _guard = lock_brokers();
    let broker = RobotBusBroker::start(ephemeral_robot_bus_config()).expect("start broker");
    let invalid = fixture().invalid_filters;
    assert!(!invalid.is_empty());
    for transport in [Transport::Native, Transport::WebSocket] {
        let mut node = node_for(transport, &broker, "parity-invalid");
        for filter in &invalid {
            let err = node
                .create_subscription_raw(filter, Arc::new(|_| {}), None)
                .expect_err(&format!("{transport:?} accepted filter {filter:?}"));
            assert!(
                err.to_string().contains("must not be empty"),
                "{transport:?}: unexpected error {err}"
            );
        }
        node.shutdown().ok();
    }
    broker.stop().expect("stop");
}
