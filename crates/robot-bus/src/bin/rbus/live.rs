//! Live diagnostics subscribe via the advertised XPUB, including across a federation.
use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use prost_reflect::{DescriptorPool, DynamicMessage, MessageDescriptor, SerializeOptions};
use robot_bus::{BusError, DEFAULT_API_DISCOVER_PATH, DiscoverResponse, Subscriber};
use serde_json::json;

use super::{BrokerApi, TOPICS_PATH, TopicRow, encode_topic_path};

impl BrokerApi<'_> {
    fn subscribe(&self, name: &str) -> Result<Subscriber> {
        ensure!(
            !name.trim().is_empty() && !name.ends_with('/'),
            "expected an exact topic name, got {name:?}"
        );
        let (discovery, _) = self.get::<DiscoverResponse>(DEFAULT_API_DISCOVER_PATH)?;
        let host = discovery.to_announcement(self.base)?.advertise_host;
        let endpoint = robot_bus::transports::tcp_endpoint(&host, discovery.message_xpub_port);
        let sub =
            Subscriber::new(Some(&endpoint)).with_context(|| format!("connect to {endpoint}"))?;
        sub.subscribe(name)?;
        Ok(sub)
    }

    fn registered_type(&self, name: &str) -> Result<Option<String>> {
        // The local monitoring API includes types learned from active subscriptions.
        let path = format!("{TOPICS_PATH}/{}", encode_topic_path(name));
        let Ok((row, _)) = self.get::<TopicRow>(&path) else {
            return Ok(None);
        };
        if row.name != name {
            // Some brokers normalize "imu" to "/imu" on the HTTP route.
            return Ok(None);
        }
        ensure!(
            row.conflict_types.is_empty(),
            "conflicting types for {name}. Specify --type or --raw"
        );
        Ok(row.type_name)
    }

    pub(super) fn echo(
        &self,
        name: &str,
        once: bool,
        type_name: Option<String>,
        raw: bool,
        timeout: Duration,
    ) -> Result<()> {
        let mut descriptor = type_name.as_deref().map(message_descriptor).transpose()?;
        let sub = self.subscribe(name)?;
        let auto = !raw && type_name.is_none();
        let mut detected = None;
        let mut next_lookup = None;
        let mut out = io::stdout().lock();
        loop {
            let payload = receive(&sub, name, timeout)?;
            // Look up after subscribing so the first sample can use a remote type.
            // Long-running echo also follows late registrations and broker restarts.
            if auto && next_lookup.is_none_or(|next| Instant::now() >= next) {
                let current = self.registered_type(name)?;
                if next_lookup.is_none() || current != detected {
                    descriptor = current
                        .as_deref()
                        .and_then(|ty| message_descriptor(ty).ok());
                    if descriptor.is_none() && !self.json {
                        eprintln!(
                            "No known Protobuf type for {name}. Showing hex. Use --type to decode."
                        );
                    }
                    detected = current;
                }
                next_lookup = Some(Instant::now() + Duration::from_secs(1));
            }
            if let Some(desc) = &descriptor {
                let message = DynamicMessage::decode(desc.clone(), payload.as_slice())
                    .with_context(|| {
                        format!(
                            "cannot decode {name} as {}. Check --type or use --raw",
                            desc.full_name()
                        )
                    })?;
                // Zero sensor readings and false flags are meaningful in a live trace.
                let options = SerializeOptions::new().skip_default_fields(false);
                if self.json {
                    message.serialize_with_options(
                        &mut serde_json::Serializer::new(&mut out),
                        &options,
                    )?;
                } else {
                    message.serialize_with_options(
                        &mut serde_json::Serializer::pretty(&mut out),
                        &options,
                    )?;
                }
                writeln!(out)?;
            } else {
                let mut hex = String::with_capacity(payload.len() * 2);
                for byte in &payload {
                    write!(hex, "{byte:02x}")?;
                }
                if self.json {
                    writeln!(out, "{}", json!({"hex": hex, "size": payload.len()}))?;
                } else {
                    writeln!(out, "{} bytes: {hex}", payload.len())?;
                }
            }
            if once {
                return Ok(());
            }
        }
    }

    pub(super) fn hz(&self, name: &str, once: bool, timeout: Duration) -> Result<()> {
        let sub = self.subscribe(name)?;
        receive(&sub, name, timeout)?;
        let mut start = Instant::now();
        let mut intervals = 0u64;
        let mut out = io::stdout().lock();
        loop {
            receive(&sub, name, timeout)
                .context("waiting for another sample to measure frequency")?;
            let now = Instant::now();
            intervals += 1;
            let elapsed = now.duration_since(start);
            if elapsed < Duration::from_secs(1) {
                continue;
            }
            let seconds = elapsed.as_secs_f64();
            let hz = intervals as f64 / seconds;
            if self.json {
                writeln!(
                    out,
                    "{}",
                    json!({"topic": name, "hz": hz, "samples": intervals+1, "seconds": seconds})
                )?;
            } else {
                writeln!(
                    out,
                    "{name}  {hz:.2} Hz  ({} samples in {seconds:.3} s)",
                    intervals + 1
                )?;
            }
            if once {
                return Ok(());
            }
            // Last arrival is the next window's starting point.
            start = now;
            intervals = 0;
        }
    }
}

fn message_descriptor(ty: &str) -> Result<MessageDescriptor> {
    DescriptorPool::decode(robot_bus_msgs::FILE_DESCRIPTOR_SET)?
        .get_message_by_name(ty)
        .with_context(|| format!("unknown Protobuf type {ty:?}. Use a full name such as sensor_msgs.msg.v1.Imu or --raw"))
}

// SUB does prefix matching. Ignore sibling topics without extending the deadline.
fn receive(sub: &Subscriber, name: &str, timeout: Duration) -> Result<Vec<u8>> {
    let started = Instant::now();
    while let Some(remaining) = timeout.checked_sub(started.elapsed()) {
        match sub.receive(Some(remaining)) {
            Ok((topic, payload)) if topic == name => return Ok(payload),
            Ok(_) => continue,
            Err(BusError::Timeout(_)) => break,
            Err(err) => return Err(err.into()),
        }
    }
    bail!(
        "no message for {name} within {} ms via {}. Check the publisher, topic name and XPUB connectivity",
        timeout.as_millis(),
        sub.endpoint()
    )
}
