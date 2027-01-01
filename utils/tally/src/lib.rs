// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The store of the Tap's tallies (crate wbs-tally): each lamp, key, Signal Presence reading and parameter as one IS-07
//! event source,
//! the last changes, and the subscribers that get each change.
//!
//! Why: NMOS (Networked Media Open Specifications) IS-07 writes and serves the tallies. SNMP (Simple Network
//! Management Protocol) mirrors them. A plugin must not depend on another plugin
//! (host/tests/modular.rs), so the store is a library that both read (Ward-Beck-Audio-Tap #19). The state lives here,
//! so there is still one store in the Tap.
//!
//! Files:
//! - lib.rs (this file): the store, set(), the subscribers and the pages of changes.
//! - tally.rs: one tally and its IS-07 messages, ids and times.
//! - receipts.rs: who follows each tally and what each receiver confirmed (XTM (Ward-Beck XTM console) issue 451).
//! - holds.rs: the holds of the TEST keys (who tests which tally, until when).
//!
//! Users: NMOS-IS-07.WBSps.ca (writes, serves), SNMP.WBSps.ca (reads all()), NDI.WBSps.ca (NDI (Network Device
//! Interface): writes its tallies) and
//! COMS.WBSps.ca (reads value()).

pub mod receipts;
pub mod holds;
mod tally;
pub use tally::*;

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};

/// One change of a tally. Why: GET /api/is07 shows the last changes in the face's EVENTS list.
#[derive(Clone, Debug)]
pub struct Event {
    pub at: f64,
    pub path: String,
    pub label: String,
    pub value: Value,
}

/// A change that goes out: (source id, the state message).
///
/// Why: each WebSocket connection and the MQTT (Message Queuing Telemetry Transport) client get it through their channel. The message is made one time.
pub type Out = (String, Arc<String>);

/// The store of all tallies, the last changes, the subscribers and the lookups.
///
/// Why: the face's POST, Signal Presence, the parameters, the node and the subscribers share it through one mutex.
#[derive(Default)]
pub struct State {
    pub rev: u64,
    pub tallies: BTreeMap<String, Tally>,
    pub events: VecDeque<Event>,
    /// The WebSocket connections and the MQTT client. Each one gets each change.
    pub output_senders: Vec<Sender<Out>>,
    /// The time when the IS-04 resources last changed (a new tally came).
    pub resources_at: f64,
    /// The time of the face's last GET. Lazy: Signal Presence and WILD run only while somebody looks or listens.
    pub watched_at: f64,
    /// source id → path. Why: a lookup by id that hashes each tally costs thousands of senders × thousands of tallies.
    pub by_source: std::collections::HashMap<String, String>,
    /// path → (event type, /type) for the registry's parameters.
    pub types: std::collections::HashMap<String, Arc<(String, Value)>>,
    /// The on/off tallies under TEST now (XTM issue WardBeckSystems/XTM.WBSps.ca#449). Never saved: a restart ends each test.
    pub tests: holds::Holds,
    /// path → the time when its test started (UTC seconds). Why: the test's state message has that origin time.
    pub tested_at: std::collections::HashMap<String, f64>,
}

