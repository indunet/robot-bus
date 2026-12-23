//! Duplicate suppression for federated topic messages.
//!
//! Hop paths stop a message from returning to a broker it already visited, but they
//! cannot tell that two copies that reached a broker over *different* paths are the same
//! message. With three brokers linked in a triangle, a message published on A reaches C
//! directly and again through B, and a local subscriber on C would see it twice.
//!
//! The broker that first forwards a locally published message stamps it. The stamp rides in
//! the first element of the hop path. Receivers drop DATA without a valid stamp.
//!
//! ```text
//! hops = "<origin>#<epoch>#<seq>[,<relay>...]"
//! ```
//!
//! * `origin` is the publishing broker's id, which is what loop prevention already used.
//! * `epoch` is 8 hex digits that change every time that broker starts, so a restarted
//!   origin whose counter begins again at 1 is not mistaken for a replay.
//! * `seq` counts the origin's federated messages. It is shared by all topics.
//!
//! Receivers keep a sliding bit window per `(origin, epoch)`. The first copy of a sequence
//! number is accepted, later copies are dropped. The window tolerates reordering between
//! paths and between the two lanes of a link; a copy older than the window is treated as a
//! duplicate. The window must therefore outlast the backlog of a congested bulk lane: small
//! topics keep advancing the origin's sequence while a large message waits.

use std::collections::HashMap;
use std::time::Instant;

/// Sequence numbers remembered per origin. Must be a multiple of 64.
/// 32 KiB per origin; at 5000 federated messages per second it spans about 50 seconds.
pub(super) const WINDOW_BITS: u64 = 1 << 18;
const WORDS: usize = (WINDOW_BITS / 64) as usize;
/// Origins tracked at once. The least recently used one is dropped beyond this, so a
/// peer that invents origin ids cannot grow broker memory.
const MAX_ORIGINS: usize = 256;

/// A parsed `origin#epoch#seq` stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stamp<'a> {
    pub origin: &'a str,
    pub epoch: &'a str,
    pub seq: u64,
}

/// Length of [`Stamp::epoch`]. Fixed so that an ordinary broker id such as `rack#1#2` is
/// not mistaken for a stamp.
const EPOCH_LEN: usize = 8;

/// Short, per-start identifier for [`Stamp::epoch`], always [`EPOCH_LEN`] hex digits.
pub(super) fn epoch_tag(epoch: &str) -> String {
    let tag: String = epoch
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(EPOCH_LEN)
        .collect();
    format!("{tag:0<EPOCH_LEN$}")
}

/// First element of a hop path as a stamp, if it carries one.
pub(super) fn parse_stamp(hops: &str) -> Option<Stamp<'_>> {
    let first = hops.split(',').next()?;
    split_stamp(first)
}

/// Split one hop element into `(origin, epoch, seq)`. Broker ids may contain `#`, so the
/// two trailing fields are taken from the right.
fn split_stamp(element: &str) -> Option<Stamp<'_>> {
    let mut parts = element.rsplitn(3, '#');
    let seq = parts.next()?.parse::<u64>().ok()?;
    let epoch = parts.next()?;
    let origin = parts.next()?;
    let epoch_ok = epoch.len() == EPOCH_LEN && epoch.bytes().all(|b| b.is_ascii_hexdigit());
    (epoch_ok && !origin.is_empty()).then_some(Stamp { origin, epoch, seq })
}

/// The broker id a hop element stands for, with any stamp removed.
pub(super) fn hop_id(element: &str) -> &str {
    split_stamp(element).map_or(element, |s| s.origin)
}

/// Sliding window over the most recent sequence numbers of one `(origin, epoch)`.
struct SeqWindow {
    highest: u64,
    bits: Box<[u64]>,
    last_used: Instant,
}

impl SeqWindow {
    fn new(seq: u64, now: Instant) -> Self {
        let mut w = Self {
            highest: seq,
            bits: vec![0; WORDS].into_boxed_slice(),
            last_used: now,
        };
        w.set(seq);
        w
    }

    fn slot(seq: u64) -> (usize, u64) {
        let bit = seq % WINDOW_BITS;
        ((bit / 64) as usize, 1u64 << (bit % 64))
    }

    fn set(&mut self, seq: u64) {
        let (word, mask) = Self::slot(seq);
        self.bits[word] |= mask;
    }

