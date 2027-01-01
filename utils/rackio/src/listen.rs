// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The solo input of a monitor module: the names of the two listen buses of a console, the two small files that carry
//! their control beside the audio, and the one rule that says what a monitor module plays now (XTM (Ward-Beck XTM
//! console) issue 452).
//!
//! A solo input is two things together: the sound of a bus, and a control signal that says "this bus is active".
//!
//! - The console writes `LISTEN_FILE`: one line for each listen bus that has a key in, PFL (pre-fader listen) before
//!   AFL (after-fader listen). An empty file: no key is in.
//! - LOGIC writes `ARMED_FILE`: a counter that it moves each second, then the identifier of each ARMED program, one on
//!   each line. A monitor module believes a request of a program only while that program is in the file and the
//!   counter still moves.
//! - `solo_now` is the rule. Each monitor module (the M475A, the M495 loudspeaker zone) asks it, so they all agree.
//!
//! Both files are in the folder of the MXL (Media eXchange Layer) rings, which every process of the Tap has: the
//! console, LOGIC and the monitor are separate processes when the Tap runs split.
//!
//! Why here: the console (crate wbs-faders), the monitor modules and LOGIC must not depend on each other
//! (DOCUMENTATION.md section 4).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The file that names each listen bus that has a key in. The console writes it.
pub const LISTEN_FILE: &str = "wbs-console-listen";
/// The file that names the ARMED programs of LOGIC. LOGIC writes it.
pub const ARMED_FILE: &str = "wbs-logic-armed";
/// LOGIC writes `ARMED_FILE` again at least this often.
pub const ARMED_EVERY: Duration = Duration::from_secs(1);
/// A counter in `ARMED_FILE` that stood still for this long: LOGIC does not run, and no program counts as ARMED.
pub const ARMED_STILL_FOR: Duration = Duration::from_secs(3);

/// One of the two listen buses of a console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListenBus {
    /// PFL (pre-fader listen).
    BeforeFader,
    /// AFL (after-fader listen). SOLO is on this bus while the console is not in the solo in place mode.
    AfterFader,
}

impl ListenBus {
    /// Both buses. PFL is first: it wins when both are active.
    pub const ALL: [ListenBus; 2] = [ListenBus::BeforeFader, ListenBus::AfterFader];

    /// Gives the flow that carries the sound of the bus.
    pub fn flow(self) -> &'static str {
        match self {
            ListenBus::BeforeFader => "wbs-faders-pfl",
            ListenBus::AfterFader => "wbs-faders-afl",
        }
    }

    /// Gives the word for the bus on the wire: "pfl" or "afl".
    pub fn name(self) -> &'static str {
        match self {
            ListenBus::BeforeFader => "pfl",
            ListenBus::AfterFader => "afl",
        }
    }

    /// Gives the bus of a word on the wire, or None.
    pub fn from_name(name: &str) -> Option<ListenBus> {
        ListenBus::ALL.into_iter().find(|bus| bus.name() == name)
    }

    /// Gives the bus that a flow carries, or None.
    pub fn from_flow(flow: &str) -> Option<ListenBus> {
        ListenBus::ALL.into_iter().find(|bus| bus.flow() == flow)
    }
}

/// The triggers of the two buses: which of them has a key in now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActiveBuses {
    /// A PFL key is in.
    pub before_fader: bool,
    /// An AFL key is in, or a SOLO key while SOLO only feeds the monitor.
    pub after_fader: bool,
}

impl ActiveBuses {
    /// Tells if the trigger of `bus` is on.
    pub fn has(self, bus: ListenBus) -> bool {
        match bus {
            ListenBus::BeforeFader => self.before_fader,
            ListenBus::AfterFader => self.after_fader,
        }
    }

    /// Tells if either trigger is on.
    pub fn any(self) -> bool {
        self.before_fader || self.after_fader
    }

    /// Gives the bus that a module plays when it follows by itself: PFL, else AFL, else none.
    pub fn first(self) -> Option<ListenBus> {
        ListenBus::ALL.into_iter().find(|bus| self.has(*bus))
    }

    /// Gives the text of `LISTEN_FILE`: the flow of each active bus on its own line, PFL first.
    pub fn text(self) -> String {
        ListenBus::ALL.into_iter().filter(|bus| self.has(*bus)).map(|bus| format!("{}\n", bus.flow())).collect()
    }

