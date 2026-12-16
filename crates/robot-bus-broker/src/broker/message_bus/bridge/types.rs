//! Demand-scoped type names. A TYPES frame replaces one link's advertisements.
//! No schema or type header travels on the DATA path.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{CMD_TYPES, Forwarder, HOP_SEP, link::topic_wanted, should_federate};

// One shortest path per (topic, protobuf name). A path consists of plain broker IDs.
pub(super) type Routes = BTreeMap<(String, String), String>;

fn allowed(topic: &str) -> bool {
    !topic.is_empty()
        && should_federate(topic)
        && !crate::runtime::retained_topic::is_internal_topic(topic)
}

impl Forwarder {
    pub(super) fn receive_types(&mut self, idx: usize, frames: &[Vec<u8>]) {
        let rows = frames.chunks_exact(3);
        if !rows.remainder().is_empty() {
            return;
        }
        let link = &mut self.links[idx];
        let mut received = Routes::new();
        for row in rows {
            let (Ok(topic), Ok(name), Ok(path)) = (
                std::str::from_utf8(&row[0]),
                std::str::from_utf8(&row[1]),
                std::str::from_utf8(&row[2]),
            ) else {
                return;
            };
            if !allowed(topic)
                || name.is_empty()
                || !topic_wanted(&link.sent_demand, topic)
                || path.rsplit(HOP_SEP).next() != Some(link.peer_id.as_str())
                || path.split(HOP_SEP).any(|id| id.is_empty() || id == self.id)
            {
                continue;
            }
            received.insert((topic.to_owned(), name.to_owned()), path.to_owned());
        }
        if received != link.received_types {
            link.received_types = received;
            self.types_dirty = true;
        }
    }

    pub(super) fn sync_types(&mut self) {
        if !self.types_dirty && (self.links.is_empty() || !self.topic_types.local_changed()) {
            return;
        }
        self.types_dirty = false;
        let mut remote: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut routes = Routes::new();
        for link in self.links.iter_mut().filter(|l| l.active()) {
            link.received_types
                .retain(|(topic, _), _| topic_wanted(&link.sent_demand, topic));
            for ((topic, name), path) in &link.received_types {
                remote
                    .entry(topic.clone())
                    .or_default()
                    .insert(name.clone());
                let candidate = format!("{path}{HOP_SEP}{}", self.id);
                let route = routes
                    .entry((topic.clone(), name.clone()))
                    .or_insert_with(|| candidate.clone());
                if (candidate.matches(HOP_SEP).count(), &candidate)
                    < (route.matches(HOP_SEP).count(), route)
                {
                    *route = candidate;
                }
            }
        }
        self.topic_types.replace_remote(remote);

        for (topic, name) in self.topic_types.local_types() {
            if allowed(&topic) {
                routes.insert((topic, name), self.id.clone());
            }
        }
        for link in self.links.iter_mut().filter(|l| l.active()) {
            if link.peer_demand.is_empty() {
                link.sent_types = None;
                continue;
            }
            let desired: Routes = routes
                .iter()
                .filter(|((topic, _), path)| {
                    link.wants(topic) && !path.split(HOP_SEP).any(|id| id == link.peer_id)
                })
                .map(|(key, path)| (key.clone(), path.clone()))
                .collect();
            if link.sent_types.as_ref() == Some(&desired) {
                continue;
            }
            let mut frames = vec![CMD_TYPES];
            for ((topic, name), hops) in &desired {
                frames.extend([topic.as_bytes(), name.as_bytes(), hops.as_bytes()]);
            }
            if link.send(self.router.as_ref(), &frames) {
                link.sent_types = Some(desired);
            }
        }
    }
}
