// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! One place that plays one file at a time, seen from the audio pass.

use crate::note::{Event, Failure, Note, Stamp, Text, MOST_OUTPUT};
use crate::queue::{is_stopping, tell};
use std::sync::atomic::{AtomicU64, Ordering};

/// The number of the last airing of this program.
static AIRINGS: AtomicU64 = AtomicU64::new(0);

/// A cart, a row or a deck: what it plays now, and how much of it was played.
///
/// In each pass the player calls `start` when a file begins, `play` for the samples that it wrote, and `finish` when
/// the file is over. None of them takes memory, opens a file or waits.
pub struct Airing {
    player: &'static str,
    output: Text<MOST_OUTPUT>,
    sample_rate: u32,
    /// The note of what is on air.
    running: Option<Note>,
    /// A failure was told, and the place has not rested since.
    has_failed: bool,
}

impl Airing {
    pub fn new(player: &'static str, output: &str, sample_rate: u32) -> Airing {
        Airing { player, output: Text::new(output), sample_rate, running: None, has_failed: false }
    }

    /// Gives the name of the output.
    pub fn output(&self) -> &str {
        self.output.as_str()
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    fn note(&self, event: Event, item: &str, at: u64) -> Note {
        let airing = AIRINGS.fetch_add(1, Ordering::Relaxed) + 1;
        Note { event, airing, player: self.player, output: self.output, item: Text::new(item), stamp: None, started: at, until: at, played_samples: 0, sample_rate: self.sample_rate, length_samples: None, is_through: false }
    }

    /// The file `item` begins at `at` (nanoseconds since 1970). What was on air here is cut.
    pub fn start(&mut self, item: &str, stamp: Option<Stamp>, length_samples: Option<u64>, at: u64) {
        self.finish(Event::Cut);
        if is_stopping() {
            return;
        }
        let note = Note { stamp, length_samples, ..self.note(Event::Started, item, at) };
        self.has_failed = false;
        self.running = Some(note);
        tell(note);
    }

    /// `samples` more were written, the first of them at `at`.
    pub fn play(&mut self, samples: u64, at: u64) {
        let Some(note) = &mut self.running else { return };
        note.played_samples += samples;
        note.until = at + samples * 1_000_000_000 / u64::from(self.sample_rate.max(1));
        note.is_through |= note.length_samples.is_some_and(|length| length > 0 && note.played_samples >= length);
        if is_stopping() {
            self.finish(Event::ProgramStopped);
        }
    }

    /// The file began again at its start by itself. Why: a player that does not know the length tells it so.
    pub fn repeat(&mut self) {
        if let Some(note) = &mut self.running {
            note.is_through = true;
        }
    }

    /// What is on air is over. Its end is that of the last samples that `play` told.
    pub fn finish(&mut self, event: Event) {
        if let Some(note) = self.running.take() {
            tell(Note { event, is_through: note.is_through || event == Event::Ended, ..note });
        }
    }

    /// The file `item` was to be played at `at`, and cannot be. It is told once, until `rest` or `start`.
    pub fn fail(&mut self, item: &str, failure: Failure, at: u64) {
        self.finish(Event::Cut);
        if !std::mem::replace(&mut self.has_failed, true) && !is_stopping() {
            tell(self.note(Event::Failed(failure), item, at));
        }
    }

    /// Nothing is to be played here: the next failure is a new one.
    pub fn rest(&mut self) {
        self.has_failed = false;
    }
}