/// The store of another process, as a process of a split Tap sees it (Ward-Beck-Audio-Tap docs/PROCESSES.md): the
/// host gives these calls in each process except the one that holds the store (the IS-07 process).
///
/// Why: NDI sets its tallies, COMS reads one, SNMP reads all, and each of them runs in its own process. The store
/// stays one store, in one process.
#[derive(Clone, Copy)]
pub struct Remote {
    /// `set` in the process of the store.
    pub set: fn(path: &str, label: &str, group: &str, value: &Value, from: &'static str) -> bool,
    /// `value` in the process of the store.
    pub value: fn(path: &str) -> Option<Value>,
    /// `all` in the process of the store.
    pub all: fn() -> Vec<Tally>,
    /// `values_under` in the process of the store.
    pub values_under: fn(prefix: &str) -> HashMap<String, Value>,
    /// `receipts::call` in the process of the store: one function for all calls of the receipts (receipts.rs).
    pub receipts: fn(method: &str, arguments: &Value) -> Value,
}

/// The calls of the host, when the store is in another process. Why: `set`, `value` and `all` use them first.
static REMOTE: OnceLock<Remote> = OnceLock::new();

/// Gives the calls to the store of another process (one time, by the host). Why: see `Remote`.
pub fn provide_remote(remote: Remote) {
    let _ = REMOTE.set(remote);
}

/// Gives a tally as JSON (JavaScript Object Notation) (the fields that `from_json` reads). Why: a process of a split Tap sends `all()` to another.
pub fn to_json(tally: &Tally) -> Value {
    json!({"path": tally.path, "label": tally.label, "group": tally.group, "value": tally.value, "at": tally.at, "born": tally.born, "from": tally.from, "rev": tally.rev})
}

/// Makes a tally from `to_json`. None without a path. `from` keeps "xtm" or "tap" ("tap" for any other word).
/// Why: see `to_json`; `from` is a `&'static str`.
pub fn from_json(json: &Value) -> Option<Tally> {
    let text_of = |key: &str| json[key].as_str().unwrap_or("").to_string();
    let from: &'static str = match json["from"].as_str().unwrap_or("tap") {
        "xtm" => "xtm",
        "ndi" => "ndi",
        "xtm-sig" => "xtm-sig",
        "params" => "params",
        _ => "tap",
    };
    Some(Tally {
        path: json["path"].as_str()?.to_string(),
        label: text_of("label"),
        group: text_of("group"),
        value: json["value"].clone(),
        at: json["at"].as_f64().unwrap_or(0.0),
        born: json["born"].as_f64().unwrap_or(0.0),
        from,
        rev: json["rev"].as_u64().unwrap_or(0),
        typed: None,
    })
}

/// The number of changes that the store keeps. Why: the EVENTS list shows only the last changes.
const EVENTS_MAXIMUM: usize = 64;
/// The maximum number of tallies in one Tap.
///
/// Why: a page with a fault must not make the store grow without end. The registry's parameters, each a tally from the
/// start since NMOS-IS-07 8f47bdb (user, 2026-12-20), and the face's lamps (approximately 6,000) all fit with room;
/// the live Tap held 12,083 before every parameter had its tally.
const TALLIES_MAXIMUM: usize = 32000;
/// Set when the store first refuses a tally for being full. Why: the warning is written one time, not on every refusal.
static CAP_WARNING_GIVEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Gives the one store. Why: IS-07's files read or change the tallies through it; SNMP reads them.
pub fn state() -> &'static Mutex<State> {
    static STORE: OnceLock<Mutex<State>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(State { resources_at: wbs_common::now_seconds(), ..Default::default() }))
}

/// Gives the time when this Tap started (UTC (Coordinated Universal Time) seconds).
///
/// Why: POST replies give it. A page that sees it change sends all its lamps again.
pub fn boot() -> f64 {
    static BOOT_TIME: OnceLock<f64> = OnceLock::new();
    *BOOT_TIME.get_or_init(wbs_common::now_seconds)
}

/// Tells if somebody hears the tallies: a WebSocket subscriber, the MQTT broker, or the face shown in the last 10
/// seconds.
///
/// Why: Signal Presence and the parameters work only while somebody hears them (lazy).
pub fn listened() -> bool {
    let store = state().lock().unwrap();
    !store.output_senders.is_empty() || wbs_common::now_seconds() - store.watched_at < 10.0
}

/// The most bytes of a label or a group, and of the text of a tally. Why: each subscriber and each GET repeats them.
const LONGEST_LABEL: usize = 1024;
const LONGEST_TEXT: usize = 4096;

/// Gives the start of `text`, at most `most` bytes, cut between two characters.
fn shortened(text: &str, most: usize) -> &str {
    let end = (0..=most.min(text.len())).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0);
    &text[..end]
}

