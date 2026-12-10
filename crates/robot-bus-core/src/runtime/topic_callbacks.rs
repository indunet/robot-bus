//! Shared topic → subscription callback matching for executors.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::message_bus::topic_filter_matches;
use crate::runtime::callback_group::SubscriptionCallback;

/// Invoke `f` for each unique callback whose filter selects `topic`
/// (see [`topic_filter_matches`]).
pub fn for_each_matching_callback(
    topic: &str,
    topic_callbacks: &HashMap<String, Vec<SubscriptionCallback>>,
    mut f: impl FnMut(&SubscriptionCallback),
) {
    if topic_callbacks.len() == 1 {
        if let Some((filter, entries)) = topic_callbacks.iter().next() {
            if let [entry] = entries.as_slice() {
                if topic_filter_matches(filter, topic) {
                    f(entry);
                }
                return;
            }
        }
    }
    let mut seen = HashSet::new();

    if let Some(exact) = topic_callbacks.get(topic) {
        for entry in exact {
            let ptr = Arc::as_ptr(&entry.callback) as *const ();
            if seen.insert(ptr) {
                f(entry);
            }
        }
    }

    for (pattern, callbacks) in topic_callbacks {
        if pattern.as_str() == topic || !topic_filter_matches(pattern, topic) {
            continue;
        }
        for entry in callbacks {
            let ptr = Arc::as_ptr(&entry.callback) as *const ();
            if seen.insert(ptr) {
                f(entry);
            }
        }
    }
}
