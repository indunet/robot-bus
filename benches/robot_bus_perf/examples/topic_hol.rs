//! Measure cross-topic head-of-line blocking on loopback, with one aggregate
//! bandwidth budget between the embedded broker and one or two subscribers.
use robot_bus::{Node, NodeOptions, Publisher, QosProfile, RobotBusBroker, RobotBusConfig};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

// Synthetic payloads: 15.6 Mbit/s total, 10.8 Mbit/s images. No decoding.
const TOPICS: [(&str, usize, usize); 5] = [
    ("rgb", 30, 20_000),
    ("depth", 30, 25_000),
    ("imu", 200, 500),
    ("joint", 200, 1750),
    ("hand", 100, 1500),
];
const SECONDS: usize = 10;
const IMU: usize = 2;
const MODES: [&str; 5] = ["open", "shared", "split", "depth1", "probe"];

fn broker() -> RobotBusBroker {
    let mut config = RobotBusConfig::default();
    config.ws.listen = (Ipv4Addr::LOCALHOST, 0).into();
    config.discovery.advertise_host = Some("127.0.0.1".into());
    config.console.enabled = false;
    for bind in [
        &mut config.message.xsub_bind,
        &mut config.message.xpub_bind,
        &mut config.message.fed_bind,
        &mut config.service.frontend_bind,
        &mut config.service.backend_bind,
        &mut config.action.frontend_bind,
        &mut config.action.backend_bind,
    ] {
        *bind = "tcp://127.0.0.1:0".into();
    }
    RobotBusBroker::start(config).unwrap()
}

