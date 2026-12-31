// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The thread that asks the asset catalogue for the files of a list that are not found.
//!
//! The catalogue is another process of the Tap: it can start later, and it can take long to look through a drive. So the thread
//! asks again, each time after a longer wait, until the catalogue could tell something about each file.

use crate::{Address, Followed, References};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::thread::Thread;
use std::time::Duration;

/// The first wait, in seconds. Each next one is twice as long.
const FIRST_WAIT: u64 = 5;
/// The most rounds: the last wait is some 40 minutes.
const MOST_ROUNDS: u32 = 10;

/// The thread of one list. One runs at a time.
pub struct Seeker(Mutex<Option<Thread>>);

/// Tells the seeker that its thread is over, also after a panic: else no other one would start.
struct Ended(&'static Seeker);

impl Drop for Ended {
    fn drop(&mut self) {
        *self.0.running() = None;
    }
}

impl Seeker {
    pub const fn new() -> Seeker {
        Seeker(Mutex::new(None))
    }

    fn running(&self) -> MutexGuard<'_, Option<Thread>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Starts the thread, or ends the wait of the one that runs.
    ///
    /// - `list` gives the folder of the library, a copy of the references, and the tracks. None: there is no list any more.
    /// - `found` takes the copy back (`References::absorb`) with the tracks that have another text now. It is called after each
    ///   round, as the reasons can be other ones.
    ///
    /// Both lock the state of the program for a moment. So the caller can hold that lock here, and the thread holds none while it asks.
    pub fn seek(&'static self, name: &str, list: impl Fn() -> Option<(PathBuf, References, Vec<String>)> + Send + 'static, found: impl Fn(&Path, References, Followed) + Send + 'static) {
        let mut running = self.running();
        if let Some(thread) = running.as_ref() {
            return thread.unpark();
        }
        let thread = wbs_plugin::spawn_named(name, move || {
            let _ended = Ended(self);
            for round in 0..MOST_ROUNDS {
                let Some((folder, mut references, tracks)) = list().filter(|(_, _, tracks)| tracks.iter().any(|track| Address::parse(track).is_some())) else { break };
                let (followed, is_complete) = references.ask(&folder, tracks.iter().map(String::as_str));
                found(&folder, references, followed);
                if is_complete {
                    break;
                }
                std::thread::park_timeout(Duration::from_secs(FIRST_WAIT << round));
            }
        });
        *running = Some(thread.thread().clone());
    }
}

impl Default for Seeker {
    fn default() -> Seeker {
        Seeker::new()
    }
}
