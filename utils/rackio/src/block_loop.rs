// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The block loop that the audio workers share: real-time priority or the ordinary one, the wait
//! while nothing needs the Tap, the rest between two blocks, and the timers with which a worker opens its inputs again.
//!
//! Why: each module had its own copy of this loop inside one long `worker` function (XTM (Ward-Beck XTM console) issue
//! 301). A module now gives two steps, [`BlockWorker::rewire`] and [`BlockWorker::mix_block`], and a test drives them
//! one pass at a time, with no thread.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::pace::{Pace, MIXER_REST};

/// The wait of a mixer that has no block to mix yet, while it is not at rest.
pub const WAIT_FOR_A_BLOCK: Duration = Duration::from_millis(5);

/// The audio worker of a module, as two steps of one pass.
pub trait BlockWorker {
    /// True when the worker waits in the loop while nothing needs the Tap (wbs_common demand gate, issue #36), and then
    /// gets [`BlockWorker::resume`]. Why false: a worker that reads also waits inside `Reader::read`, and some workers
    /// write silence that must go on.
    const SLEEPS_WITH_THE_TAP: bool = false;

    /// Starts again from now, after the Tap slept. Why: what came in the meantime is old audio.
    fn resume(&mut self) {}

    /// Follows the settings: takes changed routes, lets replaced flows go and opens the inputs that are missing.
    fn rewire(&mut self);

    /// Mixes and writes the block that is due, if there is one. Gives the time to wait before the next pass.
    fn mix_block(&mut self) -> Duration;

    /// Does one pass: [`BlockWorker::rewire`], then [`BlockWorker::mix_block`].
    fn pass(&mut self) -> Duration {
        self.rewire();
        self.mix_block()
    }
}

/// Runs the worker that `make` gives, on this thread, until `stop` is set (with no `stop`, it does not return).
///
/// The thread gets real-time priority before `make` is called. Why: a 1 millisecond loop must not wait behind the load
/// (Ward-Beck-Audio-Tap#34). A thread that `make` starts takes the same scheduling.
pub fn run<Worker: BlockWorker>(make: impl FnOnce() -> Worker, stop: Option<&AtomicBool>) {
    let _ = crate::real_time::promote(crate::real_time::PRIORITY);
    pass_until_stopped(make(), stop);
}

/// Runs the worker that `make` gives, as [`run`] does, but at the priority that this thread has already.
///
/// Why: many modules have always run at ordinary priority. They share the loop, and which of them gets real-time
/// priority stays a decision of its own: to change it, a module calls [`run`] (XTM (Ward-Beck XTM console) issue 301).
/// The thread is an audio thread all the same, so wbs_mxl leaves its file work to another thread. It says so after
/// `make`, which may still open files.
pub fn run_at_ordinary_priority<Worker: BlockWorker>(make: impl FnOnce() -> Worker, stop: Option<&AtomicBool>) {
    let worker = make();
    crate::real_time::declare_audio_thread();
    pass_until_stopped(worker, stop);
}

/// Does one pass of `worker` after the other, each with the wait that it asks for, until `stop` is set.
fn pass_until_stopped<Worker: BlockWorker>(mut worker: Worker, stop: Option<&AtomicBool>) {
    while !stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        if Worker::SLEEPS_WITH_THE_TAP && crate::demand::wait_awake() {
            worker.resume();
        }
        let wait = worker.pass();
        std::thread::sleep(wait);
    }
}

/// Gives the wait of a mixer that had no block to mix: short, or the mixer rest once all was silent.
pub fn wait_without_a_block(pace: &Pace) -> Duration {
    if pace.resting(Instant::now()) { MIXER_REST } else { WAIT_FOR_A_BLOCK }
}

/// A timer for work that runs at most one time in each period, as the opening of a missing input.
pub struct Every {
    period: Duration,
    last: Option<Instant>,
}

impl Every {
    /// Makes a timer that is due at once.
    pub fn new(period: Duration) -> Every {
        Every { period, last: None }
    }

    /// Gives true when the work is due at `now`, and starts the next period. Why: ask only when there is work, so that
    /// the period starts with the try.
    pub fn due(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|last| now.saturating_duration_since(last) < self.period) {
            return false;
        }
        self.last = Some(now);
        true
    }

    /// Makes the work due at once. Why: after a change by the user the new source is opened on the same pass.
    pub fn now(&mut self) {
        self.last = None;
    }
}

/// The revision of the settings that a worker has seen.
pub struct Seen {
    revision: Option<u64>,
}

