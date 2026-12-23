//! Service bus participant API (DEALER client / DEALER worker).

mod client;
mod worker;

pub(crate) use client::ServiceIo;
pub use client::{MAX_IN_FLIGHT, ServiceClient};
pub use worker::{ServiceHandler, ServiceWorker};
