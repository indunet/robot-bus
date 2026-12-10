//! Message bus participant API (PUB / SUB).

mod publisher;
mod subscriber;

pub use publisher::Publisher;
pub use subscriber::Subscriber;

/// Whether a subscription `filter` selects `topic`.
///
/// A filter ending in `/` is a namespace and selects every topic under it;
/// any other filter selects only the identical topic, so `/imu` never sees
/// `/imu_raw`. ZeroMQ SUB sockets match raw byte prefixes, so receivers must
/// apply this after the socket filter.
pub fn topic_filter_matches(filter: &str, topic: &str) -> bool {
    topic == filter || (filter.ends_with('/') && topic.starts_with(filter))
}

#[cfg(test)]
mod tests {
    use super::topic_filter_matches;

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
