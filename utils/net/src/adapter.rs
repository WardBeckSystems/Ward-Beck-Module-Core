// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The network adapters of this machine: what carries each one (`wbs_sys::Medium`), and whether the Tap may use it for
//! more than this machine (Ward-Beck-Audio-Tap#183).
//!
//! Why: multicast on Wi-Fi is sent at a low rate with no repeat, so one stereo stream can fill the air of a room. A Tap on
//! a laptop serves that laptop. So a wireless adapter is `LocalOnly`: the Tap joins no group and sends nothing on it. The
//! adapter can only narrow the install profile (wbs_common::profile), it never opens a gate that the profile closes.
//! A wired adapter, one made by software and one that the system does not tell are `Full`: as before.
//!
//! A person changes it in `tap.json`, for one adapter by its name:
//! `"adapters": {"wlp2s0": {"policy": "full"}, "enp3s0": {"medium": "wireless"}}`
//! - `policy`: `full` or `local_only`. It decides, for every medium.
//! - `medium`: a name of `wbs_sys::Medium`, for an adapter that the system tells wrongly (a Wi-Fi bridge looks wired).
//! - `budget`: the most that one module may send by the adapter each second, `{"packets": 1200, "bytes": 400000}`, or
//!   `"none"` for no limit (budget.rs). A wireless adapter that a person opened has one by default.
//!
//! One thread looks at the adapters and at `tap.json` again each `LOOK_AGAIN`. The senders and the joins read what it
//! found, so that no packet waits for a file. A sender follows a change; a listener joins only when it starts.

use crate::budget::Budget;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, SystemTime};
use wbs_common::profile;
use wbs_sys::Medium;

/// The time between two looks at the adapters. Why longer on Windows: the system takes tens of milliseconds for a list.
const LOOK_AGAIN: Duration = Duration::from_secs(if cfg!(windows) { 10 } else { 2 });

/// What the Tap may do on an adapter. The install profile must allow it too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterPolicy {
    /// joins no group and sends nothing: the Tap stays on this machine
    LocalOnly,
    /// all that the install profile allows
    Full,
}

impl AdapterPolicy {
    /// Gives the name of the policy. Why: tap.json and GET /api/ports use it.
    pub fn name(self) -> &'static str {
        match self {
            AdapterPolicy::LocalOnly => "local_only",
            AdapterPolicy::Full => "full",
        }
    }

    /// Reads a name. Gives None for other text.
    pub fn parse(text: &str) -> Option<AdapterPolicy> {
        [AdapterPolicy::LocalOnly, AdapterPolicy::Full].into_iter().find(|policy| policy.name() == text.trim().to_ascii_lowercase())
    }

    /// Gives the policy of a medium that nobody chose one for. Why: this is the one place of the default.
    pub fn default_of(medium: Medium) -> AdapterPolicy {
        match medium {
            Medium::Wireless => AdapterPolicy::LocalOnly,
            Medium::Loopback | Medium::Wired | Medium::Virtual | Medium::Unknown => AdapterPolicy::Full,
        }
    }
}

/// One adapter of this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkAdapter {
    pub name: String,
    /// the number of the system; 0 = not known
    pub index: u32,
    /// the IPv4 (Internet Protocol version 4) addresses; none while the adapter is not in use
    pub addresses: Vec<Ipv4Addr>,
    pub medium: Medium,
    pub policy: AdapterPolicy,
    /// tap.json names the medium
    pub medium_chosen: bool,
    /// tap.json names the policy
    pub policy_chosen: bool,
    /// the most that one module may send by this adapter each second; None = no limit
    pub send_budget: Option<Budget>,
    /// tap.json names the budget
    pub budget_chosen: bool,
}

impl NetworkAdapter {
    /// Makes an adapter with the default policy of its medium.
    pub fn new(index: u32, name: &str, medium: Medium, addresses: &[Ipv4Addr]) -> NetworkAdapter {
        let policy = AdapterPolicy::default_of(medium);
        NetworkAdapter { name: name.into(), index, addresses: addresses.to_vec(), medium, policy, medium_chosen: false, policy_chosen: false, send_budget: Budget::default_of(medium, policy), budget_chosen: false }
    }