    fn clear(&mut self, seq: u64) {
        let (word, mask) = Self::slot(seq);
        self.bits[word] &= !mask;
    }

    /// Record `seq`; returns `true` when it was already seen (or is too old to know).
    fn seen_before(&mut self, seq: u64, now: Instant) -> bool {
        self.last_used = now;
        if seq > self.highest {
            let advance = seq - self.highest;
            if advance >= WINDOW_BITS {
                self.bits.fill(0);
            } else {
                for s in (self.highest + 1)..seq {
                    self.clear(s);
                }
            }
            self.highest = seq;
            self.set(seq);
            return false;
        }
        if self.highest - seq >= WINDOW_BITS {
            return true;
        }
        let (word, mask) = Self::slot(seq);
        let seen = self.bits[word] & mask != 0;
        self.bits[word] |= mask;
        seen
    }
}

/// Per-broker duplicate filter over every origin it has heard from.
#[derive(Default)]
pub(super) struct Dedup {
    windows: HashMap<(String, String), SeqWindow>,
    dropped: u64,
}

impl Dedup {
    /// Whether the message with this stamp was already handled.
    pub(super) fn is_duplicate(&mut self, stamp: &Stamp<'_>, now: Instant) -> bool {
        let key = (stamp.origin.to_owned(), stamp.epoch.to_owned());
        if let Some(window) = self.windows.get_mut(&key) {
            let dup = window.seen_before(stamp.seq, now);
            self.dropped += u64::from(dup);
            return dup;
        }
        // A new epoch means the origin restarted: forget its older counters.
        self.windows.retain(|(origin, _), _| origin != stamp.origin);
        if self.windows.len() >= MAX_ORIGINS
            && let Some(oldest) = self
                .windows
                .iter()
                .min_by_key(|(_, w)| w.last_used)
                .map(|(k, _)| k.clone())
        {
            self.windows.remove(&oldest);
        }
        self.windows.insert(key, SeqWindow::new(stamp.seq, now));
        false
    }

