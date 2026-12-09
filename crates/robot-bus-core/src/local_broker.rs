//! Same-host broker registry and instance probe.
//!
//! Brokers started in this process register their instance and inproc prefix here, so a
//! client or federation peer sharing the same ZMQ [`Context`] can pick `inproc://`.
//! For brokers in other processes, a probe over `ipc://` proves that a socket file
//! belongs to the instance advertised by `GET /api/v1/discover` (see
//! `DiscoverResponse::broker_instance`) before it is used.
//!
//! This module is compiled without the `broker` feature so client-only builds can query
//! the (then empty) registry and run the probe.
#![cfg_attr(not(feature = "broker"), allow(dead_code))]

use std::path::{Component, Path};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use uuid::Uuid;

use crate::zmq::{self, Context as ZmqContext, Socket, SocketType};

const PROBE: &[u8] = b"RBUS_FED_PROBE_V1";
const PROBE_ACK: &[u8] = b"RBUS_FED_PROBE_ACK_V1";
/// Total time budget for probing all sockets of one broker.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_millis(350);

// Keep the default inproc namespace for the first broker in each context.
// Reservations cover startup as well, so concurrent starts can't choose the same prefix.
static LOCAL_BROKERS: Mutex<Vec<LocalBroker>> = Mutex::new(Vec::new());

struct LocalBroker {
    context: ZmqContext,
    instance: Uuid,
    prefix: String,
    /// All three federation sockets are bound on inproc and ipc.
    joinable: bool,
    /// All client-facing sockets are bound on inproc and ipc.
    local: bool,
}

pub(crate) struct InprocRegistration {
    pub(crate) instance: Uuid,
    pub(crate) prefix: String,
}

impl InprocRegistration {
    pub(crate) fn reserve(context: &ZmqContext, instance: Uuid) -> Self {
        let mut brokers = LOCAL_BROKERS.lock().unwrap();
        let prefix = if brokers
            .iter()
            .any(|b| b.context.same_context(context) && b.prefix == "robot_bus")
        {
            format!("robot_bus/{}", instance.simple())
        } else {
            "robot_bus".to_owned()
        };
        brokers.push(LocalBroker {
            context: context.clone(),
            instance,
            prefix: prefix.clone(),
            joinable: false,
            local: false,
        });
        Self { instance, prefix }
    }

    pub(crate) fn set_joinable(&self, joinable: bool) {
        self.update(|broker| broker.joinable = joinable);
    }

    pub(crate) fn set_local(&self, local: bool) {
        self.update(|broker| broker.local = local);
    }

    fn update(&self, f: impl FnOnce(&mut LocalBroker)) {
        let mut brokers = LOCAL_BROKERS.lock().unwrap();
        if let Some(broker) = brokers.iter_mut().find(|b| b.instance == self.instance) {
            f(broker);
        }
    }
}

impl Drop for InprocRegistration {
    fn drop(&mut self) {
        let mut brokers = LOCAL_BROKERS.lock().unwrap();
        if let Some(idx) = brokers.iter().position(|b| b.instance == self.instance) {
            let broker = brokers.swap_remove(idx);
            drop(brokers);
            drop(broker);
        }
    }
}

fn find_prefix(
    context: &ZmqContext,
    instance: Uuid,
    ready: impl Fn(&LocalBroker) -> bool,
) -> Option<String> {
    LOCAL_BROKERS
        .lock()
        .unwrap()
        .iter()
        .find(|b| ready(b) && b.instance == instance && b.context.same_context(context))
        .map(|b| b.prefix.clone())
}

/// Inproc prefix of a live broker in `context` whose federation sockets are all inproc.
pub(crate) fn joinable_prefix(context: &ZmqContext, instance: Uuid) -> Option<String> {
    find_prefix(context, instance, |b| b.joinable)
}

