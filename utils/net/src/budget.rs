// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The send budgets and the send counts: what each module of the Tap sends by each adapter, and the most that it may
//! send there each second (Ward-Beck-Audio-Tap#183, step 4).
//!
//! Why: the adapter policy (adapter.rs) is all or nothing. A person who opens a Wi-Fi adapter for a demonstration gets
//! a limit with it, so that a second stream or a fault does not fill the air of the room. One stereo stream of 24 bits
//! at 48 kHz with packets of 1 millisecond is 1,000 packets and 328,000 bytes each second; that is the measure of
//! [`Budget::WIRELESS`].
//!
//! - An [`Account`] is one adapter and one module in this process. The send gate (send.rs) counts each packet in it.
//! - Over the budget, a packet of [`Traffic::Announcement`] is dropped and counted. After [`STOP_AFTER`] of that, and at
//!   the first packet of [`Traffic::Media`], the account is stopped: a media stream is not thinned, it is ended.
//! - A stopped account stays stopped until the Tap starts again or a person changes the budget of the adapter.
//! - [`refuse_rate`] answers before a transmitter starts: its packets and bytes each second are known from its format.
//!
//! The numbers of `Budget::WIRELESS` are calculated, not measured on an access point.

use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use wbs_sys::Medium;

use crate::adapter::AdapterPolicy;

/// The time for which an account may drop packets before it is stopped.
pub const STOP_AFTER: Duration = Duration::from_secs(5);
/// The time with no dropped packet after which an account is within its budget again.
const QUIET: Duration = Duration::from_secs(1);
/// The time over which the rate of an account is measured.
const RATE_PERIOD: Duration = Duration::from_secs(1);
/// The name of the module of a sender that gave none.
pub const OTHER_MODULE: &str = "other";

/// The most that one module may send by one adapter each second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub packets: u32,
    pub bytes: u32,
}

impl Budget {
    /// The budget of a wireless adapter that a person opened: one stereo stream with packets of 1 millisecond, and the
    /// announcements beside it.
    pub const WIRELESS: Budget = Budget { packets: 1_200, bytes: 400_000 };

    /// Gives the budget of an adapter for which nobody chose one. Why: this is the one place of the default.
    pub fn default_of(medium: Medium, policy: AdapterPolicy) -> Option<Budget> {
        (medium == Medium::Wireless && policy == AdapterPolicy::Full).then_some(Budget::WIRELESS)
    }

    /// Reads the choice of `tap.json`: `{"packets": 1200, "bytes": 400000}`, or `"none"` for no limit (Some(None)).
    /// Gives None for other values.
    pub fn parse(value: &Value) -> Option<Option<Budget>> {
        if value.as_str().is_some_and(|text| text.trim().eq_ignore_ascii_case("none")) {
            return Some(None);
        }
        let number = |key: &str| value[key].as_u64().and_then(|number| u32::try_from(number).ok()).filter(|number| *number > 0);
        Some(Some(Budget { packets: number("packets")?, bytes: number("bytes")? }))
    }

    /// Gives the budget as JSON (JavaScript Object Notation). Why: GET /api/ports shows it in the form of tap.json.
    pub fn json(self) -> Value {
        json!({"packets": self.packets, "bytes": self.bytes})
    }

    /// Gives the budget as words. Why: the warnings and the refusals show one text.
    pub fn text(self) -> String {
        format!("{} packets and {} bytes each second", self.packets, self.bytes)
    }
}

/// What a sender sends. It decides what happens over the budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Traffic {
    /// control and announcement packets: one that is over the budget is dropped
    #[default]
    Announcement,
    /// a stream at a constant rate: it is stopped, not thinned
    Media,
}

/// The tokens of a budget that are left, and the measure of the rate.
struct State {
    /// the budget of the tokens; None = no limit
    budget: Option<Budget>,
    packet_tokens: f64,
    byte_tokens: f64,
    filled_at: Instant,
    /// the first dropped packet of the time over the budget that goes on now
    over_since: Option<Instant>,
    last_drop: Option<Instant>,
    /// the budget that was passed, and the text of the refusal
    stopped: Option<(Option<Budget>, String)>,
    /// the totals at the start of the period of the rate
    rate_at: Instant,
    rate_packets: u64,
    rate_bytes: u64,
    packets_each_second: f64,
    bytes_each_second: f64,
}

