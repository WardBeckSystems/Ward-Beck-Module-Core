// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The tests of the solo input: each row of the rule, both forms of the listen file, and a counter that stands still.

use super::*;

const BOTH: ActiveBuses = ActiveBuses { before_fader: true, after_fader: true };
const ONLY_AFTER: ActiveBuses = ActiveBuses { before_fader: false, after_fader: true };
const NONE: ActiveBuses = ActiveBuses { before_fader: false, after_fader: false };

fn armed(programs: &[&str]) -> ArmedPrograms {
    ArmedPrograms { counter: 1, programs: programs.iter().map(|program| program.to_string()).collect() }
}

fn request(bus: Option<ListenBus>, dim: bool, mute: bool) -> SoloRequest {
    SoloRequest { bus, dim, mute, program: "p1".into() }
}

#[test]
fn off_never_changes() {
    for active in [BOTH, ONLY_AFTER, NONE] {
        let now = solo_now(SoloAssign::Off, active, Some(&request(Some(ListenBus::BeforeFader), true, true)), &armed(&["p1"]));
        assert_eq!(now, SoloNow { bus: None, by: SoloBy::Off, dim: false, mute: false }, "{active:?}");
    }
}

#[test]
fn direct_plays_the_first_active_bus_and_hears_no_request() {
    let asked = request(Some(ListenBus::AfterFader), true, true);
    assert_eq!(solo_now(SoloAssign::Direct, BOTH, Some(&asked), &armed(&["p1"])), SoloNow { bus: Some(ListenBus::BeforeFader), by: SoloBy::Direct, dim: false, mute: false });
    assert_eq!(solo_now(SoloAssign::Direct, ONLY_AFTER, None, &armed(&[])).bus, Some(ListenBus::AfterFader));
    assert_eq!(solo_now(SoloAssign::Direct, NONE, None, &armed(&[])).bus, None);
}

#[test]
fn logic_plays_the_asked_bus_only_while_its_trigger_is_on() {
    let programs = armed(&["p1"]);
    let after = request(Some(ListenBus::AfterFader), false, false);
    assert_eq!(solo_now(SoloAssign::Logic, BOTH, Some(&after), &programs), SoloNow { bus: Some(ListenBus::AfterFader), by: SoloBy::Logic, dim: false, mute: false });
    let before = request(Some(ListenBus::BeforeFader), false, false);
    assert_eq!(solo_now(SoloAssign::Logic, ONLY_AFTER, Some(&before), &programs).bus, None, "the asked bus has no key in");
    assert_eq!(solo_now(SoloAssign::Logic, BOTH, Some(&request(None, false, false)), &programs), SoloNow { bus: None, by: SoloBy::Logic, dim: false, mute: false });
}

#[test]
fn dim_and_mute_of_a_request_count_only_while_a_trigger_is_on() {
    let programs = armed(&["p1"]);
    let asked = request(None, true, true);
    let during = solo_now(SoloAssign::Logic, ONLY_AFTER, Some(&asked), &programs);
    assert!(during.dim && during.mute && during.bus.is_none());
    let after = solo_now(SoloAssign::Logic, NONE, Some(&asked), &programs);
    assert!(!after.dim && !after.mute, "the trigger let go: only the operator's own DIM and MUTE are left");
}

#[test]
fn logic_without_an_armed_request_acts_as_direct_and_says_fallback() {
    let asked = request(None, true, true);
    for (request, programs) in [(None, armed(&["p1"])), (Some(&asked), armed(&[])), (Some(&asked), armed(&["p2"]))] {
        let now = solo_now(SoloAssign::Logic, BOTH, request, &programs);
        assert_eq!(now, SoloNow { bus: Some(ListenBus::BeforeFader), by: SoloBy::Fallback, dim: false, mute: false });
    }
}

#[test]
fn the_listen_file_reads_in_both_forms() {
    assert_eq!(ActiveBuses::parse(""), NONE);
    assert_eq!(ActiveBuses::parse("wbs-faders-afl"), ONLY_AFTER, "one line with no line end, as an older console wrote it");
    assert_eq!(ActiveBuses::parse("wbs-faders-pfl\nwbs-faders-afl\n"), BOTH);
    assert_eq!(ActiveBuses::parse("wbs-faders-master\n../other\n"), NONE, "only a listen bus is named");
    for active in [BOTH, ONLY_AFTER, NONE] {
        assert_eq!(ActiveBuses::parse(&active.text()), active);
    }
    assert_eq!(BOTH.text().lines().next(), Some("wbs-faders-pfl"), "PFL is first");
}

#[test]
fn the_names_go_both_ways() {
    for bus in ListenBus::ALL {
        assert_eq!((ListenBus::from_name(bus.name()), ListenBus::from_flow(bus.flow())), (Some(bus), Some(bus)));
    }
    for assign in SoloAssign::ALL {
        assert_eq!(SoloAssign::from_name(assign.name()), Some(assign));
    }
    assert_eq!((SoloAssign::from_name("on"), ListenBus::from_name("solo")), (None, None));
}

#[test]
fn the_armed_file_reads_back_and_an_identifier_is_one_line() {
    let programs = ArmedPrograms { counter: 7, programs: vec!["p1".into(), "two\nlines".into()] };
    let read = ArmedPrograms::parse(&programs.text()).unwrap();
    assert_eq!((read.counter, read.programs.len()), (7, 2));
    assert!(read.has("p1") && read.has("two lines") && !read.has("lines"));
    assert_eq!(ArmedPrograms::parse("not a counter\np1\n"), None);
    assert_eq!(ArmedPrograms::parse(""), None);
}

#[test]
fn a_counter_that_stands_still_arms_no_program() {
    let folder = std::env::temp_dir().join(format!("wbs-solo-watch-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    assert!(write_control(&folder, LISTEN_FILE, &ONLY_AFTER.text()).unwrap());
    assert!(!write_control(&folder, LISTEN_FILE, &ONLY_AFTER.text()).unwrap(), "the same text is not written again");
    write_control(&folder, ARMED_FILE, &ArmedPrograms { counter: 1, programs: vec!["p1".into()] }.text()).unwrap();
    let asked = request(None, false, false);
    let mut watch = SoloWatch::new(&folder);
    let start = Instant::now();
    watch.look_at(start);
    assert_eq!(watch.active(), ONLY_AFTER);
    assert_eq!(watch.now(SoloAssign::Logic, Some(&asked)).by, SoloBy::Logic);
    // The counter moves: the program stays ARMED long after the first read.
    write_control(&folder, ARMED_FILE, &ArmedPrograms { counter: 2, programs: vec!["p1".into()] }.text()).unwrap();
    watch.look_at(start + Duration::from_secs(2));
    watch.look_at(start + Duration::from_secs(4));
    assert_eq!(watch.now(SoloAssign::Logic, Some(&asked)).by, SoloBy::Logic, "2 s after the counter moved");
    // The counter stands still: LOGIC died with its file left behind.
    watch.look_at(start + Duration::from_secs(6));
    let now = watch.now(SoloAssign::Logic, Some(&asked));
    assert_eq!((now.by, now.bus), (SoloBy::Fallback, Some(ListenBus::AfterFader)), "the solo is heard, as DIRECT");
    // No file at all: the same.
    std::fs::remove_file(folder.join(ARMED_FILE)).unwrap();
    watch.look_at(start + Duration::from_secs(7));
    assert_eq!(watch.now(SoloAssign::Logic, Some(&asked)).by, SoloBy::Fallback);
    std::fs::remove_dir_all(&folder).unwrap();
}