    /// Reads the text of `LISTEN_FILE`. A line that names no listen bus is ignored. A file of one line, as an older
    /// console wrote it, reads the same.
    pub fn parse(text: &str) -> ActiveBuses {
        let named = |bus: ListenBus| text.lines().any(|line| line.trim() == bus.flow());
        ActiveBuses { before_fader: named(ListenBus::BeforeFader), after_fader: named(ListenBus::AfterFader) }
    }
}

/// SOLO ASSIGN of a monitor module: does it obey the solo inputs, and who decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoloAssign {
    /// The module never changes for a solo.
    Off,
    /// The module follows the triggers by itself: PFL, else AFL.
    Direct,
    /// The module waits for the request of an ARMED program of LOGIC. With no such request it acts as `Direct`.
    Logic,
}

impl SoloAssign {
    /// The three places of the key, in its order.
    pub const ALL: [SoloAssign; 3] = [SoloAssign::Off, SoloAssign::Direct, SoloAssign::Logic];

    /// Gives the word on the wire and in the saved file.
    pub fn name(self) -> &'static str {
        match self {
            SoloAssign::Off => "off",
            SoloAssign::Direct => "direct",
            SoloAssign::Logic => "logic",
        }
    }

    /// Gives the place of a word, or None.
    pub fn from_name(name: &str) -> Option<SoloAssign> {
        SoloAssign::ALL.into_iter().find(|assign| assign.name() == name)
    }
}

/// One whole request of a LOGIC program to a monitor module. It is kept in memory only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SoloRequest {
    /// The bus to play, or None: the program asks for the module's own source.
    pub bus: Option<ListenBus>,
    /// Dim the module while a solo is active.
    pub dim: bool,
    /// Mute the module while a solo is active.
    pub mute: bool,
    /// The identifier of the program that asked.
    pub program: String,
}

/// Who decided what the module plays now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoloBy {
    /// SOLO ASSIGN is off.
    Off,
    /// The module followed the triggers by itself.
    Direct,
    /// The request of an ARMED program.
    Logic,
    /// SOLO ASSIGN is LOGIC, but no ARMED program asked: the module acts as DIRECT.
    Fallback,
}

impl SoloBy {
    /// Gives the word on the wire.
    pub fn name(self) -> &'static str {
        match self {
            SoloBy::Off => "off",
            SoloBy::Direct => "direct",
            SoloBy::Logic => "logic",
            SoloBy::Fallback => "fallback",
        }
    }
}

/// What a monitor module does for the solo inputs now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoloNow {
    /// The bus to play in front of the module's own source, or None.
    pub bus: Option<ListenBus>,
    /// Who decided.
    pub by: SoloBy,
    /// The program asks for DIM. It is joined with the operator's own DIM: either is enough.
    pub dim: bool,
    /// The program asks for MUTE. It is joined with the operator's own MUTE: either is enough.
    pub mute: bool,
}

/// The ARMED programs of LOGIC, as `ARMED_FILE` names them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArmedPrograms {
    /// The counter that LOGIC moves with each write.
    pub counter: u64,
    /// The identifier of each ARMED program.
    pub programs: Vec<String>,
}

impl ArmedPrograms {
    /// Tells if `program` is ARMED.
    pub fn has(&self, program: &str) -> bool {
        self.programs.iter().any(|armed| armed == program)
    }

    /// Gives the text of `ARMED_FILE`: the counter, then one identifier on each line. An identifier is one line: line
    /// breaks in it become spaces.
    pub fn text(&self) -> String {
        let mut text = format!("{}\n", self.counter);
        for program in &self.programs {
            text.push_str(&one_line(program));
            text.push('\n');
        }
        text
    }

    /// Reads the text of `ARMED_FILE`, or None when the first line is not a counter.
    pub fn parse(text: &str) -> Option<ArmedPrograms> {
        let mut lines = text.lines();
        let counter = lines.next()?.trim().parse().ok()?;
        Some(ArmedPrograms { counter, programs: lines.filter(|line| !line.is_empty()).map(str::to_string).collect() })
    }
}

/// Gives `text` as one line. Why: an identifier with a line break must not read as two programs.
pub fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