/// What one module of this process sent by one adapter.
pub struct Account {
    adapter: String,
    module: &'static str,
    packets: AtomicU64,
    bytes: AtomicU64,
    multicast_packets: AtomicU64,
    multicast_bytes: AtomicU64,
    /// packets over the budget, and packets of a stopped account
    dropped: AtomicU64,
    /// packets that the system did not take
    errors: AtomicU64,
    state: Mutex<State>,
}

/// The accounts of this process.
static ACCOUNTS: Mutex<Vec<Arc<Account>>> = Mutex::new(Vec::new());

/// Locks the accounts, also after a panic of another thread.
fn accounts() -> MutexGuard<'static, Vec<Arc<Account>>> {
    ACCOUNTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Gives the account of `module` on the adapter named `adapter`, made at the first ask.
pub(crate) fn account(adapter: &str, module: &'static str) -> Arc<Account> {
    let mut accounts = accounts();
    if let Some(found) = accounts.iter().find(|account| account.adapter == adapter && account.module == module) {
        return found.clone();
    }
    let made = Arc::new(Account::new(adapter, module, Instant::now()));
    accounts.push(made.clone());
    made
}

impl Account {
    /// Makes an account with nothing sent, at the time `now`.
    fn new(adapter: &str, module: &'static str, now: Instant) -> Account {
        let state = State {
            budget: None,
            packet_tokens: 0.0,
            byte_tokens: 0.0,
            filled_at: now,
            over_since: None,
            last_drop: None,
            stopped: None,
            rate_at: now,
            rate_packets: 0,
            rate_bytes: 0,
            packets_each_second: 0.0,
            bytes_each_second: 0.0,
        };
        Account { adapter: adapter.into(), module, packets: AtomicU64::new(0), bytes: AtomicU64::new(0), multicast_packets: AtomicU64::new(0), multicast_bytes: AtomicU64::new(0), dropped: AtomicU64::new(0), errors: AtomicU64::new(0), state: Mutex::new(state) }
    }

    /// Locks the state, also after a panic of another thread.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Measures the rate again when its period is over.
    fn measure(&self, state: &mut State, now: Instant) {
        let elapsed = now.saturating_duration_since(state.rate_at);
        if elapsed < RATE_PERIOD {
            return;
        }
        let (packets, bytes) = (self.packets.load(Ordering::Relaxed), self.bytes.load(Ordering::Relaxed));
        state.packets_each_second = (packets - state.rate_packets) as f64 / elapsed.as_secs_f64();
        state.bytes_each_second = (bytes - state.rate_bytes) as f64 / elapsed.as_secs_f64();
        (state.rate_at, state.rate_packets, state.rate_bytes) = (now, packets, bytes);
    }