/// Sets one tally (new or changed), and sends it at once to each subscriber. Gives true when it changed.
///
/// Why: the face's lamps, Signal Presence and the parameters all come in through this function. It refuses an empty path, a path
/// over 240 bytes, null, objects and lists, and cuts long texts (`LONGEST_LABEL`, `LONGEST_TEXT`).
pub fn set(path: &str, label: &str, group: &str, value: Value, from: &'static str) -> bool {
    if let Some(remote) = REMOTE.get() {
        return (remote.set)(path, label, group, &value, from);
    }
    if path.is_empty() || path.len() > 240 || value.is_null() || value.is_object() || value.is_array() {
        return false;
    }
    let (label, group) = (shortened(label, LONGEST_LABEL), shortened(group, LONGEST_LABEL));
    let value = match value {
        Value::String(text) => Value::String(shortened(&text, LONGEST_TEXT).into()),
        other => other,
    };
    let now = wbs_common::now_seconds();
    let mut store = state().lock().unwrap();
    let same = store.tallies.get(path).is_some_and(|tally| tally.value == value && tally.label == label);
    if same {
        return false;
    }
    if !store.tallies.contains_key(path) {
        if store.tallies.len() >= TALLIES_MAXIMUM {
            if !CAP_WARNING_GIVEN.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!("[TALLY] the store is full ({TALLIES_MAXIMUM} tallies): new tallies are refused, first refused: {path}");
            }
            return false;
        }
        store.resources_at = now;
        let source_id = ids_of(path).0;
        store.by_source.insert(source_id, path.into());
    }
    store.rev += 1;
    let rev = store.rev;
    let born = store.tallies.get(path).map(|tally| tally.born).unwrap_or(now);
    let changed_value = store.tallies.get(path).map(|tally| tally.value != value).unwrap_or(true);
    let typed = store.types.get(path).cloned();
    let tally = Tally {
        path: path.into(),
        label: label.into(),
        group: group.into(),
        value: value.clone(),
        at: if changed_value { now } else { store.tallies[path].at },
        born,
        from,
        rev,
        typed,
    };
    if changed_value {
        // Make the message only when somebody listens. The ids and the JSON of each change took most of the time of a
        // large POST.
        // A tally under TEST keeps its real change here, but the change does not go out: the far end still sees the test.
        if !store.output_senders.is_empty() && !store.tests.active(path) {
            let message: Out = (tally.ids().0, Arc::new(tally.state().to_string()));
            store.output_senders.retain(|out| out.send(message.clone()).is_ok());
        }
        // Each receiver that follows the tally must now confirm this value (receipts.rs).
        receipts::changed(path, &value, now);
        store.events.push_front(Event { at: now, path: path.into(), label: label.into(), value });
        store.events.truncate(EVENTS_MAXIMUM);
    }
    store.tallies.insert(path.into(), tally);
    true
}

/// Gives the tally as it goes out: under TEST it is `true` since the test started, else the tally itself.
///
/// Why: the WebSocket, MQTT and the Events API send this. GET /api/is07, LOGIC and SNMP read the real value.
pub fn outgoing(tally: &Tally) -> Tally {
    let store = state().lock().unwrap();
    outgoing_in(&store, tally)
}

fn outgoing_in(store: &State, tally: &Tally) -> Tally {
    if !store.tests.active(&tally.path) {
        return tally.clone();
    }
    Tally { value: Value::Bool(true), at: store.tested_at.get(&tally.path).copied().unwrap_or(tally.at), ..tally.clone() }
}

/// Sends one tally to each subscriber, as it goes out now. Why: the start and the end of a test are not changes of the store.
fn send_outgoing(store: &mut State, tally: &Tally) {
    if store.output_senders.is_empty() {
        return;
    }
    let shown = outgoing_in(store, tally);
    let message: Out = (shown.ids().0, Arc::new(shown.state().to_string()));
    store.output_senders.retain(|out| out.send(message.clone()).is_ok());
}

