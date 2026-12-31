// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The receipts of the tallies (XTM (Ward-Beck XTM console) issue 451): who follows each tally, what each receiver
//! confirmed, and how strong that proof is. A lamp, a relay or a screen is then proven, not assumed.
//!
//! Why a separate file: the store (lib.rs) sends each change and gets no answer. This file keeps the answers.
//!
//! - A **receiver** follows some tallies (`set_receivers`). It says how strong its answer can be (`Proof`): `shown`
//!   (the device says what it shows), `taken` (the device or its connection answered), `sent` (nothing can come back).
//! - A **receipt** (`confirm`) says which value the receiver took. It counts only for the value that was sent last
//!   and, when the receipt gives one, for the time of that last change.
//! - The state of a receiver for a tally: `cannot` (it can only be sent to), `waiting`, `received`, `not_received`.
//!   The state of a tally: `none` (nobody follows it), `cannot`, `waiting`, `received`, `not_received`.
//! - The wait is `wait_seconds` (1 at the start, 1 to 30), from the oldest change that is not confirmed: a tally that
//!   blinks cannot hide a dead lamp.
//! - The receipts are tallies too (`settle`): `<path>/received/<receiver>` for each receiver that can answer, and
//!   `<path>/received` for the whole: every receiver that can answer has done so. A receipt tally keeps its value
//!   during the wait, so a healthy change makes no extra message. A new receiver starts at false.
//! - A receipt never gets a receipt: `set_receivers` refuses the paths of receipts.
//! - At most `RECEIPT_TALLIES_MAXIMUM` receipt tallies are made. Beyond that, only `receipts` answers.
//!
//! Locks: `set` holds the lock of the store when it calls `changed`, which takes the lock of the book. No function
//! here holds the book when it calls into the store.

use crate::{tai, REMOTE};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The most receipt tallies in the store. Why: the store holds 32,000 tallies; receipts for all do not fit.
pub const RECEIPT_TALLIES_MAXIMUM: usize = 4000;
/// The most receivers, and the most tallies that one receiver follows. Why: a client with a fault must not fill the book.
pub const RECEIVERS_MAXIMUM: usize = 1024;
pub const PATHS_MAXIMUM: usize = 512;
/// The range of the wait, seconds, and the wait at the start.
pub const WAIT_RANGE: [f64; 2] = [1.0, 30.0];
pub const WAIT_AT_START: f64 = 1.0;
/// The group of a receipt tally whose tally has no group. Why: a receipt tally has the group of its tally, so that
/// it is shown and published with it.
pub const GROUP: &str = "RECEIPTS";

/// How strong the answer of a receiver is. The order is the strength.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Proof {
    /// Nothing can come back (TSL (Television Systems Limited protocol) over UDP (User Datagram Protocol), sACN (streaming Architecture for Control Networks)).
    Sent,
    /// The device or its connection answered.
    Taken,
    /// The device says what it shows.
    Shown,
}

impl Proof {
    /// Gives the word of the proof in the API (Application Programming Interface): "sent", "taken" or "shown".
    pub fn name(self) -> &'static str {
        match self {
            Proof::Sent => "sent",
            Proof::Taken => "taken",
            Proof::Shown => "shown",
        }
    }
    /// Gives the proof of a word of the API. None for another word. Why: the POST bodies give the word.
    pub fn from_name(name: &str) -> Option<Proof> {
        [Proof::Sent, Proof::Taken, Proof::Shown].into_iter().find(|proof| proof.name() == name)
    }
}

/// One receiver of tallies: a lamp, a screen, a connection.
#[derive(Clone, Debug, PartialEq)]
pub struct Receiver {
    /// Its name, one for the whole Tap ("lamp-2", "screen-ab12").
    pub name: String,
    /// Its name for people ("DOOR").
    pub label: String,
    /// The strongest answer that it can give.
    pub can: Proof,
    /// The tallies that it follows.
    pub paths: Vec<String>,
}