/// Gives what a monitor module does for the solo inputs now.
///
/// | SOLO ASSIGN | Result |
/// |---|---|
/// | OFF | Never changes |
/// | DIRECT | PFL, else AFL |
/// | LOGIC, request of an ARMED program | That bus, only while its trigger is on |
/// | LOGIC, no such request | As DIRECT; `by` is `Fallback` |
///
/// DIM and MUTE of a request count only while a trigger is on. `armed`: the programs that are ARMED now (an empty list
/// when LOGIC does not run).
///
/// Why one rule: a late or forgotten request must never replace the source with silence, and each monitor module must
/// decide the same way.
pub fn solo_now(assign: SoloAssign, active: ActiveBuses, request: Option<&SoloRequest>, armed: &ArmedPrograms) -> SoloNow {
    let by_itself = |by: SoloBy| SoloNow { bus: active.first(), by, dim: false, mute: false };
    match assign {
        SoloAssign::Off => SoloNow { bus: None, by: SoloBy::Off, dim: false, mute: false },
        SoloAssign::Direct => by_itself(SoloBy::Direct),
        SoloAssign::Logic => match request.filter(|request| armed.has(&request.program)) {
            None => by_itself(SoloBy::Fallback),
            Some(request) => SoloNow {
                bus: request.bus.filter(|bus| active.has(*bus)),
                by: SoloBy::Logic,
                dim: request.dim && active.any(),
                mute: request.mute && active.any(),
            },
        },
    }
}

/// Writes `text` into the file `name` of `folder`, when the file does not say it already. A reader never sees half a
/// text: the file is made beside it, then renamed onto it. Gives true when the file was written.
pub fn write_control(folder: &Path, name: &str, text: &str) -> std::io::Result<bool> {
    let path = folder.join(name);
    if std::fs::read_to_string(&path).is_ok_and(|written| written == text) {
        return Ok(false);
    }
    let next = path.with_extension("next");
    std::fs::write(&next, text)?;
    std::fs::rename(&next, &path)?;
    Ok(true)
}

/// The time between two reads of the two files by a `SoloWatch`.
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// The reader of the two files for one monitor module: the triggers, and the programs that are ARMED now.
///
/// It reads the files not more often than each 100 milliseconds, so a feed can ask it for each block.
#[derive(Debug)]
pub struct SoloWatch {
    folder: PathBuf,
    looked: Option<Instant>,
    active: ActiveBuses,
    armed: ArmedPrograms,
    /// When the counter of `ARMED_FILE` last moved (None: never seen).
    moved: Option<Instant>,
}

impl SoloWatch {
    /// Makes a watch of the files in `folder` (the folder of the rings).
    pub fn new(folder: impl Into<PathBuf>) -> SoloWatch {
        SoloWatch { folder: folder.into(), looked: None, active: ActiveBuses::default(), armed: ArmedPrograms::default(), moved: None }
    }

    /// Reads the files again when the last read is old enough.
    pub fn look(&mut self) {
        self.look_at(Instant::now());
    }

    /// Reads the files again when the last read is at least `LOOK_AGAIN` before `now`. Why: the tests give the time.
    pub fn look_at(&mut self, now: Instant) {
        if self.looked.is_some_and(|looked| now.saturating_duration_since(looked) < LOOK_AGAIN) {
            return;
        }
        self.looked = Some(now);
        self.active = std::fs::read_to_string(self.folder.join(LISTEN_FILE)).map(|text| ActiveBuses::parse(&text)).unwrap_or_default();
        let read = std::fs::read_to_string(self.folder.join(ARMED_FILE)).ok().and_then(|text| ArmedPrograms::parse(&text));
        match read {
            Some(armed) => {
                if self.moved.is_none() || armed.counter != self.armed.counter {
                    self.moved = Some(now);
                }
                self.armed = armed;
            }
            None => (self.armed, self.moved) = (ArmedPrograms::default(), None),
        }
        if self.moved.is_some_and(|moved| now.saturating_duration_since(moved) >= ARMED_STILL_FOR) {
            // LOGIC stopped: its file is old, and no program is ARMED.
            self.armed.programs.clear();
        }
    }

    /// Gives the triggers, as last read.
    pub fn active(&self) -> ActiveBuses {
        self.active
    }

    /// Gives the ARMED programs, as last read. Empty while the counter stands still.
    pub fn armed(&self) -> &ArmedPrograms {
        &self.armed
    }

    /// Gives what a module with `assign` and `request` does now, from the files as last read.
    pub fn now(&self, assign: SoloAssign, request: Option<&SoloRequest>) -> SoloNow {
        solo_now(assign, self.active, request, &self.armed)
    }
}

#[cfg(test)]
#[path = "listen_tests.rs"]
mod tests;