// Forward client commands immediately. Each broker stream submits at most one
// chunk to the same rendezvous channel. No topic inspection or priority.
fn relay(
    upstream: SocketAddr,
    connections: usize,
    start: Arc<OnceLock<Instant>>,
    shaped: bool,
) -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::sync_channel::<(Arc<TcpStream>, Vec<u8>)>(0);
    thread::spawn(move || {
        for _ in 0..connections {
            let (client, _) = listener.accept().unwrap();
            let mut server = TcpStream::connect(upstream).unwrap();
            server.set_nodelay(true).unwrap();
            client.set_nodelay(true).unwrap();
            let mut back = server.try_clone().unwrap();
            let mut commands = client.try_clone().unwrap();
            thread::spawn(move || {
                let _ = io::copy(&mut commands, &mut back);
                let _ = back.shutdown(Shutdown::Both);
            });
            let tx = tx.clone();
            thread::spawn(move || {
                let client = Arc::new(client);
                let mut buf = [0; 4096];
                while let Ok(n) = server.read(&mut buf) {
                    if n == 0 || tx.send((client.clone(), buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                let _ = client.shutdown(Shutdown::Both);
            });
        }
    });
    thread::spawn(move || {
        let mut due = Instant::now();
        for (client, data) in rx {
            if shaped && let Some(t0) = start.get() {
                // Recover timer oversleep, but do not bank idle capacity.
                let rate = if t0.elapsed().as_secs() % 5 < 2 {
                    1_300_000.0
                } else {
                    3_000_000.0
                };
                due = due.max(Instant::now() - Duration::from_millis(1))
                    + Duration::from_secs_f64(data.len() as f64 / rate);
                thread::sleep(due.saturating_duration_since(Instant::now()));
            }
            let _ = (&*client).write_all(&data);
        }
    });
    addr
}

fn run(broker: &RobotBusBroker, transport: &str, mode: &str) {
    let ws = transport == "ws";
    let count = if matches!(mode, "split" | "probe") {
        2
    } else {
        1
    };
    let mut metrics: Vec<_> = TOPICS.iter().map(|t| t.0).collect();
    if mode == "probe" {
        metrics.push("imu_only");
    }
    let t0 = Arc::new(OnceLock::new());
    let port = if ws {
        broker.api_listen().port()
    } else {
        broker.discover.message_xpub_port
    };
    let addr = relay(
        (Ipv4Addr::LOCALHOST, port).into(),
        count,
        t0.clone(),
        mode != "open",
    );
    let mut opts = if ws {
        NodeOptions::ws_at(format!("http://{addr}"))
    } else {
        let mut opts = NodeOptions::tcp_at("127.0.0.1");
        opts.message_xpub = Some(format!("tcp://{addr}"));
        opts
    };
    opts.api_url = Some(broker.api_url());
    println!("trial {transport} {mode} broker={port} proxy={addr} connections={count}");
    let publisher = Publisher::new(Some(&format!(
        "tcp://127.0.0.1:{}",
        broker.discover.message_xsub_port
    )))
    .unwrap();
    let clock = Instant::now();
    let (tx, rx) = mpsc::channel();
    let mut workers = Vec::new();
    for group in 0..count {
        let mut node = Node::with_options(format!("hol-{group}"), opts.clone());
        let mut handles = Vec::new();
        for (i, (name, _, _)) in TOPICS.iter().enumerate() {
            let slot = match mode {
                "split" if usize::from(i >= IMU) != group => continue,
                "probe" if group == 1 && i != IMU => continue,
                "probe" if group == 1 => TOPICS.len(),
                _ => i,
            };
            let tx = tx.clone();
            let callback = Arc::new(move |data: &[u8]| {
                let now = clock.elapsed().as_micros() as u64;
                let sent = u64::from_le_bytes(data[..8].try_into().unwrap());
                tx.send((slot, if sent == 0 { None } else { Some(now - sent) }))
                    .unwrap();
            });
            handles.push(if mode == "depth1" {
                node.create_subscription_raw_with_qos(
                    name,
                    QosProfile::keep_last(1),
                    callback,
                    None,
                )
                .unwrap()
            } else {
                node.create_subscription_raw(name, callback, None).unwrap()
            });
        }
        workers.push((
            node.shutdown_handle().unwrap(),
            thread::spawn(move || {
                node.spin().unwrap();
                for handle in handles {
                    node.destroy_subscription(handle).unwrap();
                }
            }),
        ));
    }
    drop(tx);
    let mut buffers = TOPICS.map(|(_, _, bytes)| vec![0u8; bytes]);
    // Wait for every subscription to propagate, ignoring warm-up samples.
    let mut seen = vec![false; metrics.len()];
    let warmup = Instant::now();
    while !seen.iter().all(|&s| s) {
        assert!(
            warmup.elapsed() < Duration::from_secs(5),
            "missing topics: {seen:?}"
        );
        for (name, _, _) in TOPICS {
            publisher.publish(name, &[0; 8]).unwrap();
        }
        thread::sleep(Duration::from_millis(40));
        for (i, _) in rx.try_iter() {
            seen[i] = true;
        }
    }
    let mut sent = [0usize; TOPICS.len()];
    let start = *t0.get_or_init(Instant::now);
    // 600 Hz is a common multiple of all five publication rates.
    for tick in 0..SECONDS * 600 {
        thread::sleep(Duration::from_secs_f64(tick as f64 / 600.0).saturating_sub(start.elapsed()));
        for (i, (name, hz, _)) in TOPICS.iter().enumerate() {
            if tick % (600 / hz) != 0 {
                continue;
            }
            buffers[i][..8].copy_from_slice(&(clock.elapsed().as_micros() as u64).to_le_bytes());
            publisher.publish(name, &buffers[i]).unwrap();
            sent[i] += 1;
        }
    }
    println!("published in {:.3}s", start.elapsed().as_secs_f64());
    thread::sleep(Duration::from_millis(500));
    for (shutdown, worker) in workers {
        shutdown.shutdown();
        worker.join().unwrap();
    }
    let mut samples = vec![Vec::new(); metrics.len()];
    for (i, us) in rx.try_iter() {
        if let Some(us) = us {
            samples[i].push(us);
        }
    }
    for (i, values) in samples.iter_mut().enumerate() {
        values.sort_unstable();
        let n = values.len();
        let ms = |p: usize| values[(n * p).div_ceil(100) - 1] as f64 / 1000.;
        assert!(n > 0);
        println!(
            "{transport} {mode} {} {n}/{} p50={:.2} p95={:.2} p99={:.2} max={:.2} ms",
            metrics[i],
            sent.get(i).unwrap_or(&sent[IMU]),
            ms(50),
            ms(95),
            ms(99),
            ms(100)
        );
    }
}

fn main() {
    let requested: Vec<_> = std::env::args().skip(1).collect();
    for mode in &requested {
        assert!(MODES.contains(&mode.as_str()), "choose from {MODES:?}");
    }
    let broker = broker();
    for transport in ["tcp", "ws"] {
        for mode in MODES {
            if requested.is_empty() || requested.iter().any(|m| m == mode) {
                run(&broker, transport, mode);
            }
        }
    }
    broker.stop().unwrap();
}