    /// Gives the reason of a refused join or send. Why: the faces and the log show one text.
    pub(crate) fn refusal(&self) -> String {
        let why = if self.policy_chosen { "set to local only".to_string() } else { format!("{}: local only", self.medium.name()) };
        format!("adapter {} is {why} (\"adapters\" in tap.json changes it)", self.name)
    }

    /// Gives the adapter as JSON (JavaScript Object Notation). Why: GET /api/ports lists it.
    fn json(&self) -> Value {
        json!({
            "name": self.name, "index": self.index, "addresses": self.addresses.iter().map(Ipv4Addr::to_string).collect::<Vec<_>>(),
            "medium": self.medium.name(), "medium_from": if self.medium_chosen { "tap.json" } else { "system" },
            "policy": self.policy.name(), "policy_from": if self.policy_chosen { "tap.json" } else { "default" },
            "send_budget": self.send_budget.map(Budget::json), "send_budget_from": if self.budget_chosen { "tap.json" } else { "default" },
        })
    }
}

/// The choice of a person for one adapter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Choice {
    medium: Option<Medium>,
    policy: Option<AdapterPolicy>,
    /// Some(None): a person chose no limit
    budget: Option<Option<Budget>>,
}

/// Reads the choices of `"adapters"` in `tap.json`, and what is wrong with them. A wrong value is passed over, so the
/// default stays.
fn read_choices(configuration: &Value) -> (BTreeMap<String, Choice>, Vec<String>) {
    let mut faults = Vec::new();
    let mut read = |adapter: &str, key: &str, value: &Value, known: bool| {
        if !value.is_null() && !known {
            faults.push(format!("tap.json: adapters.{adapter}.{key} {value} is not known: passed over"));
        }
    };
    let none = Map::new();
    let choices = configuration[profile::ADAPTERS_KEY]
        .as_object()
        .unwrap_or(&none)
        .iter()
        .map(|(name, choice)| {
            let medium = choice["medium"].as_str().and_then(Medium::parse);
            let policy = choice["policy"].as_str().and_then(AdapterPolicy::parse);
            let budget = Budget::parse(&choice["budget"]);
            read(name, "medium", &choice["medium"], medium.is_some());
            read(name, "policy", &choice["policy"], policy.is_some());
            read(name, "budget", &choice["budget"], budget.is_some());
            (name.clone(), Choice { medium, policy, budget })
        })
        .collect();
    (choices, faults)
}

/// Applies the choices to the adapters that the system gave.
fn apply(mut found: Vec<NetworkAdapter>, choices: &BTreeMap<String, Choice>) -> Vec<NetworkAdapter> {
    for adapter in &mut found {
        // the loopback never leaves this machine: nothing to choose
        let Some(choice) = choices.get(&adapter.name).filter(|_| adapter.medium != Medium::Loopback) else { continue };
        if let Some(medium) = choice.medium {
            (adapter.medium, adapter.medium_chosen) = (medium, true);
        }
        adapter.policy = choice.policy.unwrap_or(AdapterPolicy::default_of(adapter.medium));
        adapter.policy_chosen = choice.policy.is_some();
        adapter.send_budget = choice.budget.unwrap_or(Budget::default_of(adapter.medium, adapter.policy));
        adapter.budget_chosen = choice.budget.is_some();
    }
    found
}

/// Asks the system for its adapters.
fn of_this_machine() -> Vec<NetworkAdapter> {
    let mut found: Vec<NetworkAdapter> = wbs_sys::interfaces().into_iter().map(|(index, name)| NetworkAdapter::new(index, &name, wbs_sys::medium(index, &name), &[])).collect();
    for (name, address) in wbs_sys::version_4_interfaces() {
        match found.iter_mut().find(|adapter| adapter.name == name) {
            Some(adapter) => adapter.addresses.push(address),
            // Windows does not list the loopback with the others
            None => found.push(NetworkAdapter::new(0, &name, if address.is_loopback() { Medium::Loopback } else { Medium::Unknown }, &[address])),
        }
    }
    found
}

