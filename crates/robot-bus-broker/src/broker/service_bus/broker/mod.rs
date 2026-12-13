//! Service bus broker: dual-ROUTER load-balancing broker with worker registry.
//!
//! The broker parses only the UTF-8 `service_name` frame and the READY/HEARTBEAT/
//! DISCONNECT control frames. The request/response `body` frame is forwarded
//! as opaque bytes — no protobuf dependency.

mod inflight;
mod registry;
mod wire;

pub use inflight::{InFlightEntry, InFlightTable};
pub(crate) use inflight::{extend_hops, hop_contains};
pub use registry::{WorkerRegistry, WorkerSource};
pub use wire::{
    ERR_CALL_TIMEOUT, ERR_NO_WORKER, ERR_WORKER_DIED, build_client_reply, build_error_body,
    build_worker_forward, parse_service_name,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn now() -> Instant {
        Instant::now()
    }

    #[test]
    fn registry_register_and_select() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register(b"w1".to_vec(), "svc.x".into(), t);
        assert_eq!(r.worker_count("svc.x"), 1);
        assert!(r.is_alive(b"w1"));
        let picked = r.select_worker("svc.x");
        assert_eq!(picked, Some(b"w1".to_vec()));
    }

    #[test]
    fn graph_workers_are_local_only() {
        use crate::console_topics::{CONTROL_SUBSCRIBE, GRAPH_LOOKUP};
        let mut r = WorkerRegistry::new();
        for name in CONTROL_SUBSCRIBE
            .iter()
            .copied()
            .chain([GRAPH_LOOKUP, "/echo"])
        {
            r.register(name.as_bytes().to_vec(), name.into(), now());
            assert!(r.has_local(name));
        }
        let offers = r.advertise_snapshot("hub");
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].0, "/echo");
    }

    #[test]
    fn registry_select_none_when_empty() {
        let mut r = WorkerRegistry::new();
        assert_eq!(r.select_worker("svc.missing"), None);
        assert_eq!(r.worker_count("svc.missing"), 0);
    }

    #[test]
    fn registry_round_robin_balances() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register(b"w1".to_vec(), "svc".into(), t);
        r.register(b"w2".to_vec(), "svc".into(), t);
        // round-robin: first -> w1, second -> w2, third -> w1
        let first = r.select_worker("svc").unwrap();
        let second = r.select_worker("svc").unwrap();
        let third = r.select_worker("svc").unwrap();
        assert_eq!(first, b"w1".to_vec());
        assert_eq!(second, b"w2".to_vec());
        assert_eq!(third, b"w1".to_vec());
    }

    #[test]
    fn selection_does_not_reserve_a_worker() {
        let mut r = WorkerRegistry::new();
        r.register(b"w1".to_vec(), "svc".into(), now());
        for _ in 0..3 {
            assert_eq!(r.select_worker("svc"), Some(b"w1".to_vec()));
        }
    }

    #[test]
    fn one_heartbeat_refreshes_all_peer_bindings() {
        let mut r = WorkerRegistry::new();
        let t = now();
        let timeout = Duration::from_secs(2);
        for name in ["first", "second"] {
            r.register_federated(
                b"fed/a".to_vec(),
                name.into(),
                t,
                "a".into(),
                "a".into(),
                "a".into(),
            );
        }
        r.heartbeat(b"fed/a", t + timeout);
        assert!(r.sweep_dead(t + Duration::from_secs(3), timeout).is_empty());
        assert_eq!(r.services_of(b"fed/a").len(), 2);
        assert_eq!(r.sweep_dead(t + Duration::from_secs(5), timeout).len(), 1);
        assert_eq!(r.worker_count("first") + r.worker_count("second"), 0);
    }

    #[test]
    fn registry_sweep_evicts_dead() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register(b"w1".to_vec(), "svc".into(), t);
        // simulate heartbeat far in the past via a large timeout
        r.sweep_dead(t + Duration::from_secs(10), Duration::from_secs(1));
        assert!(!r.is_alive(b"w1"));
        assert_eq!(r.worker_count("svc"), 0);
    }

    #[test]
    fn registry_remove() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register(b"w1".to_vec(), "svc".into(), t);
        r.remove(b"w1");
        assert!(!r.is_alive(b"w1"));
        assert_eq!(r.worker_count("svc"), 0);
    }

    #[test]
    fn registry_reregister_moves_service() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register(b"w1".to_vec(), "svc.a".into(), t);
        r.register(b"w1".to_vec(), "svc.b".into(), t);
        assert_eq!(r.worker_count("svc.a"), 0);
        assert_eq!(r.worker_count("svc.b"), 1);
        assert_eq!(r.select_worker("svc.b"), Some(b"w1".to_vec()));
    }

    #[test]
    fn parse_service_name_valid() {
        let frames = vec![
            b"client1".to_vec(),
            b"svc.x".to_vec(),
            b"req1".to_vec(),
            b"body".to_vec(),
        ];
        assert_eq!(parse_service_name(&frames), Some(b"svc.x".as_slice()));
    }

    #[test]
    fn parse_service_name_missing() {
        assert_eq!(parse_service_name(&[b"only".to_vec()]), None);
        assert_eq!(parse_service_name(&[]), None);
    }

    #[test]
    fn parse_service_name_empty() {
        let frames = vec![b"client".to_vec(), b"".to_vec(), b"req".to_vec()];
        assert_eq!(parse_service_name(&frames), None);
    }

    #[test]
    fn build_worker_forward_order() {
        let fwd = build_worker_forward(b"wid", b"cid", b"svc", b"rid", b"body");
        assert_eq!(
            fwd,
            vec![
                b"wid".to_vec(),
                b"cid".to_vec(),
                b"svc".to_vec(),
                b"rid".to_vec(),
                b"body".to_vec(),
            ]
        );
    }

    #[test]
    fn build_client_reply_order_req() {
        let reply = build_client_reply(b"cid", b"svc", b"rid", b"body", true);
        assert_eq!(
            reply,
            vec![
                b"cid".to_vec(),
                b"".to_vec(),
                b"svc".to_vec(),
                b"rid".to_vec(),
                b"body".to_vec(),
            ]
        );
    }

    #[test]
    fn build_client_reply_order_dealer() {
        let reply = build_client_reply(b"cid", b"svc", b"rid", b"body", false);
        assert_eq!(
            reply,
            vec![
                b"cid".to_vec(),
                b"svc".to_vec(),
                b"rid".to_vec(),
                b"body".to_vec()
            ]
        );
    }

    #[test]
    fn build_error_body_format() {
        let err = build_error_body(ERR_NO_WORKER, b"svc.x");
        assert_eq!(&err[..9], b"NO_WORKER");
        assert_eq!(err[9], 0);
        assert_eq!(&err[10..], b"svc.x");
    }

    #[test]
    fn build_error_body_worker_died() {
        let err = build_error_body(ERR_WORKER_DIED, b"svc.x");
        assert_eq!(&err[..11], b"WORKER_DIED");
        assert_eq!(err[11], 0);
        assert_eq!(&err[12..], b"svc.x");
    }

    #[test]
    fn inflight_evict_worker() {
        let mut t = InFlightTable::new();
        t.insert(InFlightEntry {
            client_identity: b"c1".to_vec(),
            worker_identity: b"w1".to_vec(),
            service: b"svc".to_vec(),
            request_id: b"r1".to_vec(),
            has_req_delim: true,
            started: Instant::now(),
        });
        t.insert(InFlightEntry {
            client_identity: b"c2".to_vec(),
            worker_identity: b"w2".to_vec(),
            service: b"svc".to_vec(),
            request_id: b"r2".to_vec(),
            has_req_delim: false,
            started: Instant::now(),
        });
        let dropped = t.evict_worker(b"w1");
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].request_id, b"r1");
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn registry_local_preferred_over_federated() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register_federated(
            b"fed/b".to_vec(),
            "svc".into(),
            t,
            "b".into(),
            "b".into(),
            "b".into(),
        );
        r.register(b"local".to_vec(), "svc".into(), t);
        assert_eq!(r.select_worker("svc"), Some(b"local".to_vec()));
        assert_eq!(r.select_worker("svc"), Some(b"local".to_vec()));
    }

    #[test]
    fn registry_select_avoids_hops() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register_federated(
            b"fed/a".to_vec(),
            "svc".into(),
            t,
            "a".into(),
            "a".into(),
            "a".into(),
        );
        assert_eq!(r.select_worker_avoiding_hops("svc", "a"), None);
        assert_eq!(
            r.select_worker_avoiding_hops("svc", "c"),
            Some(b"fed/a".to_vec())
        );
    }

    #[test]
    fn registry_federated_multi_service_same_identity() {
        let mut r = WorkerRegistry::new();
        let t = now();
        r.register_federated(
            b"fed/b".to_vec(),
            "svc.a".into(),
            t,
            "b".into(),
            "b".into(),
            "b".into(),
        );
        r.register_federated(
            b"fed/b".to_vec(),
            "svc.b".into(),
            t,
            "b".into(),
            "b".into(),
            "b".into(),
        );
        assert_eq!(r.worker_count("svc.a"), 1);
        assert_eq!(r.worker_count("svc.b"), 1);
        assert_eq!(r.services_of(b"fed/b").len(), 2);
    }

    #[test]
    fn hop_extend_and_contains() {
        assert!(!hop_contains("", "a"));
        assert!(hop_contains("a,b", "b"));
        assert_eq!(extend_hops("", "a"), "a");
        assert_eq!(extend_hops("a", "b"), "a,b");
    }
}
