// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The input states: for each input that the Tap knows, what is connected, whether signal is present and at what level.
//! They are read-only parameters, so that every control protocol serves them (XTM (Ward-Beck XTM console) issue 260).
//!
//! Why: the owner (2026-12-29): every module lists signal connection, signal present and level, and each input's null or
//! active state is itself a parameter; (2026-12-30) protocol modules report their own inputs, and page views report the
//! source that they picked.
//!
//! Nothing is made up. An input is one of these:
//!
//! - a flow or port that a device of a plugin reads (`Device::reads`); its level is that of the signal map
//!   (GET /api/graph), else it is only `connected`, with no level;
//! - an input place of a device that nothing is connected to (`input_places` in `Device::extra`, the count of the
//!   places that the device has): it reads `null`, so that an input is listed before a person connects it;
//! - the controllers connected to a device (`controllers`, `consumers`, `clients`, `sessions` or `subscribers` in
//!   `Device::extra`);
//! - the source that a page view picked and measures (POST /api/inputs); it is `null` when no page reports.
//!
//! The list only grows (as the parameter registry does): an input that goes away reads `null`.
//!
//! An input of a module belongs to that module. An input of a control protocol or of a page view belongs to the module
//! `inputs`, because the protocols do not serve each other's parameters (crate::PROTOCOLS).
//!
//!   GET  /api/inputs                        {plugin: {input: {source, state, level_db}}}
//!   POST /api/inputs {view, source, state, level_db}   the report of a page view, held for 10 seconds

use crate::params::{self, Parameter};
use crate::{json_reply, Device, Endpoint, Plugin, RouteResult};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The owner of the inputs that are no module's own.
const SHARED: &str = "inputs";
/// The views of the page that measure a source of their own (their names in the page's footer keys), and the first
/// meter of each of the first four meter bridges of the builder (XTM issue 454). A bridge has no plugin: as the
/// views, the page reports what its meter reads. With no report a bridge reads `null`; nothing is made up.
pub const VIEWS: [&str; 7] = ["loudness", "analyzer", "data", "bridge-1", "bridge-2", "bridge-3", "bridge-4"];
/// What an input can be. `null`: nothing is connected.
const STATES: [&str; 4] = ["null", "connected", "silent", "active"];
/// A peak above this, in decibels of full scale, is signal.
const PRESENT: f64 = -60.0;
/// The most reads of one device that are listed.
const MOST_READS: usize = 16;
/// The key of `Device::extra` that holds the count of the input places of a device, connected or not.
pub const INPUT_PLACES: &str = "input_places";
/// The keys of `Device::extra` that hold the count of the controllers connected to a device.
const CONTROLLER_COUNTS: [&str; 5] = ["controllers", "consumers", "clients", "sessions", "subscribers"];
/// How long a page's report holds.
const REPORT_HOLDS: Duration = Duration::from_secs(10);
/// How often the plugins are asked for their devices.
const SYNCHRONIZE_EVERY: Duration = Duration::from_secs(10);

/// What is behind one input now.
#[derive(Debug, Clone, PartialEq)]
enum Connection {
    /// Nothing is connected.
    Nothing,
    /// A flow or a port, by its identifier.
    Read(String),
    /// This many controllers.
    Controllers(u64),
}

/// A page view's report.
#[derive(Debug, Clone)]
struct Report {
    source: String,
    state: &'static str,
    level: Option<f64>,
    at: Instant,
}