/// Gives what a person must know about the adapters: one that is in use and local only, and one that is forced open on
/// Wi-Fi. `sends`: the install profile sends. Why: a Tap that used Wi-Fi until now goes quiet there, and must say so.
fn warnings_of(adapters: &[NetworkAdapter], sends: bool, configuration_file: &Path) -> Vec<String> {
    adapters
        .iter()
        .filter(|adapter| !adapter.addresses.is_empty())
        .filter_map(|adapter| {
            let name = &adapter.name;
            match adapter.policy {
                AdapterPolicy::LocalOnly => Some(format!(
                    "Network adapter {name} is {}: the Tap sends no AES67, ancillary data, transport stream, lighting, tally, camera control or announcement on it, \
                     and hears no multicast there; it works on this computer as before. To use {name} as before, put \"adapters\": {{\"{name}\": {{\"policy\": \"full\"}}}} in {} and restart the Tap.",
                    if adapter.policy_chosen { "set to local only" } else { adapter.medium.name() },
                    configuration_file.display()
                )),
                AdapterPolicy::Full if adapter.medium == Medium::Wireless && sends => Some(format!(
                    "Network adapter {name} is wireless and tap.json opens it: multicast audio can fill the air for every device near it. {}",
                    match adapter.send_budget {
                        Some(budget) => format!("Each module may send {} there; \"budget\" of the adapter in tap.json changes it.", budget.text()),
                        None => "tap.json takes its send budget away.".to_string(),
                    }
                )),
                AdapterPolicy::Full => None,
            }
        })
        .collect()
}

/// A function that is told the name of an adapter, and true when it became local only (false: open again).
type Follower = Box<dyn Fn(&str, bool) + Send>;

/// The adapters that the last look found.
static FOUND: RwLock<Option<Arc<Vec<NetworkAdapter>>>> = RwLock::new(None);
/// At least one adapter is local only. Why: a machine with none pays one read of this for each packet, and no more.
static ANY_LOCAL_ONLY: AtomicBool = AtomicBool::new(false);
/// Counts the changes. Why: a gate asks again after a change.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// A test gave the adapters, so the looks change nothing.
static GIVEN_BY_TEST: AtomicBool = AtomicBool::new(false);
/// This process writes the warnings to the log.
static LOGS: AtomicBool = AtomicBool::new(false);
/// Held during a change, so that each follower hears each change once.
static FOLLOWERS: Mutex<Vec<Follower>> = Mutex::new(Vec::new());

/// Locks the followers, also after a panic of another thread.
fn followers() -> MutexGuard<'static, Vec<Follower>> {
    FOLLOWERS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Gives the choices of `tap.json`, read again when the file changed. A file that does not read keeps the last choices.
fn choices() -> BTreeMap<String, Choice> {
    static READ: Mutex<Option<(Option<SystemTime>, BTreeMap<String, Choice>)>> = Mutex::new(None);
    let path = profile::path();
    let changed_at = std::fs::metadata(&path).and_then(|metadata| metadata.modified()).ok();
    let mut read = READ.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, choices)) = read.as_ref().filter(|(last, _)| *last == changed_at) {
        return choices.clone();
    }
    let configuration = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str::<Value>(&text).ok(),
        Err(_) => Some(Value::Null),
    };
    let choices = match configuration {
        Some(configuration) => {
            let (choices, faults) = read_choices(&configuration);
            faults.iter().filter(|_| LOGS.load(Ordering::Relaxed)).for_each(|fault| wbs_log::warn("network", fault));
            choices
        }
        None => read.take().map(|(_, choices)| choices).unwrap_or_default(),
    };
    *read = Some((changed_at, choices.clone()));
    choices
}