impl Seen {
    /// Makes a worker that has seen no revision, so that the first pass takes the settings.
    pub fn new() -> Seen {
        Seen { revision: None }
    }

    /// Gives true one time for each new value of `revision`.
    pub fn changed(&mut self, revision: &AtomicU64) -> bool {
        let now = revision.load(Ordering::Acquire);
        self.revision.replace(now) != Some(now)
    }
}

impl Default for Seen {
    fn default() -> Seen {
        Seen::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts the steps, and sets the stop flag after three passes.
    struct Counting<'flag> {
        stop: &'flag AtomicBool,
        steps: &'flag std::sync::Mutex<Vec<&'static str>>,
        passes: usize,
    }

    impl BlockWorker for Counting<'_> {
        fn rewire(&mut self) {
            crate::lock(self.steps).push("rewire");
        }

        fn mix_block(&mut self) -> Duration {
            crate::lock(self.steps).push("mix");
            self.passes += 1;
            self.stop.store(self.passes == 3, Ordering::Release);
            Duration::ZERO
        }
    }

    #[test]
    fn the_loop_does_rewire_then_mix_until_stopped() {
        let (stop, steps) = (AtomicBool::new(false), std::sync::Mutex::new(Vec::new()));
        run(|| Counting { stop: &stop, steps: &steps, passes: 0 }, Some(&stop));
        assert_eq!(*crate::lock(&steps), ["rewire", "mix"].repeat(3));
    }

    /// Gives the scheduling policy and the priority of the calling thread. Why: Linux only, as the promotion that
    /// must not take place.
    #[cfg(target_os = "linux")]
    fn scheduling() -> String {
        let status = std::fs::read_to_string("/proc/thread-self/stat").expect("the status of this thread");
        // After the name in brackets, field 3 of the line is the first: 18 and 19 are priority and niceness, 40 and 41
        // the real-time priority and the policy.
        let fields: Vec<&str> = status.rsplit(')').next().expect("the fields").split_whitespace().collect();
        [15, 16, 37, 38].map(|field: usize| fields[field]).join(" ")
    }

    /// Notes for each pass if the thread is an audio thread, and its scheduling.
    #[cfg(target_os = "linux")]
    struct Noting<'flag> {
        stop: &'flag AtomicBool,
        seen: &'flag std::sync::Mutex<Vec<(bool, String)>>,
    }

    #[cfg(target_os = "linux")]
    impl BlockWorker for Noting<'_> {
        fn rewire(&mut self) {
            crate::lock(self.seen).push((crate::real_time::is_audio_thread(), scheduling()));
        }

        fn mix_block(&mut self) -> Duration {
            self.stop.store(crate::lock(self.seen).len() == 3, Ordering::Release);
            Duration::ZERO
        }
    }

    /// The loop at ordinary priority changes nothing of the scheduling, and the thread is an audio thread from the first
    /// pass on, not yet while the worker is made.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_loop_at_ordinary_priority_leaves_the_scheduling_as_it_is() {
        let (stop, seen) = (AtomicBool::new(false), std::sync::Mutex::new(Vec::new()));
        let before = scheduling();
        let make = || {
            assert!(!crate::real_time::is_audio_thread());
            Noting { stop: &stop, seen: &seen }
        };
        run_at_ordinary_priority(make, Some(&stop));
        assert_eq!(*crate::lock(&seen), vec![(true, before); 3]);
    }

    /// A stop that is set before the start gives no pass.
    #[test]
    fn a_loop_that_is_stopped_already_does_no_pass() {
        let (stop, steps) = (AtomicBool::new(true), std::sync::Mutex::new(Vec::new()));
        run_at_ordinary_priority(|| Counting { stop: &stop, steps: &steps, passes: 0 }, Some(&stop));
        assert!(crate::lock(&steps).is_empty());
    }

    #[test]
    fn a_timer_is_due_at_once_then_one_time_in_each_period() {
        let start = Instant::now();
        let mut every = Every::new(Duration::from_secs(1));
        assert!(every.due(start));
        assert!(!every.due(start + Duration::from_millis(999)));
        assert!(every.due(start + Duration::from_secs(1)));
        every.now();
        assert!(every.due(start + Duration::from_secs(1)));
    }

    #[test]
    fn a_revision_is_new_one_time() {
        let revision = AtomicU64::new(0);
        let mut seen = Seen::new();
        assert!(seen.changed(&revision));
        assert!(!seen.changed(&revision));
        revision.store(1, Ordering::Release);
        assert!(seen.changed(&revision));
    }
}
