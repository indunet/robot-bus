//! Small checkout pool for bus RPC clients.
//!
//! Each bridge slot holds one client for the duration of a call. This bounds
//! concurrent work on a route even when the client supports multiple requests.

use std::ops::Deref;
use std::sync::{Condvar, Mutex};

use robot_bus::errors::Result;

use crate::deadline::Deadline;

pub(crate) struct ClientPool<C> {
    idle: Mutex<Vec<C>>,
    available: Condvar,
}

/// A checked-out client; returned to the pool on drop.
pub(crate) struct Pooled<'a, C> {
    pool: &'a ClientPool<C>,
    client: Option<C>,
}

impl<C> ClientPool<C> {
    pub(crate) fn new(clients: Vec<C>) -> Self {
        Self {
            idle: Mutex::new(clients),
            available: Condvar::new(),
        }
    }

    /// Take an idle client, blocking (without polling) until one is returned or the
    /// deadline expires with [`robot_bus::errors::BusError::Timeout`].
    pub(crate) fn acquire(&self, deadline: Deadline) -> Result<Pooled<'_, C>> {
        let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(client) = idle.pop() {
                return Ok(Pooled {
                    pool: self,
                    client: Some(client),
                });
            }
            let remaining = deadline.remaining()?;
            idle = self
                .available
                .wait_timeout(idle, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl<C> Deref for Pooled<'_, C> {
    type Target = C;

    fn deref(&self) -> &C {
        self.client
            .as_ref()
            .expect("pooled client present until drop")
    }
}

impl<C> Drop for Pooled<'_, C> {
    fn drop(&mut self) {
        if let Some(client) = self.client.take() {
            self.pool
                .idle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(client);
            self.pool.available.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn acquire_blocks_until_returned_and_times_out() {
        let pool = Arc::new(ClientPool::new(vec![1u32]));
        let first = pool.acquire(Deadline::new(Duration::from_secs(1))).unwrap();
        assert_eq!(*first, 1);

        // Exhausted: a second caller times out with a typed error.
        let err = pool
            .acquire(Deadline::new(Duration::from_millis(30)))
            .err()
            .expect("pool exhausted");
        assert!(matches!(err, robot_bus::errors::BusError::Timeout(_)));

        // Returning the client wakes a blocked waiter.
        let waiter = {
            let pool = Arc::clone(&pool);
            std::thread::spawn(move || {
                pool.acquire(Deadline::new(Duration::from_secs(2)))
                    .map(|c| *c)
                    .unwrap()
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        drop(first);
        assert_eq!(waiter.join().unwrap(), 1);
    }
}
