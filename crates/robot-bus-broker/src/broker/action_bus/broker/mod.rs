//! Action bus broker: dual-ROUTER broker with worker registry and goal table.
//!
//! Mirrors the ROS 2 action semantics: a client sends a goal, then receives
//! zero or more feedback messages, and finally one result. Unlike the service
//! bus (REQ client, one response), the action client is a DEALER so it can
//! receive multiple responses for the same goal.
//!
//! The broker parses only the UTF-8 `action_name`, `goal_id` (UTF-8), and the
//! `GOAL/FEEDBACK/RESULT/CANCEL` control tokens. The `body` frame is forwarded
//! as opaque bytes — no protobuf dependency.

mod goals;
mod registry;
mod wire;

pub use goals::GoalTable;
pub(crate) use goals::{GoalEntry, GoalReply, extend_hops, hop_contains};
pub use registry::WorkerRegistry;
pub use wire::{build_client_reply, build_error_body, build_worker_cancel, build_worker_goal};

#[cfg(test)]
mod tests {
    use super::super::protocol::{ERR_NO_WORKER, ERR_WORKER_DIED};
    use super::*;
    use std::time::{Duration, Instant};

    fn now() -> Instant {
        Instant::now()
    }

    // ── WorkerRegistry ──

    #[test]
    fn registry_register_and_select() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register(b"w1".to_vec(), "act.x".into(), t);
        assert_eq!(r.worker_count("act.x"), 1);
        assert!(r.is_alive(b"w1"));
        let picked = r.select_worker("act.x");
        assert_eq!(picked, Some(b"w1".to_vec()));
    }

    #[test]
    fn registry_select_none_when_empty() {
        let mut r = WorkerRegistry::new();
        assert_eq!(r.select_worker("act.missing"), None);
        assert_eq!(r.worker_count("act.missing"), 0);
    }

    #[test]
    fn registry_round_robin_balances() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register(b"w1".to_vec(), "act".into(), t);
        r.register(b"w2".to_vec(), "act".into(), t);
        let first = r.select_worker("act").unwrap();
        let second = r.select_worker("act").unwrap();
        let third = r.select_worker("act").unwrap();
        assert_eq!(first, b"w1".to_vec());
        assert_eq!(second, b"w2".to_vec());
        assert_eq!(third, b"w1".to_vec());
    }

    #[test]
    fn registry_release_decrements() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register(b"w1".to_vec(), "act".into(), t);
        let _ = r.select_worker("act");
        r.release_worker(b"w1");
        assert_eq!(r.select_worker("act"), Some(b"w1".to_vec()));
    }

    #[test]
    fn registry_sweep_evicts_dead() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register(b"w1".to_vec(), "act".into(), t);
        let dead = r.sweep_dead(t + Duration::from_secs(10), Duration::from_secs(1));
        assert_eq!(dead, vec![(b"w1".to_vec(), "act".into())]);
        assert!(!r.is_alive(b"w1"));
        assert_eq!(r.worker_count("act"), 0);
    }

    #[test]
    fn registry_reregister_moves_action() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register(b"w1".to_vec(), "act.a".into(), t);
        r.register(b"w1".to_vec(), "act.b".into(), t);
        assert_eq!(r.worker_count("act.a"), 0);
        assert_eq!(r.worker_count("act.b"), 1);
        assert_eq!(r.select_worker("act.b"), Some(b"w1".to_vec()));
    }

    // ── GoalTable ──

    #[test]
    fn goal_table_insert_remove() {
        let mut g = GoalTable::new();
        g.insert(
            b"g1".to_vec(),
            b"c1".to_vec(),
            b"w1".to_vec(),
            b"act".to_vec(),
        );
        assert_eq!(g.len(), 1);
        assert!(g.get(b"g1").is_some());
        let e = g.remove(b"g1").unwrap();
        assert_eq!(e.client_identity, b"c1");
        assert_eq!(e.worker_identity, b"w1");
        assert_eq!(e.goal_id, b"g1");
        assert_eq!(g.len(), 0);
    }

    #[test]
    fn goal_table_evict_worker_drops_owned() {
        let mut g = GoalTable::new();
        g.insert(
            b"g1".to_vec(),
            b"c1".to_vec(),
            b"w1".to_vec(),
            b"act".to_vec(),
        );
        g.insert(
            b"g2".to_vec(),
            b"c2".to_vec(),
            b"w2".to_vec(),
            b"act".to_vec(),
        );
        g.insert(
            b"g3".to_vec(),
            b"c3".to_vec(),
            b"w1".to_vec(),
            b"act".to_vec(),
        );
        let dropped = g.evict_worker(b"w1");
        assert_eq!(dropped.len(), 2);
        assert!(g.get(b"g1").is_none());
        assert!(g.get(b"g3").is_none());
        assert!(g.get(b"g2").is_some());
    }

    #[test]
    fn goal_table_evict_unknown_worker_is_empty() {
        let mut g = GoalTable::new();
        g.insert(
            b"g1".to_vec(),
            b"c1".to_vec(),
            b"w1".to_vec(),
            b"act".to_vec(),
        );
        assert!(g.evict_worker(b"wX").is_empty());
        assert_eq!(g.len(), 1);
    }

    // ── Frame building ──

    #[test]
    fn build_worker_goal_order() {
        let f = build_worker_goal(b"wid", b"cid", b"act", b"gid", b"body");
        assert_eq!(
            f,
            vec![
                b"wid".to_vec(),
                b"cid".to_vec(),
                b"act".to_vec(),
                b"gid".to_vec(),
                b"GOAL".to_vec(),
                b"body".to_vec(),
            ]
        );
    }

    #[test]
    fn build_worker_cancel_order() {
        let f = build_worker_cancel(b"wid", b"cid", b"act", b"gid", b"body");
        assert_eq!(f[4], b"CANCEL".to_vec());
    }

    #[test]
    fn build_client_reply_order() {
        let r = build_client_reply(b"cid", b"act", b"gid", b"FEEDBACK", b"fb");
        assert_eq!(
            r,
            vec![
                b"cid".to_vec(),
                b"act".to_vec(),
                b"gid".to_vec(),
                b"FEEDBACK".to_vec(),
                b"fb".to_vec(),
            ]
        );
    }

    #[test]
    fn build_error_body_format() {
        let err = build_error_body(ERR_NO_WORKER, b"act.x");
        assert_eq!(&err[..9], b"NO_WORKER");
        assert_eq!(err[9], 0);
        assert_eq!(&err[10..], b"act.x");
    }

    #[test]
    fn build_error_body_worker_died() {
        let err = build_error_body(ERR_WORKER_DIED, b"act.x");
        assert_eq!(&err[..11], b"WORKER_DIED");
        assert_eq!(err[11], 0);
    }
}
