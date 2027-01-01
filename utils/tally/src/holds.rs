// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The holds of the TEST keys: which outgoing tally is tested now, by whom, and until when (XTM (Ward-Beck XTM console)
//! issue WardBeckSystems/XTM.WBSps.ca#449).
//!
//! Why a separate file: a held TEST must end by itself when the hand or the page is gone. That rule needs no socket and
//! no store, so each plugin with a TEST key (TALLY MASTER, the lamp devices, TSL (Television Systems Limited tally
//! protocol) CONTROL, NDI (Network Device Interface), IS-07) uses the same one, and the tests try it with a made-up
//! clock.
//!
//! Rules:
//! - A page repeats its hold each second, with its own `holder` name. Without a repeat the hold ends after
//!   `PAGE_LASTS`.
//! - A hold without a holder (LOGIC, a control protocol) ends after `ALONE_LASTS`.
//! - With two holders, the test ends when the last of them lets go.
//! - A test shows for at least `SHOWN_AT_LEAST`, so that a short press still lights the lamp.
//! - Nothing is saved: a restart ends every test.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How long a hold of a page lasts without a repeat. Why: a closed tab or a pulled network cable ends the test.
pub const PAGE_LASTS: Duration = Duration::from_secs(3);
/// How long a hold with no holder lasts. Why: LOGIC and the control protocols send one request and no repeat.
pub const ALONE_LASTS: Duration = Duration::from_secs(10);
/// The shortest time that a test shows. Why: a lamp that lights for some milliseconds is not seen.
pub const SHOWN_AT_LEAST: Duration = Duration::from_millis(500);
/// The name of the holder when a request gives none.
pub const NOBODY: &str = "";
/// The most keys held at one time. Why: a page with a fault must not make the table grow without end.
pub const KEYS_MAXIMUM: usize = 1024;

/// One holder of one key.
#[derive(Clone, Debug)]
struct Holder {
    name: String,
    since: Instant,
    until: Instant,
}

/// One key under test: when its test started, and who holds it.
#[derive(Clone, Debug)]
struct Held {
    since: Instant,
    holders: Vec<Holder>,
}

/// The holds: key → holders, each with an end time.
#[derive(Default)]
pub struct Holds {
    keys: BTreeMap<String, Held>,
}

/// Gives how long a hold of `holder` lasts. Why: each route takes the same two times.
pub fn lasts_for(holder: &str) -> Duration {
    if holder == NOBODY { ALONE_LASTS } else { PAGE_LASTS }
}

impl Holds {
    /// Starts a hold of `key` by `holder`, or makes it last again. False: the table is full.
    pub fn hold(&mut self, key: &str, holder: &str, now: Instant, lasts: Duration) -> bool {
        if !self.keys.contains_key(key) && self.keys.len() >= KEYS_MAXIMUM {
            return false;
        }
        let holders = &mut self.keys.entry(key.to_string()).or_insert(Held { since: now, holders: Vec::new() }).holders;
        match holders.iter_mut().find(|held| held.name == holder) {
            Some(held) => held.until = now + lasts,
            None => holders.push(Holder { name: holder.to_string(), since: now, until: now + lasts }),
        }
        true
    }

    /// Ends the hold of `key` by `holder`: at once, or when it has shown for `SHOWN_AT_LEAST`. The key ends at the next
    /// `settle`.
    pub fn release(&mut self, key: &str, holder: &str, now: Instant) {
        if let Some(held) = self.keys.get_mut(key).and_then(|held| held.holders.iter_mut().find(|held| held.name == holder)) {
            held.until = held.until.min(now.max(held.since + SHOWN_AT_LEAST));
        }
    }

    /// Tells if `key` is held.
    pub fn active(&self, key: &str) -> bool {
        self.keys.contains_key(key)
    }

    /// Gives the keys that are held, in order.
    pub fn held(&self) -> Vec<String> {
        self.keys.keys().cloned().collect()
    }

    /// Gives the time when `key` was first held (None: not held). Why: a receipt of a test is compared with it.
    pub fn since(&self, key: &str) -> Option<Instant> {
        self.keys.get(key).map(|held| held.since)
    }

