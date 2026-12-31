// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! A run of a worker that gives the same blocks each time, and the bytes that it wrote.
//!
//! How: the test moves the clock ([`TestClock`]), writes the inputs ([`Noise`]) and does the passes. After each pass
//! [`Recording::take`] reads what each output flow got. [`Recording::digests`] is short enough for a golden file; with
//! `WBS_RECORD_FILE` the whole recording is written, so that two of them are compared with `cmp`.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use wbs_mxl::{engine, registered_flows, write_planar_at, MxlFlow};

/// The sample rate of the runs, hertz.
const RATE: u32 = 48_000;

/// A clock that only the test moves, as functions without state, so that a worker takes them in place of its own clocks.
/// There is one in each test program: only one test of a program moves it.
pub struct TestClock;

/// The time that the test moved the clock, in nanoseconds.
static MOVED: AtomicU64 = AtomicU64::new(0);

impl TestClock {
    /// Sets the clock to its first second. Why: a run after another one in the same program is then the same.
    pub fn start_again() {
        MOVED.store(1_000_000_000, Ordering::SeqCst);
    }

    /// Moves the clock on.
    pub fn advance(time: Duration) {
        MOVED.fetch_add(time.as_nanos() as u64, Ordering::SeqCst);
    }

    /// The time now, in place of `Instant::now`.
    pub fn now() -> Instant {
        static START: OnceLock<Instant> = OnceLock::new();
        *START.get_or_init(Instant::now) + Duration::from_nanos(MOVED.load(Ordering::SeqCst))
    }

    /// The media clock now, in samples at `rate` hertz, in place of `wbs_mxl::media_now`. It starts at the same sample in
    /// each run.
    pub fn media_now(rate: u32) -> u64 {
        let seconds = 1_800_000_000u128;
        ((seconds * 1_000_000_000 + u128::from(MOVED.load(Ordering::SeqCst))) * u128::from(rate) / 1_000_000_000) as u64
    }
}

/// An input flow with noise on each channel, the same noise in each run.
pub struct Noise {
    pub flow: Arc<MxlFlow>,
    state: u64,
    gain: f64,
    block: Vec<Vec<f64>>,
}

impl Noise {
    /// Makes and registers the born flow `identifier`, named "NAME identifier". Its writer sets its own place.
    ///
    /// The rings are in the folder of this test program (`wbs_log::test_folder`), not in the one that WBS_SHM_BASE names:
    /// two test programs can share that one, and the flows have the same names in both.
    ///
    /// The ring starts silent. Why: an earlier test of the same program can leave its ring of the same name, with its
    /// noise in it, and the clock of the test starts at the same sample each time. Seen in a test of the whole
    /// workspace (there a new flow has its ring at once, the feature `unlocked-clock` of wbs-mxl): after the allocation
    /// test of a worker, its recording test wrote other blocks than alone, in seven crates (XTM.WBSps.ca#235).
    pub fn new(identifier: &str, channels: usize, gain: f64) -> Noise {
        std::env::remove_var("WBS_SHM_BASE");
        let home = engine();
        let folder = home.shared_memory_base_folder();
        assert!(!folder.starts_with("/dev/shm"), "never the rings of a running Audio Tap");
        let flow = Arc::new(MxlFlow::new(&folder, &home.domain_id(), identifier, &format!("NAME {identifier}"), RATE, channels, RATE as usize * 10, 256, "rack"));
        flow.birth();
        flow.clear();
        flow.set_clock_locked(false);
        wbs_mxl::register_flow(flow.clone());
        let seed = identifier.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
        Noise { flow, state: seed | 1, gain, block: Vec::new() }
    }

    /// Writes the last `frame_count` frames before the media clock's now.
    pub fn write(&mut self, frame_count: usize) {
        self.block.resize_with(self.flow.channel_count, Vec::new);
        for channel in &mut self.block {
            channel.clear();
            for _frame in 0..frame_count {
                // xorshift: a short generator of noise, the same on each computer.
                self.state ^= self.state << 13;
                self.state ^= self.state >> 7;
                self.state ^= self.state << 17;
                channel.push(((self.state >> 32) as f64 / f64::from(u32::MAX) * 2.0 - 1.0) * self.gain);
            }
        }
        write_planar_at(&self.flow, TestClock::media_now(RATE) - frame_count as u64, &self.block);
    }
}

/// What one output flow wrote so far.
struct Heard {
    flow: Arc<MxlFlow>,
    head: usize,
    sequence: u64,
    frames: u64,
    digest: u64,
}

/// The bytes that the output flows of a worker got, pass by pass.
pub struct Recording {
    /// The start of the names of the flows that are recorded.
    prefix: String,
    heard: BTreeMap<String, Heard>,
    bytes: Vec<u8>,
    samples: Vec<Vec<f32>>,
}

/// Goes on with a digest over `bytes` (Fowler-Noll-Vo, 64 bits).
fn digest_of(before: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(before, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3))
}