    /// Copies suppressed since start.
    #[allow(dead_code)]
    pub(super) fn dropped(&self) -> u64 {
        self.dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const E1: &str = "00000001";
    const E2: &str = "00000002";

    fn stamp(origin: &str, epoch: &str, seq: u64) -> String {
        format!("{origin}#{epoch}#{seq}")
    }

    fn dup(d: &mut Dedup, origin: &str, epoch: &str, seq: u64) -> bool {
        let text = stamp(origin, epoch, seq);
        d.is_duplicate(&parse_stamp(&text).unwrap(), Instant::now())
    }

    #[test]
    fn parses_stamp_and_plain_ids() {
        let s = parse_stamp("broker-a#0a1b2c3d#42,broker-b").unwrap();
        assert_eq!((s.origin, s.epoch, s.seq), ("broker-a", "0a1b2c3d", 42));
        assert_eq!(parse_stamp("broker-a,broker-b"), None);
        assert_eq!(parse_stamp(""), None);
        assert_eq!(parse_stamp("a#zzzzzzzz#1"), None, "epoch must be hex");
        assert_eq!(parse_stamp("a#0a#1"), None, "epoch must be 8 digits");
        assert_eq!(
            parse_stamp("rack#1#2"),
            None,
            "plain id with # is not a stamp"
        );
        assert_eq!(parse_stamp("a#0a1b2c3d#x"), None, "seq must be a number");
        assert_eq!(parse_stamp("#0a1b2c3d#1"), None, "origin must not be empty");
    }

    #[test]
    fn broker_ids_may_contain_hash() {
        let s = parse_stamp("rack#1#node#0a1b2c3d#7").unwrap();
        assert_eq!((s.origin, s.epoch, s.seq), ("rack#1#node", "0a1b2c3d", 7));
        assert_eq!(hop_id("rack#1#node#0a1b2c3d#7"), "rack#1#node");
        assert_eq!(hop_id("rack#1#node"), "rack#1#node");
    }

    #[test]
    fn hop_id_strips_only_stamps() {
        assert_eq!(hop_id("a#0a1b2c3d#9"), "a");
        assert_eq!(hop_id("a"), "a");
        assert_eq!(hop_id("a#b"), "a#b");
    }

    #[test]
    fn second_copy_is_dropped() {
        let mut d = Dedup::default();
        assert!(!dup(&mut d, "a", E1, 1));
        assert!(dup(&mut d, "a", E1, 1));
        assert!(!dup(&mut d, "a", E1, 2));
        assert_eq!(d.dropped(), 1);
    }

    #[test]
    fn reordered_first_copies_are_accepted_once() {
        let mut d = Dedup::default();
        assert!(!dup(&mut d, "a", E1, 10));
        // 8 and 9 arrive late over the slower path, each for the first time.
        assert!(!dup(&mut d, "a", E1, 8));
        assert!(!dup(&mut d, "a", E1, 9));
        assert!(dup(&mut d, "a", E1, 8));
        assert!(dup(&mut d, "a", E1, 9));
        assert!(dup(&mut d, "a", E1, 10));
    }

    #[test]
    fn gaps_do_not_count_as_seen() {
        let mut d = Dedup::default();
        assert!(!dup(&mut d, "a", E1, 1));
        assert!(!dup(&mut d, "a", E1, 5));
        assert!(!dup(&mut d, "a", E1, 3), "3 was skipped, not delivered");
        assert!(dup(&mut d, "a", E1, 5));
    }

    #[test]
    fn large_message_survives_a_long_wait_on_the_bulk_lane() {
        let mut d = Dedup::default();
        assert!(!dup(&mut d, "a", E1, 1));
        // 2 waits behind other bulk data while 100 000 small messages overtake it.
        for seq in 3..=100_000 {
            assert!(!dup(&mut d, "a", E1, seq));
        }
        assert!(!dup(&mut d, "a", E1, 2));
        assert!(dup(&mut d, "a", E1, 2));
    }

    #[test]
    fn copy_older_than_the_window_is_a_duplicate() {
        let mut d = Dedup::default();
        assert!(!dup(&mut d, "a", E1, 1));
        assert!(!dup(&mut d, "a", E1, 1 + WINDOW_BITS));
        assert!(dup(&mut d, "a", E1, 1));
    }

    #[test]
    fn window_slides_over_a_long_stream() {
        let mut d = Dedup::default();
        for seq in 1..=(WINDOW_BITS * 3) {
            assert!(!dup(&mut d, "a", E1, seq), "first copy of {seq}");
            assert!(dup(&mut d, "a", E1, seq), "second copy of {seq}");
        }
        // The slot of an old number was recycled; it must not look new again.
        assert!(dup(&mut d, "a", E1, WINDOW_BITS * 3 - 5));
    }

    #[test]
    fn big_jump_clears_stale_bits() {
        let mut d = Dedup::default();
        assert!(!dup(&mut d, "a", E1, 3));
        assert!(!dup(&mut d, "a", E1, 3 + WINDOW_BITS * 2));
        // 3 + 2*WINDOW shares a slot with 3; a stale bit must not hide a new number.
        assert!(!dup(&mut d, "a", E1, 3 + WINDOW_BITS * 2 - 1));
    }

    #[test]
    fn restarted_origin_starts_fresh() {
        let mut d = Dedup::default();
        for seq in 1..=100 {
            assert!(!dup(&mut d, "a", E1, seq));
        }
        // Same broker id, new epoch, counter back at 1: not a replay.
        assert!(!dup(&mut d, "a", E2, 1));
        assert!(dup(&mut d, "a", E2, 1));
        // The old epoch is forgotten, not remembered next to the new one.
        assert_eq!(d.windows.len(), 1);
    }

    #[test]
    fn origins_are_independent() {
        let mut d = Dedup::default();
        assert!(!dup(&mut d, "a", E1, 1));
        assert!(!dup(&mut d, "b", E1, 1));
        assert!(dup(&mut d, "a", E1, 1));
    }

    #[test]
    fn origin_table_is_bounded() {
        let mut d = Dedup::default();
        for i in 0..(MAX_ORIGINS * 2) {
            assert!(!dup(&mut d, &format!("origin-{i}"), E1, 1));
        }
        assert!(d.windows.len() <= MAX_ORIGINS);
    }

    #[test]
    fn epoch_tag_is_short_hex() {
        assert_eq!(epoch_tag("0123456789abcdef0123456789abcdef"), "01234567");
        assert_eq!(epoch_tag(""), "00000000");
        assert_eq!(epoch_tag("ab"), "ab000000");
    }
}