    /// Takes away each hold whose time has passed. Gives the keys that ended: the caller sends their real state again.
    pub fn settle(&mut self, now: Instant) -> Vec<String> {
        let mut ended = Vec::new();
        self.keys.retain(|key, held| {
            held.holders.retain(|holder| holder.until > now);
            if held.holders.is_empty() {
                ended.push(key.clone());
            }
            !held.holders.is_empty()
        });
        ended
    }

    /// Ends every hold at once. Gives the keys that ended. Why: STOP, and the console going ON AIR.
    pub fn clear(&mut self) -> Vec<String> {
        std::mem::take(&mut self.keys).into_keys().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, milliseconds: u64) -> Instant {
        start + Duration::from_millis(milliseconds)
    }

    #[test]
    fn a_hold_without_a_repeat_ends_by_itself() {
        let (mut holds, start) = (Holds::default(), Instant::now());
        assert!(holds.hold("lamp 3", "window-1", start, lasts_for("window-1")));
        assert!(holds.active("lamp 3"));
        assert!(holds.settle(at(start, 2_900)).is_empty(), "still held before the lapse");
        // a repeat at 2.9 seconds makes it last 3 seconds more
        holds.hold("lamp 3", "window-1", at(start, 2_900), PAGE_LASTS);
        assert!(holds.settle(at(start, 5_800)).is_empty());
        assert_eq!(holds.settle(at(start, 5_900)), vec!["lamp 3".to_string()], "the page is gone: the test ends");
        assert!(!holds.active("lamp 3"));
        assert_eq!(holds.since("lamp 3"), None);
    }

    #[test]
    fn the_last_of_two_holders_ends_the_test() {
        let (mut holds, start) = (Holds::default(), Instant::now());
        holds.hold("lamp 3", "window-1", start, PAGE_LASTS);
        holds.hold("lamp 3", "window-2", at(start, 100), PAGE_LASTS);
        holds.release("lamp 3", "window-1", at(start, 1_000));
        assert!(holds.settle(at(start, 1_000)).is_empty(), "window-2 still holds");
        assert!(holds.active("lamp 3"));
        assert_eq!(holds.since("lamp 3"), Some(start));
        holds.release("lamp 3", "window-2", at(start, 1_200));
        assert_eq!(holds.settle(at(start, 1_200)), vec!["lamp 3".to_string()]);
        // a release by somebody who never held changes nothing
        holds.hold("lamp 4", "window-1", start, PAGE_LASTS);
        holds.release("lamp 4", "window-9", at(start, 1_000));
        assert!(holds.settle(at(start, 1_000)).is_empty());
    }

    #[test]
    fn a_short_press_shows_for_half_a_second_and_nobody_holds_ten_seconds() {
        let (mut holds, start) = (Holds::default(), Instant::now());
        holds.hold("lamp 1", "window-1", start, PAGE_LASTS);
        holds.release("lamp 1", "window-1", at(start, 20));
        assert!(holds.settle(at(start, 499)).is_empty(), "a short press still shows");
        assert_eq!(holds.settle(at(start, 500)).len(), 1);
        holds.hold("lamp 2", NOBODY, start, lasts_for(NOBODY));
        assert!(holds.settle(at(start, 9_999)).is_empty());
        assert_eq!(holds.settle(at(start, 10_000)), vec!["lamp 2".to_string()]);
        holds.hold("lamp 5", NOBODY, start, ALONE_LASTS);
        holds.hold("lamp 6", NOBODY, start, ALONE_LASTS);
        assert_eq!(holds.held(), vec!["lamp 5".to_string(), "lamp 6".to_string()]);
        assert_eq!(holds.clear().len(), 2);
        assert!(holds.held().is_empty());
    }

    #[test]
    fn the_table_is_bounded() {
        let (mut holds, start) = (Holds::default(), Instant::now());
        for number in 0..KEYS_MAXIMUM {
            assert!(holds.hold(&format!("key {number}"), NOBODY, start, ALONE_LASTS));
        }
        assert!(!holds.hold("one more", NOBODY, start, ALONE_LASTS));
        assert!(holds.hold("key 7", "window-1", start, PAGE_LASTS), "a key that is held takes another holder");
    }
}