    /// Takes one packet of `length` bytes at the time `now`, with the budget that the adapter has now. Gives the reason
    /// when the packet must not go.
    pub(crate) fn admit(&self, budget: Option<Budget>, traffic: Traffic, length: usize, is_multicast: bool, now: Instant) -> Result<(), String> {
        let mut state = self.state();
        self.measure(&mut state, now);
        if let Some((passed, refusal)) = &state.stopped {
            if *passed == budget {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return Err(refusal.clone());
            }
            // a person changed the budget: the account starts again
            (state.stopped, state.over_since, state.last_drop, state.budget) = (None, None, None, None);
        }
        if let Some(budget) = budget {
            if let Err(refusal) = self.take_tokens(&mut state, budget, traffic, length, now) {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return Err(refusal);
            }
        } else {
            state.budget = None;
        }
        drop(state);
        self.packets.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(length as u64, Ordering::Relaxed);
        if is_multicast {
            self.multicast_packets.fetch_add(1, Ordering::Relaxed);
            self.multicast_bytes.fetch_add(length as u64, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Takes the tokens of one packet from the budget, or gives the reason why there are none. It stops the account
    /// when the traffic is media, or when packets were dropped for `STOP_AFTER`.
    fn take_tokens(&self, state: &mut State, budget: Budget, traffic: Traffic, length: usize, now: Instant) -> Result<(), String> {
        let (packets, bytes) = (f64::from(budget.packets), f64::from(budget.bytes));
        if state.budget != Some(budget) {
            // a new budget starts full: the tokens of one second
            (state.budget, state.packet_tokens, state.byte_tokens, state.filled_at) = (Some(budget), packets, bytes, now);
        }
        let elapsed = now.saturating_duration_since(state.filled_at).as_secs_f64();
        state.packet_tokens = (state.packet_tokens + elapsed * packets).min(packets);
        state.byte_tokens = (state.byte_tokens + elapsed * bytes).min(bytes);
        state.filled_at = now;
        if state.packet_tokens >= 1.0 && state.byte_tokens >= length as f64 {
            state.packet_tokens -= 1.0;
            state.byte_tokens -= length as f64;
            if state.last_drop.is_some_and(|last| now.saturating_duration_since(last) >= QUIET) {
                (state.over_since, state.last_drop) = (None, None);
            }
            return Ok(());
        }
        state.last_drop = Some(now);
        let over_for = now.saturating_duration_since(*state.over_since.get_or_insert(now));
        if traffic == Traffic::Announcement && over_for < STOP_AFTER {
            return Err(format!("over the send budget of adapter {} for {} ({})", self.adapter, self.module, budget.text()));
        }
        let refusal = format!(
            "{} sent more by network adapter {} than its send budget of {}: its senders there are stopped until the Tap starts again or \"budget\" of the adapter changes in tap.json",
            self.module,
            self.adapter,
            budget.text()
        );
        wbs_log::warn("network", &refusal);
        state.stopped = Some((Some(budget), refusal.clone()));
        Err(refusal)
    }

    /// Counts a packet that the system did not take.
    pub(crate) fn count_error(&self) {
        self.errors.fetch_add(1, Ordering::Relaxed);
    }

    /// Gives the reason why a sender of `packets_each_second` and `bytes_each_second` more must not start with the
    /// budget `budget`, or None when it fits beside what the account sends now.
    fn refuse_more(&self, budget: Option<Budget>, packets_each_second: f64, bytes_each_second: f64, now: Instant) -> Option<String> {
        let mut state = self.state();
        self.measure(&mut state, now);
        if let Some((_, refusal)) = state.stopped.as_ref().filter(|(passed, _)| *passed == budget) {
            return Some(refusal.clone());
        }
        let budget = budget?;
        let (packets, bytes) = (state.packets_each_second + packets_each_second, state.bytes_each_second + bytes_each_second);
        (packets > f64::from(budget.packets) || bytes > f64::from(budget.bytes)).then(|| {
            format!(
                "{packets:.0} packets and {bytes:.0} bytes each second from {} are more than the send budget of adapter {} ({}; \"budget\" of the adapter in tap.json changes it)",
                self.module,
                self.adapter,
                budget.text()
            )
        })
    }

    /// Gives the account as JSON. Why: GET /api/ports lists it.
    fn json(&self, now: Instant) -> Value {
        let mut state = self.state();
        self.measure(&mut state, now);
        let count = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        json!({
            "adapter": self.adapter, "module": self.module,
            "packets": count(&self.packets), "bytes": count(&self.bytes),
            "multicast_packets": count(&self.multicast_packets), "multicast_bytes": count(&self.multicast_bytes),
            "packets_each_second": state.packets_each_second.round(), "bytes_each_second": state.bytes_each_second.round(),
            "dropped": count(&self.dropped), "errors": count(&self.errors),
            "stopped": state.stopped.as_ref().map(|(_, refusal)| refusal.clone()),
        })
    }
}

/// Gives the reason why `module` must not start a sender of `packets_each_second` and `bytes_each_second` (with the
/// headers, `HEADER_BYTES` a packet) to `destination`, or None when the send budget of the adapter allows it.
/// `interface`: the address of the interface that the sender chose for its multicast (None: the system picks).
///
/// Why: a transmitter knows its rate from its format, so it is refused before its first packet and not stopped after.
/// A local only adapter gives None here: the gate refuses each packet, and lets them go when a person opens the adapter.
pub fn refuse_rate(module: &'static str, interface: Option<std::net::Ipv4Addr>, destination: std::net::IpAddr, packets_each_second: f64, bytes_each_second: f64) -> Option<String> {
    let gate = crate::send::SendGate::new(interface).for_module(module, Traffic::Media);
    let way = gate.way(destination);
    way.account?.refuse_more(way.budget, packets_each_second, bytes_each_second, Instant::now())
}

/// Gives the send counts of this process as JSON: one entry for each adapter and module that sent a packet.
/// Why: GET /api/ports joins those of every process of the Tap.
pub fn sends_json() -> Value {
    let now = Instant::now();
    accounts().iter().map(|account| account.json(now)).collect()
}

/// Gives what a person must know from the entries of [`sends_json`]: each account that is stopped.
pub fn send_warnings(sends: &Value) -> Vec<String> {
    sends.as_array().into_iter().flatten().filter_map(|entry| entry["stopped"].as_str().map(str::to_string)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: Budget = Budget { packets: 10, bytes: 1_000 };

    /// Sends `count` packets of 50 bytes at the time `now` and gives how many went.
    fn send(account: &Account, budget: Option<Budget>, traffic: Traffic, count: usize, now: Instant) -> usize {
        (0..count).filter(|_| account.admit(budget, traffic, 50, true, now).is_ok()).count()
    }

    #[test]
    fn a_budget_is_read_from_the_file() {
        assert_eq!(Budget::parse(&json!({"packets": 10, "bytes": 1000})), Some(Some(SMALL)));
        assert_eq!(Budget::parse(&json!("none")), Some(None));
        assert_eq!(Budget::parse(&json!(" NONE ")), Some(None));
        for wrong in [json!(null), json!({"packets": 10}), json!({"packets": 0, "bytes": 5}), json!({"packets": -1, "bytes": 5}), json!("full"), json!(7)] {
            assert_eq!(Budget::parse(&wrong), None, "{wrong}");
        }
        assert_eq!(Budget::parse(&SMALL.json()), Some(Some(SMALL)));
    }

    #[test]
    fn with_no_budget_every_packet_goes_and_is_counted() {
        let start = Instant::now();
        let account = Account::new("enp1s0", "test", start);
        assert_eq!(send(&account, None, Traffic::Media, 5_000, start), 5_000);
        account.admit(None, Traffic::Media, 70, false, start).unwrap();
        let entry = account.json(start + Duration::from_secs(2));
        assert_eq!((entry["packets"].as_u64(), entry["bytes"].as_u64()), (Some(5_001), Some(250_070)));
        assert_eq!((entry["multicast_packets"].as_u64(), entry["multicast_bytes"].as_u64()), (Some(5_000), Some(250_000)));
        assert_eq!(entry["packets_each_second"].as_f64(), Some(2_501.0), "5,001 packets in 2 seconds");
        assert_eq!((entry["dropped"].as_u64(), entry["stopped"].as_str()), (Some(0), None));
    }

    #[test]
    fn an_announcement_over_the_budget_is_dropped_and_the_next_second_goes_again() {
        let start = Instant::now();
        let account = Account::new("wlp2s0", "test", start);
        assert_eq!(send(&account, Some(SMALL), Traffic::Announcement, 25, start), 10, "the tokens of one second");
        assert_eq!(account.json(start)["dropped"].as_u64(), Some(15));
        let later = start + Duration::from_millis(500);
        assert_eq!(send(&account, Some(SMALL), Traffic::Announcement, 25, later), 5, "half a second fills half");
        let refusal = account.admit(Some(SMALL), Traffic::Announcement, 50, true, later).unwrap_err();
        assert_eq!(refusal, "over the send budget of adapter wlp2s0 for test (10 packets and 1000 bytes each second)");
        assert_eq!(account.json(later)["stopped"].as_str(), None);
    }

    #[test]
    fn the_bytes_are_a_limit_of_their_own() {
        let start = Instant::now();
        let account = Account::new("wlp2s0", "test", start);
        let sent = (0..10).filter(|_| account.admit(Some(SMALL), Traffic::Announcement, 300, true, start).is_ok()).count();
        assert_eq!(sent, 3, "1,000 bytes are three packets of 300");
    }

    #[test]
    fn announcements_that_stay_over_the_budget_stop_the_account() {
        let start = Instant::now();
        let account = Account::new("wlp2s0", "test", start);
        // 40 packets each second against a budget of 10, for six seconds
        let mut sent = 0;
        for tenth in 0..60 {
            sent += send(&account, Some(SMALL), Traffic::Announcement, 4, start + Duration::from_millis(100 * tenth));
        }
        let end = start + Duration::from_secs(6);
        let refusal = account.admit(Some(SMALL), Traffic::Announcement, 50, true, end).unwrap_err();
        assert!(refusal.contains("stopped until the Tap starts again"), "{refusal}");
        assert!((58..=66).contains(&sent), "{sent}: the first second and the budget of five more, then nothing");
        // quiet does not start it again
        let much_later = end + Duration::from_secs(600);
        assert_eq!(send(&account, Some(SMALL), Traffic::Announcement, 1, much_later), 0);
        assert_eq!(account.json(much_later)["stopped"].as_str(), Some(refusal.as_str()));
        // a person changes the budget: it starts again
        let larger = Budget { packets: 100, bytes: 10_000 };
        assert_eq!(send(&account, Some(larger), Traffic::Announcement, 4, much_later), 4);
        assert_eq!(account.json(much_later)["stopped"].as_str(), None);
    }

    #[test]
    fn a_burst_that_ends_does_not_stop_the_account() {
        let start = Instant::now();
        let account = Account::new("wlp2s0", "test", start);
        for second in [0, 3, 6, 9, 12] {
            assert_eq!(send(&account, Some(SMALL), Traffic::Announcement, 30, start + Duration::from_secs(second)), 10);
            // one packet in the quiet time between the bursts
            assert_eq!(send(&account, Some(SMALL), Traffic::Announcement, 1, start + Duration::from_millis(second * 1_000 + 1_500)), 1);
        }
        assert_eq!(account.json(start + Duration::from_secs(13))["stopped"].as_str(), None);
    }

    #[test]
    fn media_over_the_budget_is_stopped_and_not_thinned() {
        let start = Instant::now();
        let account = Account::new("wlp2s0", "test", start);
        assert_eq!(send(&account, Some(SMALL), Traffic::Media, 12, start), 10);
        let later = start + Duration::from_secs(30);
        assert_eq!(send(&account, Some(SMALL), Traffic::Media, 5, later), 0, "the tokens are back, the stream is not");
        assert!(account.json(later)["stopped"].as_str().unwrap().contains("test sent more by network adapter wlp2s0"));
    }

    #[test]
    fn a_sender_that_does_not_fit_is_refused_before_it_starts() {
        let start = Instant::now();
        let account = Account::new("wlp2s0", "test", start);
        let stream = Budget::WIRELESS;
        assert_eq!(account.refuse_more(Some(stream), 1_000.0, 328_000.0, start), None, "one stereo stream fits");
        assert!(account.refuse_more(Some(stream), 8_000.0, 608_000.0, start).is_some(), "packets of 125 microseconds do not");
        assert_eq!(account.refuse_more(None, 8_000.0, 608_000.0, start), None, "no budget, no refusal");
        // one stream runs for a second: a second one does not fit beside it
        for millisecond in 0..1_000 {
            account.admit(Some(stream), Traffic::Media, 328, true, start + Duration::from_millis(millisecond)).unwrap();
        }
        let refusal = account.refuse_more(Some(stream), 1_000.0, 328_000.0, start + Duration::from_secs(1)).unwrap();
        assert!(refusal.starts_with("2000 packets and 656000 bytes each second from test are more than the send budget of adapter wlp2s0"), "{refusal}");
    }

    #[test]
    fn the_stopped_accounts_are_the_warnings() {
        let start = Instant::now();
        let account = Account::new("wlp2s0", "test", start);
        send(&account, Some(SMALL), Traffic::Media, 11, start);
        let sends = Value::Array(vec![account.json(start), Account::new("enp1s0", "test", start).json(start)]);
        let warnings = send_warnings(&sends);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("wlp2s0"));
        assert!(send_warnings(&Value::Null).is_empty());
    }
}