/// Puts new adapters in force and tells the followers what changed. `given_by_test`: a test gives them, and no look
/// changes them until a test puts others with `false`.
fn put(adapters: Vec<NetworkAdapter>, given_by_test: Option<bool>) {
    let followers = followers();
    match given_by_test {
        Some(given) => GIVEN_BY_TEST.store(given, Ordering::Relaxed),
        None if GIVEN_BY_TEST.load(Ordering::Relaxed) => return,
        None => {}
    }
    let before = FOUND.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
    if before.as_deref() == Some(&adapters) {
        return;
    }
    let closed = |adapters: &[NetworkAdapter], name: &str| adapters.iter().any(|adapter| adapter.name == name && adapter.policy == AdapterPolicy::LocalOnly);
    let was: &[NetworkAdapter] = before.as_deref().map_or(&[], |adapters| adapters);
    let changes: Vec<(String, bool)> = adapters.iter().map(|adapter| (adapter.name.clone(), closed(&adapters, &adapter.name))).filter(|(name, local_only)| closed(was, name) != *local_only).collect();
    if LOGS.load(Ordering::Relaxed) {
        log_new(was, &adapters);
    }
    ANY_LOCAL_ONLY.store(adapters.iter().any(|adapter| adapter.policy == AdapterPolicy::LocalOnly), Ordering::Release);
    *FOUND.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::new(adapters));
    GENERATION.fetch_add(1, Ordering::Release);
    for (name, local_only) in &changes {
        followers.iter().for_each(|follower| follower(name, *local_only));
    }
}

/// Tells if the install profile uses the network at all, and if it sends.
fn profile_use() -> (bool, bool) {
    let gates = profile::gates();
    let sends = gates.transmit || gates.announce;
    (gates.receive || sends, sends)
}

/// Gives the warnings of `adapters` for the install profile in force; none in a profile that stays on this machine.
fn warnings(adapters: &[NetworkAdapter]) -> Vec<String> {
    let (uses, sends) = profile_use();
    if uses { warnings_of(adapters, sends, &profile::path()) } else { Vec::new() }
}

/// Writes the warnings of `now` that `before` did not have.
fn log_new(before: &[NetworkAdapter], now: &[NetworkAdapter]) {
    let old = warnings(before);
    warnings(now).iter().filter(|warning| !old.contains(warning)).for_each(|warning| wbs_log::warn("network", warning));
}

/// Looks at the adapters now.
fn look() {
    put(apply(of_this_machine(), &choices()), None);
}

/// Looks one time, then again and again on a thread of its own. A second call does nothing.
fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        look();
        wbs_common::spawn_named("net-adapters", || loop {
            std::thread::sleep(LOOK_AGAIN);
            look();
        });
    });
}

/// Gives the adapters that the last look found.
pub fn adapters() -> Arc<Vec<NetworkAdapter>> {
    start();
    FOUND.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone().unwrap_or_default()
}

/// Tells if an adapter of this machine is local only. Why: when none is, each gate lets all pass and looks no further.
pub fn any_local_only() -> bool {
    start();
    ANY_LOCAL_ONLY.load(Ordering::Acquire)
}

/// Tells if the adapter with the system's number `index` is local only.
pub fn is_local_only(index: u32) -> bool {
    any_local_only() && adapters().iter().any(|adapter| adapter.index == index && adapter.policy == AdapterPolicy::LocalOnly)
}

/// Gives the number of the changes so far. Why: see `GENERATION`.
pub(crate) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// Calls `follower(name, true)` for each local only adapter, now and when one comes, and `follower(name, false)` when one
/// is opened. Why: a library with sockets of its own (Bonjour) must be told the names.
pub fn follow_local_only(follower: impl Fn(&str, bool) + Send + 'static) {
    start();
    let mut followers = followers();
    adapters().iter().filter(|adapter| adapter.policy == AdapterPolicy::LocalOnly).for_each(|adapter| follower(&adapter.name, true));
    followers.push(Box::new(follower));
}

/// Writes the warnings to the log, now and when a new one comes. Why: one process of the Tap calls it at the start, so
/// that a warning is there once and not once for each process.
pub fn log_warnings() {
    LOGS.store(true, Ordering::Relaxed);
    let first = FOUND.read().unwrap_or_else(|poisoned| poisoned.into_inner()).is_none();
    let adapters = adapters();
    if !first {
        log_new(&[], &adapters);
    }
}

/// Gives the adapters and the warnings as JSON. Why: GET /api/ports shows them.
pub fn json() -> (Value, Value) {
    let adapters = adapters();
    (adapters.iter().map(NetworkAdapter::json).collect(), json!(warnings(&adapters)))
}

