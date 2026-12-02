//! A single monotonic deadline for every phase of a bridge RPC.
use robot_bus::errors::{BusError, Result};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(crate) struct Deadline(Instant);

impl Deadline {
    pub(crate) fn new(timeout: Duration) -> Self {
        Self(Instant::now() + timeout)
    }

    /// Time left, or [`BusError::Timeout`] once the deadline has passed.
    pub(crate) fn remaining(self) -> Result<Duration> {
        self.0
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| BusError::Timeout("ROS bridge RPC deadline exceeded".into()))
    }
}
