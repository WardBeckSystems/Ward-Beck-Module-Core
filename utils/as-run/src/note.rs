// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! One note of a player. It has a fixed size and holds its texts itself, so that making, copying and dropping it needs no
//! memory from the system.

use std::time::SystemTime;

/// The longest name of an output, in bytes.
pub const MOST_OUTPUT: usize = 64;
/// The longest name of a file in its library, in bytes. A longer one is cut, and the note says so.
pub const MOST_ITEM: usize = 1024;

/// A text of at most `MOST` bytes.
#[derive(Clone, Copy)]
pub struct Text<const MOST: usize> {
    bytes: [u8; MOST],
    length: usize,
    is_cut: bool,
}

impl<const MOST: usize> Text<MOST> {
    /// Takes `text`, or as many whole characters of it as there is room for.
    pub fn new(text: &str) -> Text<MOST> {
        let mut length = text.len().min(MOST);
        while !text.is_char_boundary(length) {
            length -= 1;
        }
        let mut bytes = [0; MOST];
        bytes[..length].copy_from_slice(&text.as_bytes()[..length]);
        Text { bytes, length, is_cut: length < text.len() }
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.length]).unwrap_or_default()
    }

    /// True: the text was longer.
    pub fn is_cut(&self) -> bool {
        self.is_cut
    }
}

impl<const MOST: usize> std::fmt::Debug for Text<MOST> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "{:?}", self.as_str())
    }
}

/// What happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Its first sample was played.
    Started,
    /// It played to its end.
    Ended,
    /// It was stopped, and nothing took its place.
    Stopped,
    /// Something else took its place before its end, or it began again.
    Cut,
    /// The program stopped while it played.
    ProgramStopped,
    /// It was to be played, and could not be.
    Failed(Failure),
}

/// Why nothing was played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The file could not be opened or decoded.
    NotReadable,
    /// The file has no sound in it.
    NoAudio,
    /// The output has no channel left for it.
    NoChannel,
}

/// The size and the time of the last change of a file.
pub type Stamp = (u64, Option<SystemTime>);

/// What a player tells. A note of an end says everything again, so that it stands alone when that of the start was lost.
#[derive(Clone, Copy, Debug)]
pub struct Note {
    pub event: Event,
    /// The number of this airing. It counts from 1 in each program.
    pub airing: u64,
    /// The name of the player: `carts`.
    pub player: &'static str,
    /// The flow that it was played on.
    pub output: Text<MOST_OUTPUT>,
    /// The file, as the player names it in its library.
    pub item: Text<MOST_ITEM>,
    /// The file as it was when the player loaded it. None: the player does not know it.
    pub stamp: Option<Stamp>,
    /// The first sample, in nanoseconds since 1970 (UTC (Coordinated Universal Time)); for a failure, when it was to be played.
    pub started: u64,
    /// The end of the last sample that was played, on the same clock.
    pub until: u64,
    /// The samples that were played, those of each repeat too.
    pub played_samples: u64,
    pub sample_rate: u32,
    /// The length of the file in samples at `sample_rate`. None: the player does not know it.
    pub length_samples: Option<u64>,
    /// True: it was played from its start to its end at least once.
    pub is_through: bool,
}