/// Holds or releases the TEST of the on/off tally at `path` for `holder` ("" for LOGIC and the control protocols).
/// Gives true when the tally was already on, so that the key can say ALREADY ON.
///
/// Why: POST /api/is07 {test} calls it. Only an on/off tally can be tested, and only in the process of the store. The
/// real value stays in the store; a test never darkens a tally.
pub fn hold_test(path: &str, holder: &str, on: bool) -> Result<bool, String> {
    if REMOTE.get().is_some() {
        return Err("the tallies are in another process".into());
    }
    let (now, now_seconds) = (std::time::Instant::now(), wbs_common::now_seconds());
    let mut store = state().lock().unwrap();
    let Some(tally) = store.tallies.get(path).cloned() else { return Err(format!("no tally {path}")) };
    let Value::Bool(already_on) = tally.value else { return Err("only an on/off tally can be tested".into()) };
    if !on {
        store.tests.release(path, holder, now);
        return Ok(already_on);
    }
    let started = !store.tests.active(path);
    if !store.tests.hold(path, holder, now, holds::lasts_for(holder)) {
        return Err("too many tests at one time".into());
    }
    if started {
        store.tested_at.insert(path.to_string(), now_seconds);
        if !already_on {
            send_outgoing(&mut store, &tally);
        }
    }
    Ok(already_on)
}

/// Ends the tests whose holds have passed: the value of this moment goes out with a new time. Gives the paths that ended.
///
/// Why: the IS-07 plugin calls it some times a second, so a test ends by itself when the hand or the page is gone.
pub fn settle_tests() -> Vec<String> {
    let mut store = state().lock().unwrap();
    let ended = store.tests.settle(std::time::Instant::now());
    for path in &ended {
        store.tested_at.remove(path);
        if let Some(tally) = store.tallies.get(path).cloned() {
            let fresh = Tally { at: wbs_common::now_seconds(), ..tally };
            send_outgoing(&mut store, &fresh);
        }
    }
    ended
}

/// Gives the paths under TEST now. Why: GET /api/is07 lists them as `tests`.
pub fn tests() -> Vec<String> {
    state().lock().unwrap().tests.held()
}

/// Gives `path` its own event type and /type (before its first set). Why: IS-07's params.rs types the registry's parameters.
pub fn typed(path: &str, event_type: String, type_json: Value) {
    state().lock().unwrap().types.insert(path.into(), Arc::new((event_type, type_json)));
}

/// Sets the lamps from the face: {path: {label, group, value}}. Gives the number of tallies that changed.
///
/// Why: POST /api/is07 {lamps} calls it.
pub fn lamps(lamp_map: &Map<String, Value>) -> usize {
    lamp_map
        .iter()
        .filter(|(path, lamp)| {
            let label = lamp["label"].as_str().unwrap_or(path);
            let group = lamp["group"].as_str().unwrap_or("");
            set(path, label, group, lamp["value"].clone(), "xtm")
        })
        .count()
}

/// Adds a subscriber, and gives its channel of each change from now on. Why: each WebSocket and the MQTT client use it.
pub fn listen() -> std::sync::mpsc::Receiver<Out> {
    let (out_sender, out_receiver) = std::sync::mpsc::channel();
    state().lock().unwrap().output_senders.push(out_sender);
    out_receiver
}

/// The most tallies in one answer of GET /api/is07. Why: the whole list (15,000 tallies) was 2-5 megabytes, sent again
/// at each change and parsed on the page's main thread (XTM (Ward-Beck XTM console) #42, agreed S3). Each tally is
/// approximately 300 bytes, so a page stays under 256 kilobytes, the flow's limit.
pub const PAGE_MAXIMUM: usize = 500;