impl Receiver {
    /// Gives the receiver as JSON (JavaScript Object Notation): `{name, label, can, paths}`. Why: it goes between processes and in the POST body.
    pub fn json(&self) -> Value {
        json!({"name": self.name, "label": self.label, "can": self.can.name(), "paths": self.paths})
    }
    /// Makes a receiver from its JSON. None without a name. `can` is "sent" when it is not given.
    pub fn from_json(json: &Value) -> Option<Receiver> {
        let name = json["name"].as_str().filter(|name| !name.is_empty())?.to_string();
        Some(Receiver {
            label: json["label"].as_str().unwrap_or(&name).to_string(),
            can: json["can"].as_str().and_then(Proof::from_name).unwrap_or(Proof::Sent),
            paths: json["paths"].as_array().map(|paths| paths.iter().filter_map(|path| path.as_str().map(String::from)).collect()).unwrap_or_default(),
            name,
        })
    }
}

/// One answer of a receiver: "I took this value of this tally".
#[derive(Clone, Debug, PartialEq)]
pub struct Receipt {
    pub path: String,
    pub receiver: String,
    /// The value that the receiver took or shows.
    pub value: Value,
    /// The time of the change that it answers, as the state message gave it (`tai`). None: not given.
    pub origin_timestamp: Option<String>,
    pub proof: Proof,
}

impl Receipt {
    /// Gives the receipt as JSON: `{path, receiver, value, origin_timestamp, proof}`.
    pub fn json(&self) -> Value {
        json!({"path": self.path, "receiver": self.receiver, "value": self.value, "origin_timestamp": self.origin_timestamp, "proof": self.proof.name()})
    }
    /// Makes a receipt from its JSON. None without a path, a receiver or a value. `proof` is "taken" when it is not given.
    pub fn from_json(json: &Value) -> Option<Receipt> {
        Some(Receipt {
            path: json["path"].as_str()?.to_string(),
            receiver: json["receiver"].as_str()?.to_string(),
            value: Some(json["value"].clone()).filter(|value| !value.is_null())?,
            origin_timestamp: json["origin_timestamp"].as_str().map(String::from),
            proof: json["proof"].as_str().and_then(Proof::from_name).unwrap_or(Proof::Taken),
        })
    }
}

/// Tells if `path` is the path of a receipt tally. Why: a receipt never gets a receipt.
pub fn is_receipt_path(path: &str) -> bool {
    path.ends_with("/received") || path.contains("/received/")
}

/// Tells if a receiver took `sent`, when it says that it took `taken`. Two numbers are the same when they differ by
/// less than half a hundredth: an IS-07 number goes out in hundredths, and a whole number can come back as a decimal.
/// Why: `confirm` compares what was sent with what came back.
pub fn same_value(sent: &Value, taken: &Value) -> bool {
    match (sent.as_f64(), taken.as_f64()) {
        (Some(sent_number), Some(taken_number)) => (sent_number - taken_number).abs() < 0.005,
        _ => sent == taken,
    }
}

/// Gives the path of the tally that the receipt tally `path` is for. None: `path` is no receipt tally.
/// Why: a receipt tally is listed and grouped like its tally.
pub fn base_path(path: &str) -> Option<&str> {
    path.strip_suffix("/received").or_else(|| path.rsplit_once("/received/").map(|(base, _)| base))
}

/// Gives the path of the receipt tally of the whole tally `path`. Why: one place for the name.
pub fn whole_path(path: &str) -> String {
    format!("{path}/received")
}

/// Gives the path of the receipt tally of receiver `receiver` for tally `path`. Why: one place for the name.
pub fn receiver_path(path: &str, receiver: &str) -> String {
    format!("{path}/received/{receiver}")
}

/// What a receiver said last for one tally that it follows.
#[derive(Clone, Debug, Default)]
struct Answer {
    /// The value of its last receipt, also one that did not count.
    value: Option<Value>,
    /// The time of that receipt.
    at: f64,
    /// The proof of that receipt.
    proof: Option<Proof>,
    /// The last change is confirmed.
    confirmed: bool,
    /// The time of the oldest change that is not confirmed.
    waiting_since: Option<f64>,
}

/// One receiver in the book.
#[derive(Clone, Debug)]
struct Held {
    /// Who declared it (`set_receivers`).
    owner: String,
    label: String,
    can: Proof,
    /// It vanished: everything that it follows is not received, until it answers.
    lost: bool,
    answers: BTreeMap<String, Answer>,
}

