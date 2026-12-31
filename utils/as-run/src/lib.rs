// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! What a player tells the as-run log: which file it really played, on which output, from when, and for how long
//! (WardBeckSystems/WBSps.ca-Site-building-tools#169).
//!
//! - A player has one [`Airing`] for each place that plays one file at a time (a cart, a row, a deck) and calls it in its audio
//!   pass. [`Note`] is what goes to the writer.
//! - The calls take no memory, open no file, take no lock and never wait. A note goes into a queue of a fixed size. When
//!   it is full the note is lost, and [`lost`] counts it.
//! - The writer (`utils/as-run-log` of the Audio Tap) is on a thread of its own. The host names it with [`provide_writer`]; the
//!   first player that calls [`open`] starts it. In a program without a writer nothing is told, and nothing is counted.
//!
//! Why here and not in the Audio Tap: the module repositories of the players take their shared crates from this repository.

mod airing;
mod note;
mod queue;

pub use airing::Airing;
pub use note::{Event, Failure, Note, Stamp, Text, MOST_ITEM, MOST_OUTPUT};
pub use queue::{ask_to_stop, attach, folder_of, is_stopping, lost, open, provide_writer, CAPACITY};

/// Gives the nanoseconds since 1970 (UTC (Coordinated Universal Time)) of a sample of the media clock, which counts TAI (International
/// Atomic Time) as `wbs_common::current_tai_nanoseconds` does.
pub fn time_of_sample(sample: u64, sample_rate: u32) -> u64 {
    let nanoseconds = u128::from(sample) * 1_000_000_000 / u128::from(sample_rate.max(1));
    (nanoseconds as u64).saturating_sub(wbs_common::TAI_OFFSET_SECONDS as u64 * 1_000_000_000)
}

/// Gives the nanoseconds since 1970 (UTC) now.
pub fn time_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_nanos() as u64)
}
