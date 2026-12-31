// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! A fault for the status line of the console, and the report of a source of faults (XTM (Ward-Beck XTM console)
//! issue 421).
//!
//! Why: a plugin that knows of faults (the receipts of the tallies, XTM issue 451) tells the health list of them, and
//! must not depend on the plugin that keeps the list. `report` posts to `/api/health/report` through the registry,
//! so it works in one process and across processes. While no plugin owns that route, `report` gives false and
//! nothing else happens.
//!
//! The body: `{"source", "holds_seconds", "faults": [{"key", "level", "condition", "function", "where", "what",
//! "view"}]}`. A report replaces the list of its source. A source that does not report again within the hold loses
//! its faults.

use serde_json::{json, Value};
use std::time::Duration;

/// The route that takes a report.
pub const REPORT_PATH: &str = "/api/health/report";

/// How bad a fault is. The order is the order of the status line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Well,
    Information,
    Warning,
    Error,
}

impl Level {
    /// Gives the word of the level in the body: "well", "information", "warning" or "error".
    pub fn name(self) -> &'static str {
        match self {
            Level::Well => "well",
            Level::Information => "information",
            Level::Warning => "warning",
            Level::Error => "error",
        }
    }
    /// Gives the level of a word of the body. None for another word.
    pub fn from_name(name: &str) -> Option<Level> {
        [Level::Well, Level::Information, Level::Warning, Level::Error].into_iter().find(|level| level.name() == name)
    }
}

/// The kind of a fault, for its look: something is wrong, or something is not there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    Error,
    Offline,
}

impl Condition {
    /// Gives the word of the condition in the body: "error" or "offline".
    pub fn name(self) -> &'static str {
        match self {
            Condition::Error => "error",
            Condition::Offline => "offline",
        }
    }
    /// Gives the condition of a word of the body. None for another word.
    pub fn from_name(name: &str) -> Option<Condition> {
        [Condition::Error, Condition::Offline].into_iter().find(|condition| condition.name() == name)
    }
}

/// One fault of a source.
#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    /// Its key, one for the whole Tap ("receipts/lamp-2"). The same fault keeps its key.
    pub key: String,
    pub level: Level,
    pub condition: Condition,
    /// What does not work, in a word or two ("TALLY").
    pub function: String,
    /// Where ("DOOR"). In the body its key is `where`.
    pub place: String,
    /// What is wrong, as a short sentence ("NOT RECEIVED").
    pub what: String,
    /// The view of the console that shows it ("tally"). Empty: none.
    pub view: String,
}

impl Fault {
    /// Gives the fault as JSON (JavaScript Object Notation), as the body has it.
    pub fn json(&self) -> Value {
        json!({"key": self.key, "level": self.level.name(), "condition": self.condition.name(), "function": self.function, "where": self.place, "what": self.what, "view": self.view})
    }
    /// Makes a fault from its JSON. None without a key or with a level that is not known.
    pub fn from_json(json: &Value) -> Option<Fault> {
        let text_of = |key: &str| json[key].as_str().unwrap_or("").to_string();
        Some(Fault {
            key: json["key"].as_str().filter(|key| !key.is_empty())?.to_string(),
            level: json["level"].as_str().and_then(Level::from_name)?,
            condition: json["condition"].as_str().and_then(Condition::from_name).unwrap_or(Condition::Error),
            function: text_of("function"),
            place: text_of("where"),
            what: text_of("what"),
            view: text_of("view"),
        })
    }
}

/// Gives the body of a report: the faults of `source` now, good for `holds`.
pub fn body(source: &str, holds: Duration, faults: &[Fault]) -> Value {
    json!({"source": source, "holds_seconds": holds.as_secs_f64(), "faults": faults.iter().map(Fault::json).collect::<Vec<_>>()})
}

/// Reads a body of a report: (source, hold, faults). None without a source. A fault that does not read is left out.
/// Why: the plugin that keeps the list reads what `report` sent.
pub fn read(body: &Value) -> Option<(String, Duration, Vec<Fault>)> {
    let source = body["source"].as_str().filter(|source| !source.is_empty())?.to_string();
    let holds = Duration::try_from_secs_f64(body["holds_seconds"].as_f64().unwrap_or(10.0)).unwrap_or(Duration::from_secs(10));
    let faults = body["faults"].as_array().map(|faults| faults.iter().filter_map(Fault::from_json).collect()).unwrap_or_default();
    Some((source, holds, faults))
}

/// Reports the faults of `source` now (an empty list: all is well). It replaces the last report of the source. The
/// source must report again within `holds`. Gives true when a plugin took the report.
pub fn report(source: &str, holds: Duration, faults: &[Fault]) -> bool {
    matches!(crate::route_post(REPORT_PATH, &body(source, holds, faults).to_string()), Some(Ok(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_reads_back() {
        let fault = Fault { key: "receipts/lamp-2".into(), level: Level::Warning, condition: Condition::Offline, function: "TALLY".into(), place: "DOOR".into(), what: "NOT RECEIVED".into(), view: "tally".into() };
        let sent = body("receipts", Duration::from_secs(10), std::slice::from_ref(&fault));
        assert_eq!(sent["faults"][0]["where"], "DOOR");
        assert_eq!((&sent["source"], &sent["holds_seconds"], &sent["faults"][0]["level"], &sent["faults"][0]["condition"]), (&json!("receipts"), &json!(10.0), &json!("warning"), &json!("offline")));
        assert_eq!(read(&sent), Some(("receipts".to_string(), Duration::from_secs(10), vec![fault])));
        assert_eq!(read(&json!({"faults": []})), None, "no source");
        assert_eq!(read(&json!({"source": "disk", "faults": [{"key": "", "level": "error"}, {"key": "disk/full", "level": "worst"}]})).map(|(_, _, faults)| faults.len()), Some(0));
        assert!(Level::Well < Level::Information && Level::Information < Level::Warning && Level::Warning < Level::Error);
    }

    #[test]
    fn a_report_that_nobody_takes_gives_false() {
        assert!(!report("health-test-nobody", Duration::from_secs(1), &[]));
    }
}