impl Held {
    /// Gives the state of the receiver for one tally, at time `now` with the wait `wait_seconds`.
    fn state(&self, answer: &Answer, now: f64, wait_seconds: f64) -> &'static str {
        if self.can == Proof::Sent {
            return "cannot";
        }
        if self.lost {
            return "not_received";
        }
        if answer.confirmed {
            return "received";
        }
        match answer.waiting_since {
            Some(since) if now - since >= wait_seconds => "not_received",
            _ => "waiting",
        }
    }
}

/// The last change of a followed tally.
#[derive(Clone, Debug)]
struct Change {
    value: Value,
    at: f64,
}

/// A receipt tally to set: (path, label, value).
pub type Published = (String, String, bool);

/// The book of the receivers and their answers.
#[derive(Debug)]
pub struct Book {
    receivers: BTreeMap<String, Held>,
    /// path → the names of the receivers that follow it.
    followers: HashMap<String, BTreeSet<String>>,
    /// path → its last change.
    last: HashMap<String, Change>,
    /// The receipt tallies that were set, with their value.
    published: HashMap<String, bool>,
    wait_seconds: f64,
}

impl Default for Book {
    fn default() -> Book {
        Book { receivers: BTreeMap::new(), followers: HashMap::new(), last: HashMap::new(), published: HashMap::new(), wait_seconds: WAIT_AT_START }
    }
}

/// Gives the paths of `receiver` that a receiver may follow: not empty, at most 240 bytes, no receipt, each one time,
/// at most `PATHS_MAXIMUM`.
fn allowed_paths(receiver: &Receiver) -> BTreeSet<String> {
    receiver.paths.iter().filter(|path| !path.is_empty() && path.len() <= 240 && !is_receipt_path(path)).take(PATHS_MAXIMUM).cloned().collect()
}

impl Book {
    /// Replaces the receivers of `owner` with `receivers`. `values` gives the value and the time of each tally that
    /// is in the store now. Gives the number of receivers that it took. A receiver of the owner that is not in the
    /// list leaves the book. A name that another owner holds is refused.
    pub fn set_receivers(&mut self, owner: &str, receivers: &[Receiver], values: &HashMap<String, (Value, f64)>, now: f64) -> usize {
        let names: BTreeSet<&str> = receivers.iter().map(|receiver| receiver.name.as_str()).collect();
        let left: Vec<String> = self.receivers.iter().filter(|(name, held)| held.owner == owner && !names.contains(name.as_str())).map(|(name, _)| name.clone()).collect();
        for name in left {
            self.remove(&name);
        }
        let mut taken = 0;
        for receiver in receivers {
            if self.take(owner, receiver, values, now) {
                taken += 1;
            }
        }
        self.index();
        taken
    }

    /// Takes one receiver of `owner` into the book, or brings it up to date. False: refused.
    fn take(&mut self, owner: &str, receiver: &Receiver, values: &HashMap<String, (Value, f64)>, now: f64) -> bool {
        let known = self.receivers.get(&receiver.name);
        if receiver.name.is_empty() || receiver.name.contains('/') || known.is_some_and(|held| held.owner != owner) || (known.is_none() && self.receivers.len() >= RECEIVERS_MAXIMUM) {
            return false;
        }
        let paths = allowed_paths(receiver);
        let held = self.receivers.entry(receiver.name.clone()).or_insert_with(|| Held { owner: owner.to_string(), label: String::new(), can: receiver.can, lost: false, answers: BTreeMap::new() });
        // A lost receiver that is declared again stays lost: only an answer of its own brings it back.
        (held.label, held.can) = (receiver.label.clone(), receiver.can);
        held.answers.retain(|path, _| paths.contains(path));
        for path in paths {
            if held.answers.contains_key(&path) {
                continue;
            }
            // A new follower must confirm the value that the tally has now.
            let mut answer = Answer::default();
            if let Some((value, at)) = values.get(&path) {
                self.last.entry(path.clone()).or_insert_with(|| Change { value: value.clone(), at: *at });
                answer.waiting_since = Some(now);
            }
            held.answers.insert(path, answer);
        }
        true
    }