/// Gives one page of the tallies changed after `since`: (their JSON, the cursor for the next ask, more are left).
///
/// Why: IS-07's GET /api/is07 answers with it. The cursor is the last tally's revision when the page is cut, else the
/// store's `head`. A tally that changes while a client pages gets a new, higher revision, so it comes in a later page.
pub fn page(tallies: &BTreeMap<String, Tally>, since: u64, limit: usize, head: u64) -> (Vec<Value>, u64, bool) {
    let limit = limit.clamp(1, PAGE_MAXIMUM);
    let mut newer: Vec<&Tally> = tallies.values().filter(|tally| tally.rev > since).collect();
    newer.sort_unstable_by_key(|tally| tally.rev);
    let more = newer.len() > limit;
    newer.truncate(limit);
    let rev = if more { newer.last().map(|tally| tally.rev).unwrap_or(head) } else { head };
    let list = newer
        .iter()
        .map(|tally| {
            let (source_id, _, sender_id, _) = tally.ids();
            json!({"path": tally.path, "label": tally.label, "group": tally.group, "value": tally.value, "type": tally.event_type(),
                   "from": tally.from, "at": tally.at, "rev": tally.rev, "source_id": source_id, "sender_id": sender_id})
        })
        .collect();
    (list, rev, more)
}

/// Gives a copy of each tally. Why: IS-07's node lists its sources, flows and senders from them; SNMP mirrors them.
pub fn all() -> Vec<Tally> {
    if let Some(remote) = REMOTE.get() {
        return (remote.all)();
    }
    state().lock().unwrap().tallies.values().cloned().collect()
}

/// Gives the values of the tallies whose path starts with `prefix`, by path.
///
/// Why: a plugin that reads many tallies at a fast rate asks one time, and gets only those. A `value` call for each, or
/// `all` with every tally, costs much between processes (Ward-Beck-Audio-Tap#38).
pub fn values_under(prefix: &str) -> HashMap<String, Value> {
    if let Some(remote) = REMOTE.get() {
        return (remote.values_under)(prefix);
    }
    state().lock().unwrap().tallies.iter().filter(|(path, _)| path.starts_with(prefix)).map(|(path, tally)| (path.to_string(), tally.value.clone())).collect()
}

/// Gives the value of the tally at `path` (None: no such tally).
///
/// Why: a plugin reads one tally that another plugin sets, without a copy of the whole store (COMS reads the NDI
/// rack's program/<flow>, NDI.WBSps.ca#4).
pub fn value(path: &str) -> Option<Value> {
    if let Some(remote) = REMOTE.get() {
        return (remote.value)(path);
    }
    state().lock().unwrap().tallies.get(path).map(|tally| tally.value.clone())
}

/// Gives the tally of a source id. Why: the Events API (Application Programming Interface) and IS-05 find a tally by its source id.
pub fn find_source(id: &str) -> Option<Tally> {
    let store = state().lock().unwrap();
    store.by_source.get(id).and_then(|path| store.tallies.get(path)).cloned()
}