impl Recording {
    /// Makes an empty recording of the registered flows whose name starts with `prefix`.
    pub fn new(prefix: &str) -> Recording {
        Recording { prefix: prefix.to_string(), heard: BTreeMap::new(), bytes: Vec::new(), samples: Vec::new() }
    }

    /// Gives each output flow that is new its ring, and starts at its head. Call it before the first pass that counts:
    /// a flow with no ring drops what it is given.
    pub fn follow(&mut self) {
        let flows = registered_flows();
        self.heard.retain(|name, heard| flows.iter().any(|flow| flow.flow_id == *name && Arc::ptr_eq(flow, &heard.flow)));
        for flow in flows.into_iter().filter(|flow| flow.flow_id.starts_with(&self.prefix)) {
            self.heard.entry(flow.flow_id.clone()).or_insert_with(|| {
                flow.birth();
                flow.set_clock_locked(false);
                Heard { head: flow.write_head(), sequence: flow.write_sequence(), flow, frames: 0, digest: 0xcbf2_9ce4_8422_2325 }
            });
        }
    }

    /// Goes to the head of each output flow, so that what was written until now is not recorded.
    pub fn skip(&mut self) {
        self.follow();
        for heard in self.heard.values_mut() {
            (heard.head, heard.sequence) = (heard.flow.write_head(), heard.flow.write_sequence());
        }
    }

    /// Records what each output flow got since the last call: its name, its place and each sample.
    pub fn take(&mut self) {
        self.follow();
        for (name, heard) in &mut self.heard {
            let (head, sequence) = (heard.flow.write_head(), heard.flow.write_sequence());
            if sequence == heard.sequence {
                continue;
            }
            let length = heard.flow.buffer_length;
            let count = (head + length - heard.head) % length;
            heard.flow.read_planar_into(heard.head, count, &mut self.samples);
            let from = self.bytes.len();
            self.bytes.extend((heard.head as u64).to_le_bytes());
            self.bytes.extend(self.samples.iter().flatten().flat_map(|sample| sample.to_le_bytes()));
            heard.digest = digest_of(heard.digest, &self.bytes[from..]);
            // The name is for the whole recording alone.
            self.bytes.extend(name.as_bytes());
            heard.frames += count as u64;
            (heard.head, heard.sequence) = (head, sequence);
        }
    }

    /// Gives the frames and the digest of each output flow that was written, until now, for a golden file.
    pub fn digests(&self) -> Value {
        Value::Object(self.heard.iter().filter(|(_, heard)| heard.frames > 0).map(|(name, heard)| (name.clone(), json!(format!("{} frames {:016x}", heard.frames, heard.digest)))).collect::<Map<_, _>>())
    }

    /// Writes the whole recording into the file `WBS_RECORD_FILE`, when it is set.
    pub fn write_file(&self) {
        if let Some(path) = std::env::var_os("WBS_RECORD_FILE") {
            std::fs::write(path, &self.bytes).expect("the recording is written");
        }
    }

    /// Compares `results` with the golden file `path`. With `WBS_GOLDEN_BLESS=1` it writes the file.
    pub fn check(path: &std::path::Path, results: &Value) {
        if std::env::var_os("WBS_GOLDEN_BLESS").is_some() {
            std::fs::write(path, serde_json::to_string_pretty(results).expect("text") + "\n").expect("the golden file is written");
            return;
        }
        let expected: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("the golden file")).expect("the golden file is JSON (JavaScript Object Notation)");
        let mut differences = Vec::new();
        differ("", results, &expected, &mut differences);
        assert!(differences.is_empty(), "the worker writes other blocks than those in {}:\n{}", path.display(), differences.join("\n"));
    }
}

/// Adds each place where `now` is not `expected` to `differences`.
fn differ(place: &str, now: &Value, expected: &Value, differences: &mut Vec<String>) {
    match (now, expected) {
        (Value::Object(now), Value::Object(expected)) => {
            for key in now.keys().chain(expected.keys().filter(|key| !now.contains_key(*key))) {
                differ(&format!("{place}/{key}"), now.get(key).unwrap_or(&Value::Null), expected.get(key).unwrap_or(&Value::Null), differences);
            }
        }
        _ if now != expected => differences.push(format!("{place}: {now}, not {expected}")),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One sample that differs, or the same samples at another place, give another digest.
    #[test]
    fn a_recording_sees_one_changed_sample() {
        let run = |name: &str, changed: f64, place: u64| {
            let noise = Noise::new(name, 1, 0.5);
            let mut recording = Recording::new(name);
            recording.follow();
            let mut samples = vec![0.25; 96];
            samples[40] += changed;
            write_planar_at(&noise.flow, place, std::slice::from_ref(&samples));
            recording.take();
            wbs_mxl::unregister_flow(name);
            recording.digests()[name].clone()
        };
        let plain = run("proof", 0.0, 96);
        assert_eq!(plain, run("proof", 0.0, 96));
        assert_ne!(plain, run("proof", 1e-6, 96));
        assert_ne!(plain, run("proof", 0.0, 192));
    }
}