    /// Makes `followers` again from the receivers, and forgets the last change of each tally that nobody follows.
    fn index(&mut self) {
        self.followers.clear();
        for (name, held) in &self.receivers {
            for path in held.answers.keys() {
                self.followers.entry(path.clone()).or_default().insert(name.clone());
            }
        }
        let followers = &self.followers;
        self.last.retain(|path, _| followers.contains_key(path));
    }

    /// Tells if somebody follows a tally. Why: `set` then asks the book at each change.
    pub fn followed(&self) -> bool {
        !self.followers.is_empty()
    }

    /// Notes a change of tally `path` to `value` at time `now`: each follower must confirm it. The wait of a
    /// follower that still waits for an older change goes on from that older change.
    pub fn changed(&mut self, path: &str, value: &Value, now: f64) {
        let Some(names) = self.followers.get(path) else { return };
        self.last.insert(path.to_string(), Change { value: value.clone(), at: now });
        for name in names {
            if let Some(answer) = self.receivers.get_mut(name).and_then(|held| held.answers.get_mut(path)) {
                answer.confirmed = false;
                answer.waiting_since.get_or_insert(now);
            }
        }
    }

    /// Takes a receipt at time `now`. True: it counts (the receiver follows the tally and can answer, the value is the
    /// last one, and the time, if given, is the time of the last change). A receipt that does not count is kept as
    /// what the receiver said, and changes no state.
    pub fn confirm(&mut self, receipt: &Receipt, now: f64) -> bool {
        let last = self.last.get(&receipt.path);
        let good = last.is_some_and(|change| same_value(&change.value, &receipt.value) && receipt.origin_timestamp.as_ref().is_none_or(|timestamp| *timestamp == tai(change.at)));
        let Some(held) = self.receivers.get_mut(&receipt.receiver).filter(|held| held.can != Proof::Sent) else { return false };
        let can = held.can;
        let Some(answer) = held.answers.get_mut(&receipt.path) else { return false };
        (answer.value, answer.at, answer.proof) = (Some(receipt.value.clone()), now, Some(receipt.proof.min(can)));
        if good {
            (answer.confirmed, answer.waiting_since) = (true, None);
            held.lost = false;
        }
        good
    }

    /// Marks receiver `receiver` as lost: it stays in the book, not received. False: no such receiver.
    pub fn lost(&mut self, receiver: &str) -> bool {
        self.receivers.get_mut(receiver).map(|held| held.lost = true).is_some()
    }

    /// Takes receiver `receiver` out of the book. False: no such receiver. Its receipt tallies go to false at the
    /// next `publish` (the store has no way to take a tally out).
    pub fn remove(&mut self, receiver: &str) -> bool {
        let removed = self.receivers.remove(receiver).is_some();
        if removed {
            self.index();
        }
        removed
    }

    /// Sets the wait, within `WAIT_RANGE`. Gives the wait that is set.
    pub fn set_wait_seconds(&mut self, seconds: f64) -> f64 {
        if seconds.is_finite() {
            self.wait_seconds = seconds.clamp(WAIT_RANGE[0], WAIT_RANGE[1]);
        }
        self.wait_seconds
    }

    /// Gives the wait, seconds.
    pub fn wait_seconds(&self) -> f64 {
        self.wait_seconds
    }

    /// Gives the state of each receiver of tally `path` at time `now`: (name, state), in the order of the names.
    fn states(&self, path: &str, now: f64) -> Vec<(&str, &'static str)> {
        let Some(names) = self.followers.get(path) else { return Vec::new() };
        names.iter().filter_map(|name| self.receivers.get(name).and_then(|held| held.answers.get(path).map(|answer| (name.as_str(), held.state(answer, now, self.wait_seconds))))).collect()
    }