/// Puts the adapters of a test in force for the whole process; None gives those of this machine back.
/// Why: a test must not depend on the adapters of the computer it runs on. Take `profile::serial()` first.
#[doc(hidden)]
pub fn set_adapters_for_test(adapters: Option<Vec<NetworkAdapter>>) {
    start();
    match adapters {
        Some(adapters) => put(adapters, Some(true)),
        None => put(apply(of_this_machine(), &choices()), Some(false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIRED: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 5);
    const RADIO: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 5);

    /// The adapters of a laptop on a dock. Why: most tests need one of each kind.
    fn laptop() -> Vec<NetworkAdapter> {
        vec![
            NetworkAdapter::new(1, "lo", Medium::Loopback, &[Ipv4Addr::LOCALHOST]),
            NetworkAdapter::new(2, "enp1s0", Medium::Wired, &[WIRED]),
            NetworkAdapter::new(3, "wlp2s0", Medium::Wireless, &[RADIO]),
            NetworkAdapter::new(4, "docker0", Medium::Virtual, &[]),
            NetworkAdapter::new(5, "wwan0", Medium::Unknown, &[]),
        ]
    }

    /// Gives the policy of each adapter of the laptop with the choices of `configuration`.
    fn policies(configuration: Value) -> Vec<&'static str> {
        apply(laptop(), &read_choices(&configuration).0).iter().map(|adapter| adapter.policy.name()).collect()
    }

    #[test]
    fn only_a_wireless_adapter_is_local_only_by_default() {
        assert_eq!(policies(json!({"profile": "full"})), ["full", "full", "local_only", "full", "full"]);
    }

    #[test]
    fn a_person_opens_or_closes_an_adapter() {
        assert_eq!(policies(json!({"adapters": {"wlp2s0": {"policy": "full"}}})), ["full"; 5]);
        assert_eq!(policies(json!({"adapters": {"enp1s0": {"medium": "wireless"}}}))[1], "local_only");
        assert_eq!(policies(json!({"adapters": {"enp1s0": {"policy": "local_only"}}}))[1], "local_only");
        assert_eq!(policies(json!({"adapters": {"wlp2s0": {"medium": "wired"}}}))[2], "full");
        assert_eq!(policies(json!({"adapters": {"lo": {"policy": "local_only"}}}))[0], "full", "the loopback has no choice");
    }

    /// Gives the send budget of each adapter of the laptop with the choices of `configuration`.
    fn budgets(configuration: Value) -> Vec<Option<Budget>> {
        apply(laptop(), &read_choices(&configuration).0).iter().map(|adapter| adapter.send_budget).collect()
    }

    #[test]
    fn only_an_opened_wireless_adapter_has_a_send_budget_by_default() {
        assert_eq!(budgets(json!({})), [None; 5], "a local only adapter sends nothing, so it needs none");
        let opened = json!({"adapters": {"wlp2s0": {"policy": "full"}}});
        assert_eq!(budgets(opened), [None, None, Some(Budget::WIRELESS), None, None]);
        let marked = json!({"adapters": {"enp1s0": {"medium": "wireless", "policy": "full"}}});
        assert_eq!(budgets(marked)[1], Some(Budget::WIRELESS), "a wire that a person calls a radio");
    }

    #[test]
    fn a_person_sets_or_removes_a_send_budget() {
        let chosen = Budget { packets: 50, bytes: 20_000 };
        let wired = json!({"adapters": {"enp1s0": {"budget": {"packets": 50, "bytes": 20000}}}});
        assert_eq!(budgets(wired)[1], Some(chosen));
        let free = json!({"adapters": {"wlp2s0": {"policy": "full", "budget": "none"}}});
        assert_eq!(budgets(free)[2], None);
        let wrong = json!({"adapters": {"wlp2s0": {"policy": "full", "budget": {"packets": "many"}}}});
        assert_eq!(budgets(wrong.clone())[2], Some(Budget::WIRELESS), "a wrong budget leaves the default");
        assert!(read_choices(&wrong).1[0].contains("wlp2s0.budget"));
        let adapter = &apply(laptop(), &read_choices(&json!({"adapters": {"wlp2s0": {"policy": "full", "budget": {"packets": 50, "bytes": 20000}}}})).0)[2];
        assert_eq!(adapter.json()["send_budget"], json!({"packets": 50, "bytes": 20000}));
        assert_eq!(adapter.json()["send_budget_from"], "tap.json");
    }

    #[test]
    fn a_wrong_choice_leaves_the_default_and_is_told() {
        let configuration = json!({"adapters": {"wlp2s0": {"policy": "loud", "medium": 7}, "enp1s0": "full"}});
        assert_eq!(policies(configuration.clone()), policies(json!({})));
        let faults = read_choices(&configuration).1;
        assert_eq!(faults.len(), 2, "{faults:?}");
        assert!(faults.iter().any(|fault| fault.contains("wlp2s0.policy \"loud\"")), "{faults:?}");
    }

    #[test]
    fn the_warnings_name_the_adapter_and_the_way_back() {
        let file = Path::new("/home/user/tap.json");
        let adapters = laptop();
        let warnings = warnings_of(&adapters, true, file);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        for part in ["wlp2s0", "wireless", r#""adapters": {"wlp2s0": {"policy": "full"}}"#, "/home/user/tap.json"] {
            assert!(warnings[0].contains(part), "{part}: {warnings:?}");
        }
        let mut unused = laptop();
        unused[2].addresses.clear();
        assert!(warnings_of(&unused, true, file).is_empty(), "a radio that is not in use says nothing");
        let opened = apply(laptop(), &read_choices(&json!({"adapters": {"wlp2s0": {"policy": "full"}}})).0);
        assert!(warnings_of(&opened, true, file)[0].contains("fill the air"));
        assert!(warnings_of(&opened, true, file)[0].contains("1200 packets and 400000 bytes each second"), "{:?}", warnings_of(&opened, true, file));
        assert!(warnings_of(&opened, false, file).is_empty(), "a profile that sends nothing fills no air");
    }

    /// A change of tap.json is read while the Tap runs; a file that a person has half written changes nothing.
    #[test]
    fn a_change_of_the_file_is_read() {
        let _serial = profile::serial();
        let file = profile::path();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let write = |text: &str| {
            std::thread::sleep(Duration::from_millis(30)); // a new time of change
            std::fs::write(&file, text).unwrap();
        };
        let policy = || choices().get("wlp2s0").and_then(|choice| choice.policy);
        assert_eq!(policy(), None);
        write(r#"{"adapters": {"wlp2s0": {"policy": "full"}}}"#);
        assert_eq!(policy(), Some(AdapterPolicy::Full));
        write(r#"{"adapters": {"wlp2s0": "#);
        assert_eq!(policy(), Some(AdapterPolicy::Full), "half a file keeps the choice");
        write(r#"{"adapters": {"wlp2s0": {"policy": "local_only"}}}"#);
        assert_eq!(policy(), Some(AdapterPolicy::LocalOnly));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(policy(), None);
    }

    #[test]
    fn a_follower_hears_each_change_once() {
        let _serial = profile::serial();
        set_adapters_for_test(Some(laptop()));
        let (sender, receiver) = std::sync::mpsc::channel();
        follow_local_only(move |name, local_only| {
            let _ = sender.send((name.to_string(), local_only));
        });
        let heard = || receiver.try_iter().collect::<Vec<_>>();
        assert_eq!(heard(), [("wlp2s0".to_string(), true)]);
        let mut adapters = laptop();
        adapters[2].policy = AdapterPolicy::Full;
        adapters.push(NetworkAdapter::new(6, "wlan1", Medium::Wireless, &[]));
        set_adapters_for_test(Some(adapters.clone()));
        assert_eq!(heard(), [("wlp2s0".to_string(), false), ("wlan1".to_string(), true)]);
        set_adapters_for_test(Some(adapters));
        assert!(heard().is_empty(), "nothing changed");
        assert!(is_local_only(6) && !is_local_only(3));
        set_adapters_for_test(None);
    }

    #[test]
    fn this_machine_lists_its_loopback() {
        let loopback = of_this_machine().into_iter().find(|adapter| adapter.addresses.contains(&Ipv4Addr::LOCALHOST)).expect("a loopback");
        assert_eq!((loopback.medium, loopback.policy), (Medium::Loopback, AdapterPolicy::Full));
    }
}