/// Gives the time when the IS-04 resources last changed. Why: the node gives its resources' version from it.
pub fn resources_at() -> f64 {
    state().lock().unwrap().resources_at
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_one_event_and_a_repeat_none() {
        assert!(set("t/ON", "T ON", "T", json!(true), "xtm"));
        assert!(!set("t/ON", "T ON", "T", json!(true), "xtm"));
        assert!(set("t/ON", "T ON", "T", json!(false), "xtm"));
        let store = state().lock().unwrap();
        assert_eq!(store.events.iter().filter(|event| event.path == "t/ON").count(), 2);
    }

    #[test]
    fn long_texts_are_cut() {
        let long = "é".repeat(5000);
        assert!(set("t/long", &long, &long, json!(long), "xtm"));
        assert!(!set("t/long", &long, &long, json!(long), "xtm"), "the same again is no change");
        let store = state().lock().unwrap();
        let tally = &store.tallies["t/long"];
        assert_eq!((tally.label.len(), tally.group.len(), tally.value.as_str().unwrap().len()), (LONGEST_LABEL, LONGEST_LABEL, LONGEST_TEXT));
        assert_eq!(shortened("aé", 2), "a");
    }

    /// A subscriber gets true at the start of a test, no change during it, then the value of the moment of release.
    /// `value()` stays real all the time (XTM issue 449).
    #[test]
    fn a_test_goes_out_and_the_real_value_returns() {
        set("hold/lamp", "L", "T", json!(false), "xtm");
        set("hold/level", "L", "T", json!(3), "xtm");
        let heard = listen();
        let mine = |heard: &std::sync::mpsc::Receiver<Out>| -> Vec<Value> {
            let source = ids_of("hold/lamp").0;
            heard.try_iter().filter(|(source_id, _)| *source_id == source).map(|(_, message)| serde_json::from_str::<Value>(&message).unwrap()["payload"]["value"].clone()).collect()
        };
        assert!(hold_test("hold/level", "window-1", true).is_err(), "only on/off");
        assert!(hold_test("hold/none", "window-1", true).is_err());
        assert_eq!(hold_test("hold/lamp", "window-1", true), Ok(false));
        assert_eq!(mine(&heard), vec![json!(true)]);
        assert_eq!(value("hold/lamp"), Some(json!(false)), "LOGIC and SNMP read the real value");
        assert_eq!(tests(), vec!["hold/lamp".to_string()]);
        let real = state().lock().unwrap().tallies["hold/lamp"].clone();
        assert_eq!(outgoing(&real).value, json!(true));
        // the real state changes two times meanwhile: kept, not sent
        assert!(set("hold/lamp", "L", "T", json!(true), "xtm"));
        assert!(set("hold/lamp", "L", "T", json!(false), "xtm"));
        assert!(mine(&heard).is_empty());
        hold_test("hold/lamp", "window-1", false).unwrap();
        assert!(settle_tests().is_empty(), "a short press shows for half a second");
        std::thread::sleep(holds::SHOWN_AT_LEAST + std::time::Duration::from_millis(30));
        assert_eq!(settle_tests(), vec!["hold/lamp".to_string()]);
        assert_eq!(mine(&heard), vec![json!(false)]);
        let real = state().lock().unwrap().tallies["hold/lamp"].clone();
        assert_eq!(outgoing(&real).value, json!(false));
        // a tally that is on says so, and nothing goes out at the start
        set("hold/lit", "L", "T", json!(true), "xtm");
        assert_eq!(hold_test("hold/lit", "", true), Ok(true));
        hold_test("hold/lit", "", false).unwrap();
    }

    #[test]
    fn value_reads_one_tally() {
        assert_eq!(value("t/value"), None);
        set("t/value", "T", "T", json!(true), "ndi");
        assert_eq!(value("t/value"), Some(json!(true)));
    }

    #[test]
    fn objects_are_not_tallies() {
        assert!(!set("o", "O", "", json!({"a": 1}), "xtm"));
        assert!(!set("", "O", "", json!(true), "xtm"));
    }

    #[test]
    fn a_since_0_answer_is_one_page_under_256_kilobytes() {
        // 15,000 tallies held (the count in the 2026-12-10 HAR (HTTP (HyperText Transfer Protocol) Archive)), with long paths and labels like the page's.
        let mut tallies = BTreeMap::new();
        for fader_index in 0..15_000u64 {
            let path = format!("fadersRoute/M470F fader {fader_index}/ON SELECT LONG NAME");
            let tally = Tally { path: path.clone(), label: format!("FADERS {fader_index} ON SELECT"), group: "FADERS".into(),
                                value: json!(fader_index % 2 == 0), at: 1.0, born: 1.0, from: "tap", rev: fader_index + 1, typed: None };
            tallies.insert(path, tally);
        }
        let (list, rev, more) = page(&tallies, 0, usize::MAX, 15_000);
        let bytes = serde_json::to_string(&list).unwrap().len();
        assert!(bytes < 256 * 1024, "{bytes} bytes");
        assert_eq!((list.len(), rev, more), (PAGE_MAXIMUM, 500, true));
        // The client follows the cursor until all came: each tally one time.
        let (mut since, mut seen) = (0, 0);
        loop {
            let (page_list, cursor, more) = page(&tallies, since, PAGE_MAXIMUM, 15_000);
            seen += page_list.len();
            since = cursor;
            if !more { break; }
        }
        assert_eq!((seen, since), (15_000, 15_000));
    }
}