    /// Gives the receipt tallies that must be set now, at time `now`, and notes them as set: for each followed tally,
    /// one for each receiver that can answer and one for the whole. A state `waiting` keeps the value (false for a
    /// tally that was never set). A receipt tally of a receiver that left goes to false.
    pub fn publish(&mut self, now: f64) -> Vec<Published> {
        let mut wanted: BTreeMap<String, (String, Option<bool>)> = BTreeMap::new();
        for path in self.followers.keys() {
            let states = self.states(path, now);
            let answering: Vec<&(&str, &'static str)> = states.iter().filter(|(_, state)| *state != "cannot").collect();
            if answering.is_empty() {
                continue;
            }
            for (name, state) in &answering {
                let label = self.receivers.get(*name).map_or("", |held| held.label.as_str());
                wanted.insert(receiver_path(path, name), (format!("{path} · RECEIVED BY {label}"), value_of_state(state)));
            }
            wanted.insert(whole_path(path), (format!("{path} · RECEIVED BY ALL"), value_of_state(whole_state(&states))));
        }
        let mut out = Vec::new();
        // The receipt tallies of who left: false, and their place under the maximum is free again.
        let gone: Vec<String> = self.published.keys().filter(|path| !wanted.contains_key(*path)).cloned().collect();
        for path in gone {
            if self.published.remove(&path) == Some(true) {
                out.push((path, String::new(), false));
            }
        }
        for (path, (label, value)) in wanted {
            let before = self.published.get(&path).copied();
            if before.is_none() && self.published.len() >= RECEIPT_TALLIES_MAXIMUM {
                continue;
            }
            let value = value.or(before).unwrap_or(false);
            if before != Some(value) {
                self.published.insert(path.clone(), value);
                out.push((path, label, value));
            }
        }
        out
    }

    /// Gives the report of GET /api/is07/receipts at time `now`: the wait, the receivers with a tally that is not
    /// received (`faults`), and each followed tally with its receivers (only `path` when it is given). `values`
    /// gives the value and the time of a tally of the store.
    pub fn report(&self, path: Option<&str>, now: f64) -> Value {
        let mut paths: Vec<&String> = self.followers.keys().filter(|followed| path.is_none_or(|only| only == followed.as_str())).collect();
        paths.sort();
        let tallies: Vec<Value> = paths
            .iter()
            .map(|followed| {
                let states = self.states(followed, now);
                let receivers: Vec<Value> = states.iter().filter_map(|(name, state)| self.receiver_json(followed, name, state)).collect();
                let last = self.last.get(*followed);
                json!({"path": followed, "value": last.map(|change| change.value.clone()), "at": last.map(|change| change.at), "state": whole_state(&states), "receivers": receivers})
            })
            .collect();
        json!({"wait_seconds": self.wait_seconds, "faults": self.faults(now), "tallies": tallies})
    }

    /// Gives one receiver of one tally for the report.
    fn receiver_json(&self, path: &str, name: &str, state: &str) -> Option<Value> {
        let held = self.receivers.get(name)?;
        let answer = held.answers.get(path)?;
        Some(json!({"name": name, "label": held.label, "can": held.can.name(), "proof": answer.proof.map(Proof::name), "state": state, "value": answer.value, "at": if answer.value.is_some() { Some(answer.at) } else { None }, "lost": held.lost}))
    }

    /// Gives each receiver that has a tally that is not received at time `now`: its name, its label, the number of
    /// such tallies, the first of them and since when. Why: one dead lamp is one fault, not one for each tally.
    pub fn faults(&self, now: f64) -> Vec<Value> {
        self.receivers
            .iter()
            .filter_map(|(name, held)| {
                let missing: Vec<(&String, &Answer)> = held.answers.iter().filter(|(_, answer)| held.state(answer, now, self.wait_seconds) == "not_received").collect();
                let (path, answer) = missing.first()?;
                Some(json!({"receiver": name, "label": held.label, "count": missing.len(), "path": path, "since": answer.waiting_since.unwrap_or(answer.at), "lost": held.lost}))
            })
            .collect()
    }

    /// Gives the state of tally `path` at time `now`.
    pub fn state(&self, path: &str, now: f64) -> &'static str {
        whole_state(&self.states(path, now))
    }

    /// Gives the receivers of the book as `set_receivers` takes them, with the owner of each. Why: a file keeps the
    /// receivers that cannot declare themselves again (WebSocket connections).
    pub fn receivers_of(&self, owner: &str) -> Vec<Receiver> {
        self.receivers.iter().filter(|(_, held)| held.owner == owner).map(|(name, held)| Receiver { name: name.clone(), label: held.label.clone(), can: held.can, paths: held.answers.keys().cloned().collect() }).collect()
    }
}