/// Inproc prefix of a live broker in `context` that serves clients on every transport.
pub(crate) fn local_prefix(context: &ZmqContext, instance: Uuid) -> Option<String> {
    find_prefix(context, instance, |b| b.local)
}

/// Consume this control message without creating a join, worker, or routing entry.
pub(crate) fn answer_probe(
    router: &Socket,
    frames: &[Vec<u8>],
    instance: Option<Uuid>,
    channel: &str,
) -> bool {
    if frames.get(1).is_none_or(|f| f != PROBE) {
        return false;
    }
    if let (Some(instance), [identity, _, nonce]) = (instance, frames) {
        if nonce.len() == 16 {
            let _ = router.send_multipart(
                [
                    identity.as_slice(),
                    PROBE_ACK,
                    nonce.as_slice(),
                    instance.as_bytes(),
                    channel.as_bytes(),
                ],
                zmq::DONTWAIT,
            );
        }
    }
    true
}

/// Whether `endpoint` (`ipc://<absolute path>`) names an existing socket file.
pub(crate) fn is_local_socket(endpoint: &str) -> bool {
    let Some(path) = endpoint.strip_prefix("ipc://") else {
        return false;
    };
    let path = Path::new(path);
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    let Ok(metadata) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        metadata.file_type().is_socket()
    }
    #[cfg(not(unix))]
    {
        !metadata.is_dir() && !metadata.file_type().is_symlink()
    }
}

/// Prove that every `probes` endpoint is served by broker `instance` (within
/// [`PROBE_TIMEOUT`] in total), and that every `files` endpoint is a local socket file.
///
/// `files` covers sockets that cannot answer a probe (the XSUB / XPUB pair runs inside
/// libzmq's proxy); they share the broker's private IPC directory with the probed ones.
pub(crate) fn verify_ipc(
    context: &ZmqContext,
    probes: &[(String, &str)],
    files: &[String],
    instance: Uuid,
) -> bool {
    let all_local = probes
        .iter()
        .map(|(endpoint, _)| endpoint)
        .chain(files)
        .all(|endpoint| is_local_socket(endpoint));
    if !all_local {
        return false;
    }
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let verify = || -> Result<bool> {
        let sockets: Vec<_> = probes
            .iter()
            .map(|(endpoint, _)| {
                let socket = context.socket(SocketType::DEALER)?;
                socket.set_linger(0)?;
                socket.set_immediate(true)?;
                socket.connect(endpoint)?;
                Ok::<_, zmq::Error>(socket)
            })
            .collect::<std::result::Result<_, _>>()?;
        for (socket, (_, channel)) in sockets.iter().zip(probes) {
            let nonce = Uuid::new_v4();
            let remaining_ms = || {
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as i64
            };
            if socket.poll(zmq::POLLOUT, remaining_ms())? == 0 {
                return Ok(false);
            }
            socket.send_multipart([PROBE, nonce.as_bytes()], zmq::DONTWAIT)?;
            if socket.poll(zmq::POLLIN, remaining_ms())? == 0 {
                return Ok(false);
            }
            let frames = socket.recv_multipart(zmq::DONTWAIT)?;
            if !matches!(frames.as_slice(), [ack, echoed, id, bus]
                if ack == PROBE_ACK && echoed == nonce.as_bytes() && id == instance.as_bytes()
                    && bus == channel.as_bytes())
            {
                return Ok(false);
            }
        }
        Ok(true)
    };
    verify().unwrap_or(false)
}

/// Whether `host` (a name or IP literal, optionally bracketed) is this machine's loopback.
pub(crate) fn is_loopback_host(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_hosts() {
        for host in [
            "localhost",
            "LOCALHOST",
            "127.0.0.1",
            "127.1.2.3",
            "::1",
            "[::1]",
        ] {
            assert!(is_loopback_host(host), "{host}");
        }
        for host in ["robot.example", "192.0.2.1", "0.0.0.0", "2001:db8::1", ""] {
            assert!(!is_loopback_host(host), "{host}");
        }
    }
}
