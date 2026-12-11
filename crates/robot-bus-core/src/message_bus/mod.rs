//! Message bus participant API (PUB / SUB).

mod publisher;
mod subscriber;

pub use publisher::Publisher;
pub use subscriber::Subscriber;

/// Whether a subscription `filter` selects `topic`.
///
/// A filter ending in `/` is a namespace and selects every topic under it;
/// any other filter selects only the identical topic, so `/imu` never sees
/// `/imu_raw`. An empty filter selects nothing: it is not a valid subscription
/// (see [`validate_subscription_filter`]). ZeroMQ SUB sockets match raw byte
/// prefixes, so receivers must apply this after the socket filter.
///
/// This is the only definition of the rule. The native executor, the broker's
/// WebSocket fan-out and every SDK that matches on the client side must agree
/// with it; `tests/node/topic_filter_parity.rs` and the TypeScript tests pin it.
pub fn topic_filter_matches(filter: &str, topic: &str) -> bool {
    !filter.is_empty() && (topic == filter || (filter.ends_with('/') && topic.starts_with(filter)))
}

/// Reject subscription filters that can never select a topic.
///
/// An empty filter used to be a silent no-op on native nodes and on the
/// TypeScript client, while the broker's WebSocket server treated it as "every
/// topic". All entry points now refuse it up front.
pub fn validate_subscription_filter(filter: &str) -> crate::errors::Result<()> {
    if filter.is_empty() {
        return Err(crate::errors::BusError::Protocol(
            "topic filter must not be empty; use a topic name, or a name ending in '/' for a namespace"
                .into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{topic_filter_matches, validate_subscription_filter};

    #[test]
    fn empty_filter_selects_nothing_and_is_rejected() {
        assert!(!topic_filter_matches("", ""));
        assert!(!topic_filter_matches("", "/imu"));
        assert!(!topic_filter_matches("", "/"));
        assert!(validate_subscription_filter("").is_err());
        assert!(validate_subscription_filter("/imu").is_ok());
        assert!(validate_subscription_filter("/imu/").is_ok());
        assert!(validate_subscription_filter("/").is_ok());
    }

    #[test]
    fn root_namespace_filter_selects_every_absolute_topic() {
        assert!(topic_filter_matches("/", "/imu"));
        assert!(topic_filter_matches("/", "/a/b"));
        assert!(!topic_filter_matches("/", "imu"));
    }

    #[test]
    fn matching_is_case_sensitive_and_byte_exact() {
        assert!(!topic_filter_matches("/IMU", "/imu"));
        assert!(!topic_filter_matches("/imu", "/imu "));
        assert!(!topic_filter_matches("/imu/", "/imu\u{0}/x"));
    }

    #[test]
    fn plain_filter_is_exact() {
        assert!(topic_filter_matches("/imu", "/imu"));
        assert!(!topic_filter_matches("/imu", "/imu_raw"));
        assert!(!topic_filter_matches("/imu", "/imu/data"));
    }

    #[test]
    fn trailing_slash_filter_is_a_namespace() {
        assert!(topic_filter_matches("/imu/", "/imu/data"));
        assert!(topic_filter_matches("/imu/", "/imu/"));
        assert!(!topic_filter_matches("/imu/", "/imu"));
        assert!(!topic_filter_matches("/imu/", "/imu_raw/data"));
    }
}
