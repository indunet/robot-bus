//! Wake-driven blocking on `Future`s from plain threads (no async runtime).
//!
//! rclrs hands out `Promise`-style futures and has no runtime of its own. Bridge worker
//! threads block on them with a waker that unparks the thread, so a result is observed
//! the moment it is produced instead of on the next sleep tick.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::Duration;

use robot_bus::errors::{BusError, Result};

use crate::deadline::Deadline;

/// Upper bound on a single park, a safety net in case a future never wakes its waker.
const SAFETY_PARK: Duration = Duration::from_millis(20);

struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// A waker that unparks the calling thread.
pub(crate) fn current_thread_waker() -> Waker {
    Waker::from(Arc::new(ThreadWaker(thread::current())))
}

/// Block until `fut` completes or `deadline` passes ([`BusError::Timeout`], naming `what`).
pub(crate) fn block_on_until<F: Future + Unpin>(
    mut fut: F,
    deadline: Deadline,
    what: &str,
    cancelled: impl Fn() -> bool,
) -> Result<F::Output> {
    let waker = current_thread_waker();
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = Pin::new(&mut fut).poll(&mut cx) {
            return Ok(v);
        }
        if cancelled() {
            return Err(BusError::Cancelled { name: what.into() });
        }
        let remaining = deadline
            .remaining()
            .map_err(|_| BusError::Timeout(format!("timed out waiting for {what}")))?;
        thread::park_timeout(remaining.min(SAFETY_PARK));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_channel::oneshot;
    use std::time::Instant;

    #[test]
    fn wakes_promptly_when_future_completes() {
        let (tx, rx) = oneshot::channel::<u8>();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            tx.send(7).unwrap();
        });
        let started = Instant::now();
        let out =
            block_on_until(rx, Deadline::new(Duration::from_secs(2)), "test", || false).unwrap();
        assert_eq!(out, Ok(7));
        assert!(started.elapsed() < Duration::from_millis(500));
        sender.join().unwrap();
    }

    #[test]
    fn cancellation_preserves_pending_acceptance_for_cleanup() {
        let (tx, mut rx) = oneshot::channel::<u8>();
        let result = block_on_until(
            &mut rx,
            Deadline::new(Duration::from_secs(1)),
            "goal",
            || true,
        );
        assert!(matches!(result, Err(BusError::Cancelled { .. })));
        tx.send(1).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Some(1));
    }

    #[test]
    fn times_out_with_typed_error() {
        let (_tx, rx) = oneshot::channel::<u8>();
        let err = block_on_until(
            rx,
            Deadline::new(Duration::from_millis(40)),
            "thing",
            || false,
        )
        .err()
        .unwrap();
        match err {
            BusError::Timeout(msg) => assert!(msg.contains("thing")),
            other => panic!("expected Timeout, got {other:?}"),
        }
    }
}