/// Gives the value of a receipt tally for a state: true (received), false (not received), None (waiting: keep).
fn value_of_state(state: &str) -> Option<bool> {
    match state {
        "received" => Some(true),
        "not_received" => Some(false),
        _ => None,
    }
}

/// Gives the state of a tally from the states of its receivers: `none` without a receiver, `cannot` when none can
/// answer, else the worst of those that can answer (`not_received`, then `waiting`, then `received`).
fn whole_state(states: &[(&str, &'static str)]) -> &'static str {
    let has = |wanted: &str| states.iter().any(|(_, state)| *state == wanted);
    if states.is_empty() {
        "none"
    } else if has("not_received") {
        "not_received"
    } else if has("waiting") {
        "waiting"
    } else if has("received") {
        "received"
    } else {
        "cannot"
    }
}

/// Set while somebody follows a tally. Why: `set` asks it at each change of each tally, without a lock.
static FOLLOWED: AtomicBool = AtomicBool::new(false);

/// Gives the one book of the Tap, locked. Why: the only access to it.
fn book() -> MutexGuard<'static, Book> {
    static BOOK: OnceLock<Mutex<Book>> = OnceLock::new();
    BOOK.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Calls the book of the process that holds the store, when that is another process. None: the book is here.
fn remote(method: &str, arguments: Value) -> Option<Value> {
    REMOTE.get().map(|remote| (remote.receipts)(method, &arguments))
}

/// Notes a change of a tally (from `set`, under the lock of the store). Why: each follower must confirm it.
pub(crate) fn changed(path: &str, value: &Value, now: f64) {
    if FOLLOWED.load(Ordering::Acquire) && !is_receipt_path(path) {
        book().changed(path, value, now);
    }
}

/// Replaces the receivers of `owner` (a lamp table, a screen, a connection) with `receivers`. Gives the number that
/// were taken. An empty list takes the owner's receivers out: it left properly.
///
/// Why: the lamps, LOGIC and the screens declare themselves with it, again every few seconds.
pub fn set_receivers(owner: &str, receivers: &[Receiver]) -> usize {
    if let Some(answer) = remote("set_receivers", json!({"owner": owner, "receivers": receivers.iter().map(Receiver::json).collect::<Vec<_>>()})) {
        return answer.as_u64().unwrap_or(0) as usize;
    }
    let values: HashMap<String, (Value, f64)> = {
        let store = crate::state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        receivers.iter().flat_map(|receiver| receiver.paths.iter()).filter_map(|path| store.tallies.get(path).map(|tally| (path.clone(), (tally.value.clone(), tally.at)))).collect()
    };
    let mut book = book();
    let taken = book.set_receivers(owner, receivers, &values, wbs_common::now_seconds());
    FOLLOWED.store(book.followed(), Ordering::Release);
    taken
}

/// Takes a receipt. True: it counts. Its receipt tallies are set at once.
///
/// Why: a lamp, a screen or a connection answers with it.
pub fn confirm(receipt: &Receipt) -> bool {
    if let Some(answer) = remote("confirm", receipt.json()) {
        return answer.as_bool().unwrap_or(false);
    }
    let now = wbs_common::now_seconds();
    let good = book().confirm(receipt, now);
    if good {
        settle(now);
    }
    good
}

/// Takes several receipts in one call. Gives the number that counted. Their receipt tallies are set at once.
///
/// Why: the lamps answer for all their tallies a few times a second; between processes that is one call.
pub fn confirm_many(list: &[Receipt]) -> usize {
    if let Some(answer) = remote("confirm_many", Value::Array(list.iter().map(Receipt::json).collect())) {
        return answer.as_u64().unwrap_or(0) as usize;
    }
    let now = wbs_common::now_seconds();
    let counted = {
        let mut book = book();
        list.iter().filter(|receipt| book.confirm(receipt, now)).count()
    };
    if counted > 0 {
        settle(now);
    }
    counted
}

/// Marks a receiver as lost: it vanished without leaving. It stays, not received, until it answers or is removed.
pub fn lost(receiver: &str) -> bool {
    if let Some(answer) = remote("lost", json!(receiver)) {
        return answer.as_bool().unwrap_or(false);
    }
    let known = book().lost(receiver);
    settle(wbs_common::now_seconds());
    known
}

/// Takes a receiver out of the book. False: no such receiver. Why: REMOVE on the face, for a client that crashed.
pub fn remove(receiver: &str) -> bool {
    if let Some(answer) = remote("remove", json!(receiver)) {
        return answer.as_bool().unwrap_or(false);
    }
    let removed = {
        let mut book = book();
        let removed = book.remove(receiver);
        FOLLOWED.store(book.followed(), Ordering::Release);
        removed
    };
    settle(wbs_common::now_seconds());
    removed
}

/// Sets the receipt tallies that changed, at time `now`. Gives the number that it set. Only the process that holds
/// the store does it.
///
/// Why: a thread of that process calls it a few times a second, so that a wait that ends shows without a new change.
pub fn settle(now: f64) -> usize {
    if REMOTE.get().is_some() {
        return 0;
    }
    let changes = book().publish(now);
    for (path, label, value) in &changes {
        let group = {
            let store = crate::state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            base_path(path).and_then(|base| store.tallies.get(base)).map(|tally| tally.group.clone()).filter(|group| !group.is_empty()).unwrap_or_else(|| GROUP.to_string())
        };
        crate::set(path, if label.is_empty() { path } else { label }, &group, json!(value), "tap");
    }
    changes.len()
}

/// Gives the report of the receipts (see `Book::report`), of all followed tallies or of `path` only.
pub fn receipts(path: Option<&str>) -> Value {
    if let Some(answer) = remote("receipts", json!({"path": path})) {
        return answer;
    }
    book().report(path, wbs_common::now_seconds())
}

/// Gives the wait, seconds.
pub fn wait_seconds() -> f64 {
    remote("wait", Value::Null).and_then(|answer| answer.as_f64()).unwrap_or_else(|| book().wait_seconds())
}

/// Sets the wait (1 to 30 seconds). Gives the wait that is set.
pub fn set_wait_seconds(seconds: f64) -> f64 {
    if let Some(answer) = remote("wait", json!(seconds)) {
        return answer.as_f64().unwrap_or(WAIT_AT_START);
    }
    book().set_wait_seconds(seconds)
}

/// Gives the receivers that `owner` declared. Why: IS-07 keeps those of its WebSocket connections in a file.
pub fn receivers_of(owner: &str) -> Vec<Receiver> {
    if let Some(answer) = remote("receivers_of", json!(owner)) {
        return answer.as_array().map(|receivers| receivers.iter().filter_map(Receiver::from_json).collect()).unwrap_or_default();
    }
    book().receivers_of(owner)
}

/// Answers a call of another process in the process that holds the store: the method and its arguments as the
/// functions above send them. Null for a method that is not known.
///
/// Why: the host sends the service "tally" here (`Remote.receipts` on the other side).
pub fn call(method: &str, arguments: &Value) -> Value {
    match method {
        "set_receivers" => {
            let receivers: Vec<Receiver> = arguments["receivers"].as_array().map(|receivers| receivers.iter().filter_map(Receiver::from_json).collect()).unwrap_or_default();
            json!(set_receivers(arguments["owner"].as_str().unwrap_or(""), &receivers))
        }
        "confirm" => json!(Receipt::from_json(arguments).is_some_and(|receipt| confirm(&receipt))),
        "confirm_many" => json!(confirm_many(&arguments.as_array().map(|list| list.iter().filter_map(Receipt::from_json).collect::<Vec<_>>()).unwrap_or_default())),
        "lost" => json!(lost(arguments.as_str().unwrap_or(""))),
        "remove" => json!(remove(arguments.as_str().unwrap_or(""))),
        "receipts" => receipts(arguments["path"].as_str()),
        "wait" => json!(arguments.as_f64().map_or_else(wait_seconds, set_wait_seconds)),
        "receivers_of" => Value::Array(receivers_of(arguments.as_str().unwrap_or("")).iter().map(Receiver::json).collect()),
        _ => Value::Null,
    }
}

#[cfg(test)]
#[path = "receipts_tests.rs"]
mod tests;
