// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The table of what takes two presses while a show is ON AIR (XTM (Ward-Beck XTM console) issue 400).
//!
//! Why: a short list of actions is risky on air. Every page reads this one list, so that each page asks for the
//! second press for the same actions. The Tap refuses nothing: the two presses belong to the page. LOGIC and the
//! control protocols act at once, on one message (decided by the owner, 2026-12-31), so `params::set` never reads
//! the mark.
//!
//!   GET /api/two-presses   {window_milliseconds, rows: [{row, label, state_of}]}
//!
//! `state_of` says whose on-air state counts: "console" (the strictest state of all shows: what the shows share) or
//! "show" (the show that owns the strip). A parameter names its row with `Parameter::two_presses` (params.rs); its
//! JSON (JavaScript Object Notation) then has the key `two_presses`.

use crate::reply::json_reply;
use crate::{Plugin, RouteResult};
use serde_json::{json, Value};

/// The time in which the second press must come, milliseconds. The same as RECALL and DELETE of the snapshots.
pub const WINDOW_MILLISECONDS: u64 = 3000;

/// One row of the table: its name, its words and whose state counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// The name that a parameter and a page give ("solo_mode").
    pub row: &'static str,
    /// The words of the console ("SOLO MODE ON").
    pub label: &'static str,
    /// "console" or "show".
    pub state_of: &'static str,
}

/// The rows. The first five are of issue 400; the last four are the extra actions that the owner allowed (overview
/// issue 397, question 1: "only the first four"), each built by its own issue.
pub const ROWS: [Row; 9] = [
    Row { row: "tone_to_main", label: "TONE TO A MAIN", state_of: "console" },
    Row { row: "talkback_to_main", label: "TALKBACK TO A MAIN", state_of: "console" },
    Row { row: "solo_mode", label: "SOLO MODE ON", state_of: "console" },
    Row { row: "test_mode", label: "TEST MODE ON", state_of: "console" },
    Row { row: "fader_to_unity", label: "FADER UP TO UNITY", state_of: "show" },
    Row { row: "strips_to_playback", label: "STRIPS TO PLAYBACK", state_of: "show" },
    Row { row: "tally_test", label: "TALLY TEST", state_of: "console" },
    Row { row: "fade_rehearsal", label: "FADE REHEARSAL", state_of: "console" },
    Row { row: "clock_return", label: "CLOCK RETURN", state_of: "console" },
];

/// Gives the row with this name. Why: `Parameter::two_presses` and `Parameter::from_json` take only a row of the table.
pub fn row(name: &str) -> Option<&'static Row> {
    ROWS.iter().find(|candidate| candidate.row == name)
}

/// Gives the answer of GET /api/two-presses. Why: the route and its test.
pub fn table() -> Value {
    json!({
        "window_milliseconds": WINDOW_MILLISECONDS,
        "rows": ROWS.iter().map(|listed| json!({"row": listed.row, "label": listed.label, "state_of": listed.state_of})).collect::<Vec<Value>>(),
    })
}

/// The route of the table, in the contract crate beside the registry. Why: the registry plugs it in (registry.rs).
pub(crate) struct TwoPresses;

impl Plugin for TwoPresses {
    fn name(&self) -> &'static str {
        "two-presses"
    }
    fn endpoints(&self) -> Vec<crate::Endpoint> {
        crate::Endpoint::of(&[("/api/two-presses", true, false)])
    }
    fn get(&self, path: &str, _query: &str) -> Option<RouteResult> {
        (path == "/api/two-presses").then(|| Ok(json_reply(&table())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::Parameter;

    #[test]
    fn the_table_has_each_row_one_time_with_a_state() {
        let answer = table();
        assert_eq!(answer["window_milliseconds"], 3000);
        let rows = answer["rows"].as_array().unwrap();
        assert_eq!(rows.len(), ROWS.len());
        let names: std::collections::BTreeSet<&str> = rows.iter().map(|listed| listed["row"].as_str().unwrap()).collect();
        assert_eq!(names.len(), ROWS.len(), "a row is there two times");
        assert!(rows.iter().all(|listed| matches!(listed["state_of"].as_str(), Some("console" | "show"))));
        assert_eq!(row("solo_mode").unwrap().label, "SOLO MODE ON");
        assert!(row("no_such_row").is_none());
    }

    #[test]
    fn the_route_answers_and_only_its_own_path() {
        let route = TwoPresses;
        assert!(route.get("/api/two-presses", "").is_some());
        assert!(route.get("/api/params", "").is_none());
        assert!(route.post("/api/two-presses", "{}").is_none(), "the table cannot be changed");
    }

    #[test]
    fn a_parameter_carries_its_row_to_another_process_and_back() {
        let marked = Parameter::boolean("tp", "tp/solo_in_place", "TP · SOLO IN PLACE").read("/api/tp", "/solo_in_place").write("/api/tp", r#"{"solo_in_place": $v}"#).two_presses("solo_mode");
        let described = marked.json(&json!(false), 1);
        assert_eq!(described["two_presses"], "solo_mode");
        assert_eq!(Parameter::from_json(&described).unwrap().two_presses, Some("solo_mode"));
        // A parameter without the mark has the same JSON as before the mark was there.
        let plain = Parameter::boolean("tp", "tp/on", "TP · ON").read("/api/tp", "/on").write("/api/tp", r#"{"on": $v}"#);
        assert!(plain.json(&json!(false), 1).get("two_presses").is_none());
        assert_eq!(Parameter::from_json(&plain.json(&json!(false), 1)).unwrap().two_presses, None);
        // A row that the table does not have is no mark: a page could not ask for it.
        let mut unknown = described.clone();
        unknown["two_presses"] = json!("no_such_row");
        assert_eq!(Parameter::from_json(&unknown).unwrap().two_presses, None);
    }

    #[test]
    fn the_mark_does_not_stop_a_message_of_a_control_protocol() {
        // `params::set` builds the POST of a marked parameter as of any other: nothing asks for a second message.
        let marked = Parameter::boolean("tp", "tp/2/solo_in_place", "TP 2 · SOLO IN PLACE").write("/api/tp", r#"{"solo_in_place": $v}"#).two_presses("solo_mode");
        let (path, body) = marked.body(&json!(true)).unwrap();
        assert_eq!((path.as_str(), body), ("/api/tp", json!({"solo_in_place": true})));
    }
}
