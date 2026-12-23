//! Fixed-rate CDR fan-out, with an independent Node/socket per subscriber.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use robot_bus::{Context, HighWaterMark, Node, NodeOptions, Publisher, QosProfile};

use crate::pacing::{cdr_prefix, msg_hwm, payload_len, wait_deadline};
use crate::support::env_usize;

#[derive(Default)]
struct Reader {
    ready: bool,
    // Indexed by publisher sequence. Zero means there was no callback.
    arrivals_ns: Vec<u64>,
    duplicates: usize,
    invalid: usize,
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[cfg(target_os = "linux")]
fn cpu_clock_ns(id: libc::clockid_t) -> std::io::Result<u64> {
    let mut ts = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime initializes ts on success.
    let ts = unsafe {
        if libc::clock_gettime(id, ts.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        ts.assume_init()
    };
    Ok(ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64)
}

pub fn run(ctx: &Context, transport: &str, options: &NodeOptions) -> Result<()> {
    let count = env_usize("TOPIC_CDR_FANOUT_SUBSCRIBERS", 1);
    let rate = env_usize("TOPIC_CDR_FANOUT_RATE", 10);
    let seconds = env_usize("TOPIC_CDR_FANOUT_SECONDS", 3);
    let planned = rate
        .checked_mul(seconds)
        .filter(|&n| n > 0 && count > 0)
        .ok_or("invalid fan-out settings")?;
    let hwm = HighWaterMark::new(msg_hwm(), msg_hwm());
    let prefix = cdr_prefix();
    let topic = format!("perf/{transport}/fanout");
    let mut nodes = Vec::with_capacity(count);
    let mut readers = Vec::with_capacity(count);
    let mut shutdown = Vec::with_capacity(count);
    let origin = Instant::now();
    let now_ns = move || origin.elapsed().as_nanos() as u64;

    // See `main.rs`: `separate` gives each subscriber and the publisher a context of its own.
    let separate = std::env::var("TOPIC_CDR_FANOUT_NODE_CONTEXTS").as_deref() == Ok("separate")
        && transport != "inproc";
    for id in 0..count {
        let node_ctx = if separate {
            Context::new()
        } else {
            ctx.clone()
        };
        let mut node = Node::with_context_options(
            &node_ctx,
            format!("fanout-{transport}-{id}"),
            options.clone(),
        );
        if !node.wait_for_broker(Some(Duration::from_secs(5))) {
            return Err("broker unavailable".into());
        }
        node.set_stream_hwm(hwm)?;
        let reader = Arc::new(Mutex::new(Reader {
            arrivals_ns: vec![0; planned],
            ..Reader::default()
        }));
        node.create_subscription_raw_with_qos(
            &topic,
            QosProfile::keep_last(hwm.rcv),
            Arc::new({
                let reader = Arc::clone(&reader);
                move |payload| {
                    let arrival = now_ns();
                    let mut reader = reader.lock().unwrap();
                    let Some(body) = payload
                        .strip_prefix(&prefix)
                        .filter(|p| p.len() == payload_len())
                    else {
                        reader.invalid += 1;
                        return;
                    };
                    let epoch = u64::from_le_bytes(body[8..16].try_into().unwrap());
                    let sequence = u64::from_le_bytes(body[16..24].try_into().unwrap());
                    match (epoch, sequence) {
                        (0, 0) => reader.ready = true,
                        (1, seq) if seq < planned as u64 => {
                            let slot = &mut reader.arrivals_ns[seq as usize];
                            if *slot == 0 {
                                *slot = arrival;
                            } else {
                                reader.duplicates += 1;
                            }
                        }
                        _ => reader.invalid += 1,
                    }
                }
            }),
            None,
        )?;
        shutdown.push(node.shutdown_handle()?);
        nodes.push(node);
        readers.push(reader);
    }
    let xsub = nodes[0].options().message_xsub_endpoint()?;
    let publisher_ctx = if separate {
        Context::new()
    } else {
        ctx.clone()
    };
    let publisher = Publisher::with_shared_context(&publisher_ctx, Some(&xsub), hwm)?;
    let workers: Vec<_> = nodes
        .into_iter()
        .map(|mut node| thread::spawn(move || node.spin()))
        .collect();
    let outcome = (|| -> Result<()> {
        let mut payload = vec![0; prefix.len() + payload_len()];
        payload[..prefix.len()].copy_from_slice(&prefix);
        let ready_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            publisher.publish(&topic, &payload)?;
            thread::sleep(Duration::from_millis(20));
            if readers.iter().all(|r| r.lock().unwrap().ready) {
                break;
            }
            if Instant::now() >= ready_deadline {
                return Err("not all subscribers received warmup".into());
            }
        }

        let mut sent_ns = Vec::with_capacity(planned);
        let body = &mut payload[prefix.len()..];
        body[8..16].copy_from_slice(&1_u64.to_le_bytes());
        #[cfg(target_os = "linux")]
        let process_start = cpu_clock_ns(libc::CLOCK_PROCESS_CPUTIME_ID)?;
        #[cfg(target_os = "linux")]
        let publisher_start = cpu_clock_ns(libc::CLOCK_THREAD_CPUTIME_ID)?;
        let start = Instant::now();
        let start_ns = now_ns();
        for seq in 0..planned {
            wait_deadline(start + Duration::from_secs_f64(seq as f64 / rate as f64));
            let ts = now_ns();
            let body = &mut payload[prefix.len()..];
            body[..8].copy_from_slice(&ts.to_le_bytes());
            body[16..24].copy_from_slice(&(seq as u64).to_le_bytes());
            publisher.publish(&topic, &payload)?;
            sent_ns.push(ts);
        }
        wait_deadline(start + Duration::from_secs(seconds as u64));
        let send_end_ns = now_ns();
        #[cfg(target_os = "linux")]
        let publisher_cpu_ns = Some(cpu_clock_ns(libc::CLOCK_THREAD_CPUTIME_ID)? - publisher_start);
        #[cfg(target_os = "linux")]
        let process_cpu_ns = Some(cpu_clock_ns(libc::CLOCK_PROCESS_CPUTIME_ID)? - process_start);
        #[cfg(not(target_os = "linux"))]
        let (publisher_cpu_ns, process_cpu_ns) = (None::<u64>, None::<u64>);
        thread::sleep(Duration::from_millis(100));
        let settled_ns = now_ns();
        let readers: Vec<_> = readers
            .iter()
            .map(|r| {
                let r = r.lock().unwrap();
                serde_json::json!({
                    "arrivals_ns": r.arrivals_ns, "duplicates": r.duplicates, "invalid": r.invalid,
                })
            })
            .collect();
        println!(
            "RAW fanout {}",
            serde_json::json!({
                "transport": transport, "data_bytes": payload_len(), "prefix": prefix,
                "target_hz": rate, "start_ns": start_ns, "send_end_ns": send_end_ns,
                "settled_ns": settled_ns, "sent_ns": sent_ns, "readers": readers,
                "process_cpu_ns": process_cpu_ns, "publisher_cpu_ns": publisher_cpu_ns,
            })
        );
        Ok(())
    })();
    for handle in shutdown {
        handle.shutdown();
    }
    for worker in workers {
        worker.join().expect("fan-out subscriber thread")?;
    }
    outcome
}