#[derive(Default)]
struct Held {
    /// (plugin, input) → what is behind it
    inputs: BTreeMap<(&'static str, String), Connection>,
    reports: BTreeMap<&'static str, Report>,
    synchronized: Option<Instant>,
}

fn held() -> MutexGuard<'static, Held> {
    static HELD: Mutex<Held> = Mutex::new(Held { inputs: BTreeMap::new(), reports: BTreeMap::new(), synchronized: None });
    HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A device identifier as one part of a parameter path.
fn part(identifier: &str) -> String {
    identifier.chars().map(|character| if character.is_ascii_alphanumeric() || character == '-' { character.to_ascii_lowercase() } else { '_' }).collect()
}

/// The inputs of one device: the flows or ports that it reads, and the controllers connected to it.
///
/// The parts of a path are never digits only, so that a protocol keeps the inputs together with their module.
fn inputs_of(device: &Device) -> Vec<(String, Connection)> {
    let identifier = part(&device.id);
    // the places that the device says it has, and at least one for each flow that it reads
    let places = device.extra.get(INPUT_PLACES).and_then(Value::as_u64).map_or(0, |count| count as usize).max(device.reads.len()).min(MOST_READS);
    let mut found: Vec<(String, Connection)> = (0..places)
        .map(|place| (format!("{identifier}-read-{}", place + 1), device.reads.get(place).map_or(Connection::Nothing, |read| Connection::Read(read.clone()))))
        .collect();
    if let Some(count) = CONTROLLER_COUNTS.iter().find_map(|key| device.extra.get(key).and_then(Value::as_u64)) {
        found.push((format!("{identifier}-controllers"), if count == 0 { Connection::Nothing } else { Connection::Controllers(count) }));
    }
    found
}

/// The three parameters of one input.
fn parameters(module: &'static str, path: &str, pointer: &str, label: &str) -> Vec<Parameter> {
    let read = |parameter: Parameter, key: &str| parameter.read("/api/inputs", format!("{pointer}/{key}"));
    vec![
        read(Parameter::text(module, format!("{path}/source"), format!("{label} · SOURCE")), "source"),
        read(Parameter::options(module, format!("{path}/state"), format!("{label} · STATE"), &STATES), "state"),
        read(Parameter::number(module, format!("{path}/level_db"), format!("{label} · LEVEL"), -120.0, 24.0, "dB", 1.0), "level_db"),
    ]
}

/// Holds what the plugins' devices read now, and gives the parameters of the inputs not seen before. An input that
/// is no longer read is held as connected to nothing.
fn take(held: &mut Held, found: Vec<(&'static str, Vec<Device>)>) -> Vec<Parameter> {
    held.inputs.values_mut().for_each(|connection| *connection = Connection::Nothing);
    let mut new = Vec::new();
    for (plugin, devices) in found {
        let module = if crate::is_protocol(plugin) || !crate::device_served(plugin) { SHARED } else { plugin };
        for device in devices {
            for (input, connection) in inputs_of(&device) {
                let path = format!("inputs/{}/{input}", part(plugin));
                if held.inputs.insert((plugin, input.clone()), connection).is_none() {
                    new.extend(parameters(module, &path, &format!("/{plugin}/{input}"), &format!("{} INPUT", device.label)));
                }
            }
        }
    }
    new
}

/// Declares the inputs that are new, at most each 10 seconds. Why: the registry's reader calls it, in the process that
/// holds the registry, where the devices of the other processes' plugins are listed too.
pub(crate) fn synchronize() {
    let at = Instant::now();
    if held().synchronized.is_some_and(|last| at.duration_since(last) < SYNCHRONIZE_EVERY) {
        return;
    }
    // the plugins are asked with no lock held
    let found: Vec<(&'static str, Vec<Device>)> = crate::plugins().into_iter().map(|plugin| (plugin.name(), plugin.devices())).collect();
    let new = {
        let mut held = held();
        held.synchronized = Some(at);
        take(&mut held, found)
    };
    params::declare(new);
}

fn state_of(source: Value, state: &str, level: Option<f64>) -> Value {
    json!({"source": source, "state": state, "level_db": level.map(f64::round)})
}

/// One input as the answer gives it. `nodes` are those of the signal map.
fn described(connection: &Connection, nodes: &[Value]) -> Value {
    match connection {
        Connection::Nothing => state_of(Value::Null, "null", None),
        Connection::Controllers(count) => state_of(json!(format!("{count} connected")), "connected", None),
        Connection::Read(read) => {
            let Some(node) = nodes.iter().find(|node| node["id"].as_str() == Some(read)) else { return state_of(json!(read), "connected", None) };
            let source = json!(node["label"].as_str().unwrap_or(read));
            match node["peak_db"].as_f64() {
                Some(peak) if peak > PRESENT => state_of(source, "active", Some(peak)),
                Some(_) => state_of(source, "silent", None),
                None => state_of(source, "connected", None),
            }
        }
    }
}

/// The answer of GET /api/inputs, at the time `at`.
fn answer(held: &Held, nodes: &[Value], at: Instant) -> Value {
    let mut plugins: BTreeMap<&str, Map<String, Value>> = BTreeMap::new();
    for ((plugin, input), connection) in &held.inputs {
        plugins.entry(plugin).or_default().insert(input.clone(), described(connection, nodes));
    }
    let views = plugins.entry("views").or_default();
    for view in VIEWS {
        let report = held.reports.get(view).filter(|report| at.duration_since(report.at) < REPORT_HOLDS);
        let described = match report {
            Some(report) if report.state != "null" => state_of(json!(report.source), report.state, report.level),
            _ => state_of(Value::Null, "null", None),
        };
        views.insert(view.to_string(), described);
    }
    json!(plugins)
}

/// The nodes of the signal map, read at most each second.
fn nodes() -> Vec<Value> {
    static NODES: Mutex<Option<(Instant, Vec<Value>)>> = Mutex::new(None);
    let mut cache = NODES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((at, nodes)) = cache.as_ref() {
        if at.elapsed() < Duration::from_secs(1) {
            return nodes.clone();
        }
    }
    let reply = crate::route_get("/api/graph", "").and_then(|result| params::reply_value(&result));
    let nodes = reply.and_then(|map| map["nodes"].as_array().cloned()).unwrap_or_default();
    *cache = Some((Instant::now(), nodes.clone()));
    nodes
}

/// Holds the report of a page view.
fn report(body: &str, at: Instant) -> Result<(), String> {
    let request: Value = serde_json::from_str(body).map_err(|error| error.to_string())?;
    let view = VIEWS.iter().find(|view| request["view"].as_str() == Some(view)).ok_or_else(|| format!("view is one of {}", VIEWS.join(", ")))?;
    let state = STATES.iter().find(|state| request["state"].as_str() == Some(state)).ok_or_else(|| format!("state is one of {}", STATES.join(", ")))?;
    let source: String = request["source"].as_str().unwrap_or("").chars().filter(|character| !character.is_control()).take(80).collect();
    let level = request["level_db"].as_f64().filter(|level| level.is_finite() && *state == "active").map(|level| level.clamp(-120.0, 24.0));
    held().reports.insert(view, Report { source, state, level, at });
    Ok(())
}

/// The route of the input states, and the declaration of the views' inputs.
/// Why: as the parameter registry, it is in the contract crate, so it plugs itself in.
pub(crate) struct InputService;

impl Plugin for InputService {
    fn name(&self) -> &'static str {
        SHARED
    }
    fn start(&self) {
        params::declare(VIEWS.iter().flat_map(|view| parameters(SHARED, &format!("inputs/views/{view}"), &format!("/views/{view}"), &format!("{} PAGE INPUT", view.to_uppercase()))).collect());
    }
    fn endpoints(&self) -> Vec<Endpoint> {
        // only the read: a controller must not report for a page
        Endpoint::of(&[("/api/inputs", true, false)])
    }
    fn get(&self, path: &str, _query: &str) -> Option<RouteResult> {
        (path == "/api/inputs").then(|| {
            let nodes = if held().inputs.values().any(|connection| matches!(connection, Connection::Read(_))) { nodes() } else { Vec::new() };
            Ok(json_reply(&answer(&held(), &nodes, Instant::now())))
        })
    }
    fn post(&self, path: &str, body: &str) -> Option<RouteResult> {
        (path == "/api/inputs").then(|| {
            report(body, Instant::now())?;
            Ok(json_reply(&json!({"held": true})))
        })
    }
    fn quiet_post(&self, path: &str, _body: &str) -> bool {
        path == "/api/inputs"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(reads: &[&str], extra: Value) -> Device {
        Device { id: "RX 1".into(), label: "RX 1".into(), reads: reads.iter().map(|read| read.to_string()).collect(), extra, ..Default::default() }
    }

    #[test]
    fn a_read_and_the_controllers_of_a_device_are_inputs_of_its_module_or_of_the_shared_one() {
        let mut held = Held::default();
        let declared = take(&mut held, vec![("receivers", vec![device(&["flow-a"], Value::Null)]), ("ember", vec![device(&[], json!({"consumers": 0}))])]);
        let paths: Vec<(&str, &str)> = declared.iter().map(|parameter| (parameter.module, parameter.path.as_str())).collect();
        assert_eq!(paths[0], ("receivers", "inputs/receivers/rx_1-read-1/source"));
        assert_eq!(paths[5], (SHARED, "inputs/ember/rx_1-controllers/level_db"));
        assert!(declared.iter().all(|parameter| parameter.set.is_none()));
        // the same devices again declare nothing
        assert!(take(&mut held, vec![("receivers", vec![device(&["flow-a"], Value::Null)])]).is_empty());
    }

    #[test]
    fn an_input_place_with_nothing_connected_is_listed_and_reads_null() {
        let mut held = Held::default();
        let declared = take(&mut held, vec![("matrix", vec![device(&[], json!({"input_places": 1}))]), ("is07", vec![device(&[], json!({"subscribers": 2}))])]);
        assert_eq!(declared[0].path, "inputs/matrix/rx_1-read-1/source");
        assert_eq!(declared.len(), 6);
        let answer = answer(&held, &[], Instant::now());
        assert_eq!(answer["matrix"]["rx_1-read-1"], json!({"source": null, "state": "null", "level_db": null}));
        assert_eq!(answer["is07"]["rx_1-controllers"]["source"], "2 connected");
        // the same place, now connected: nothing new is declared, and it reads the flow
        assert!(take(&mut held, vec![("matrix", vec![device(&["flow-a"], json!({"input_places": 1}))])]).is_empty());
        assert_eq!(held.inputs[&("matrix", "rx_1-read-1".to_string())], Connection::Read("flow-a".into()));
        // a device never has fewer places than the flows that it reads
        assert_eq!(inputs_of(&device(&["flow-a", "flow-b"], json!({"input_places": 1}))).len(), 2);
    }

    #[test]
    fn a_level_is_given_only_where_signal_is_measured() {
        let nodes = [json!({"id": "loud", "label": "LOUD", "peak_db": -12.4}), json!({"id": "quiet", "label": "QUIET", "peak_db": -120.0})];
        let read = |identifier: &str| described(&Connection::Read(identifier.into()), &nodes);
        assert_eq!(read("loud"), json!({"source": "LOUD", "state": "active", "level_db": -12.0}));
        assert_eq!(read("quiet"), json!({"source": "QUIET", "state": "silent", "level_db": null}));
        assert_eq!(read("elsewhere"), json!({"source": "elsewhere", "state": "connected", "level_db": null}));
        assert_eq!(described(&Connection::Nothing, &nodes), json!({"source": null, "state": "null", "level_db": null}));
    }

    #[test]
    fn an_input_that_left_reads_null() {
        let mut held = Held::default();
        take(&mut held, vec![("receivers", vec![device(&["flow-a"], Value::Null)])]);
        take(&mut held, Vec::new());
        assert_eq!(answer(&held, &[], Instant::now())["receivers"]["rx_1-read-1"]["state"], "null");
    }

    #[test]
    fn the_registry_reads_the_inputs_of_the_views() {
        InputService.start();
        params::refresh(None);
        assert_eq!(params::value("inputs/views/data/state"), json!("null"));
        assert_eq!(params::value("inputs/views/data/level_db"), Value::Null);
    }

    #[test]
    fn a_meter_bridge_reads_null_with_no_report_and_its_report_runs_out() {
        let at = Instant::now();
        for bridge in ["bridge-1", "bridge-2", "bridge-3", "bridge-4"] {
            assert_eq!(answer(&Held::default(), &[], at)["views"][bridge], json!({"source": null, "state": "null", "level_db": null}));
        }
        report(r#"{"view": "bridge-2", "source": "PROGRAM", "state": "active", "level_db": -18.04}"#, at).unwrap();
        assert!(report(r#"{"view": "bridge-5", "state": "active"}"#, at).is_err());
        assert_eq!(answer(&held(), &[], at)["views"]["bridge-2"], json!({"source": "PROGRAM", "state": "active", "level_db": -18.0}));
        assert_eq!(answer(&held(), &[], at)["views"]["bridge-1"]["state"], "null");
        assert_eq!(answer(&held(), &[], at + REPORT_HOLDS)["views"]["bridge-2"]["state"], "null");
    }

    #[test]
    fn a_page_view_reports_its_source_and_the_report_runs_out() {
        let at = Instant::now();
        report(r#"{"view": "loudness", "source": "TAB", "state": "active", "level_db": -20.2}"#, at).unwrap();
        assert!(report(r#"{"view": "faders", "state": "active"}"#, at).is_err());
        assert!(report(r#"{"view": "data", "state": "loud"}"#, at).is_err());
        assert_eq!(answer(&held(), &[], at)["views"]["loudness"], json!({"source": "TAB", "state": "active", "level_db": -20.0}));
        assert_eq!(answer(&held(), &[], at + REPORT_HOLDS)["views"]["loudness"]["state"], "null");
    }
}
