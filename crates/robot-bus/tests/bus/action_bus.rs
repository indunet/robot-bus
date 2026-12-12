use std::sync::Arc;
use std::time::Duration;

use crate::common::BrokerProcess;
use robot_bus::action_bus::{ActionClient, ActionKind};
use robot_bus::errors::BusError;
use robot_bus::worker_thread::WorkerThread;

#[test]
fn action_goal_feedback_result() {
    let broker = BrokerProcess::spawn_action();
    let handler: robot_bus::ActionGoalHandler = Arc::new(|body, ctx| {
        ctx.publish_feedback(b"step-1");
        ctx.publish_feedback(b"step-2");
        [b"done:", body].concat()
    });
    let worker =
        WorkerThread::spawn_action("act.demo", handler, &broker.backend_endpoint).expect("worker");
    std::thread::sleep(Duration::from_millis(100));
    let client = ActionClient::new(Some(&broker.frontend_endpoint)).expect("client");
    let messages = client
        .send_goal("act.demo", b"fly", None, Some(Duration::from_secs(30)))
        .expect("goal");
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].kind, ActionKind::Feedback);
    assert_eq!(messages[0].body, b"step-1");
    assert_eq!(messages[1].kind, ActionKind::Feedback);
    assert_eq!(messages[2].kind, ActionKind::Result);
    assert_eq!(messages[2].body, b"done:fly");
    worker.stop();
}

#[test]
fn action_no_worker() {
    let broker = BrokerProcess::spawn_action();
    let client = ActionClient::new(Some(&broker.frontend_endpoint)).expect("client");
    let err = client
        .send_goal("act.none", b"x", None, Some(Duration::from_secs(2)))
        .expect_err("expected error");
    assert!(matches!(err, BusError::NoWorker { .. }));
}

#[test]
fn worker_streams_feedback_before_cancellation() {
    let broker = BrokerProcess::spawn_action();
    let worker = WorkerThread::spawn_action(
        "act.cancel",
        Arc::new(|_, ctx| {
            ctx.publish_feedback(ctx.goal_id().as_bytes());
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !ctx.cancel_requested() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            vec![u8::from(ctx.cancel_requested())]
        }),
        &broker.backend_endpoint,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let client = ActionClient::new(Some(&broker.frontend_endpoint)).unwrap();
    let mut events = client.iter_goal(
        "act.cancel",
        b"",
        Some("goal-1"),
        Some(Duration::from_secs(5)),
    );
    let feedback = events.next().unwrap().unwrap();
    assert_eq!(feedback.kind, ActionKind::Feedback);
    assert_eq!(feedback.body, b"goal-1");
    client.submit_cancel("act.cancel", "goal-1", b"").unwrap();
    let result = events.next().unwrap().unwrap();
    assert_eq!(result.kind, ActionKind::Result);
    assert_eq!(result.body, [1]);
    worker.stop();
}
