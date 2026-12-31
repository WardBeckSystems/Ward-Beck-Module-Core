// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! A held ring on an audio thread: its reads allocate nothing, free nothing and open no file, also while the reader mark is
//! due and while the writer makes its ring again; and they give the same samples as on any other thread, where the reader
//! does its own file work (WardBeckSystems/WBSps.ca-Site-building-tools#132).
//!
//! Why a separate file: it sets the allocator of the test program, and holds the C function through which the standard
//! library opens files, so that both can be counted for one thread.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use wbs_common::real_time::declare_audio_thread;
use wbs_mxl::{write_planar, ExternalFlow, HeldRing, MxlFlow};

/// The allocations, the pieces of memory given back, and the files opened.
type Found = [usize; 3];

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static FOUND: Cell<Found> = const { Cell::new([0; 3]) };
}

fn count(what: usize) {
    let _ = WATCHING.try_with(|watching| {
        if watching.get() {
            let mut found = FOUND.get();
            found[what] += 1;
            FOUND.set(found);
        }
    });
}

/// Runs `work` and gives what this thread allocated, freed and opened in it.
fn watch<Answer>(work: impl FnOnce() -> Answer) -> (Answer, Found) {
    FOUND.set([0; 3]);
    WATCHING.set(true);
    let answer = work();
    WATCHING.set(false);
    (answer, FOUND.get())
}

struct Counting;

// SAFETY: each call goes to the system allocator as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(0);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count(1);
        System.dealloc(pointer, layout)
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(0);
        System.realloc(pointer, layout, size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The function through which the standard library opens a file on Linux. The linker takes this one first.
#[cfg(target_os = "linux")]
#[no_mangle]
extern "C" fn open64(path: *const libc::c_char, flags: libc::c_int, mode: libc::c_uint) -> libc::c_int {
    count(2);
    // SAFETY: the arguments go to the system as the caller gave them; the call sets errno (the C error number).
    unsafe { libc::syscall(libc::SYS_openat, libc::AT_FDCWD, path, flags | libc::O_LARGEFILE, mode) as libc::c_int }
}

const RATE: u32 = 48_000;
const LENGTH: usize = 4800;
/// The frames of one pass: 1 millisecond.
const STEP: usize = 48;

fn base(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("wbs-mxl-audio-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    base
}

fn writer(base: &Path) -> Arc<MxlFlow> {
    let flow = Arc::new(MxlFlow::new(&base.to_string_lossy(), "dom", "wbs-audio", "AUDIO", RATE, 2, LENGTH, 256, "generator"));
    flow.set_clock_locked(false);
    flow.birth();
    flow
}

/// Removes the folder of a ring. Again when the keeper put a reader mark into it meanwhile.
fn remove(folder: &str) {
    let started = Instant::now();
    while Path::new(folder).exists() {
        let removed = std::fs::remove_dir_all(folder);
        assert!(started.elapsed() < Duration::from_secs(5), "{removed:?}");
    }
}

fn external(flow: &MxlFlow) -> ExternalFlow {
    ExternalFlow::native("wbs-audio", "AUDIO", "dom", PathBuf::from(flow.flow_folder())).expect("ring.header")
}

/// Block `number` of the writer: each sample tells its place, so a lost or repeated frame shows.
fn block(number: usize) -> Vec<Vec<f64>> {
    let ramp = |sign: f64| (0..STEP).map(|frame| sign * ((number * STEP + frame) % 30_011) as f64 / 32_768.0).collect();
    vec![ramp(1.0), ramp(-1.0)]
}

/// The reader of an audio loop: it takes the frames up to the head, into buffers that it keeps.
struct Loop {
    ring: HeldRing,
    cursor: usize,
    buffers: Vec<Vec<f32>>,
}

impl Loop {
    fn new(flow: &MxlFlow) -> Loop {
        let ring = HeldRing::new(external(flow));
        Loop { cursor: ring.write_head().expect("a born ring"), ring, buffers: (0..2).map(|_| Vec::with_capacity(LENGTH)).collect() }
    }

    /// Gives the number of new frames; they are in `buffers`.
    fn pass(&mut self) -> usize {
        let Some(head) = self.ring.write_head() else { return 0 };
        let frame_count = (head + LENGTH - self.cursor) % LENGTH;
        if frame_count > 0 {
            self.ring.read_planar_into(self.cursor, frame_count, &mut self.buffers);
            self.cursor = head;
        }
        frame_count
    }
}

/// Runs passes with the writer, a pause of the writer, and a ring that the writer makes again. Gives all the samples that
/// the loop read, and what its passes allocated, freed and opened. The new ring starts at frame 0 with its head at 0; the
/// writer goes on once the loop reads it, so each run hears the same frames.
fn run(name: &str) -> (Vec<Vec<f32>>, Found) {
    let base = base(name);
    let mut flow = writer(&base);
    let mut audio = Loop::new(&flow);
    let mut heard = vec![Vec::new(); 2];
    let mut total: Found = [0; 3];
    let mut pass = |audio: &mut Loop| {
        let (frame_count, found) = watch(|| audio.pass());
        for (sum, one) in total.iter_mut().zip(found) {
            *sum += one;
        }
        if frame_count > 0 {
            for (all, channel) in heard.iter_mut().zip(&audio.buffers) {
                all.extend_from_slice(channel);
            }
        }
        frame_count
    };
    // Longer than a second: the reader mark is due in it.
    for number in 0..1_200 {
        write_planar(&flow, &block(number));
        assert_eq!(pass(&mut audio), STEP);
        std::thread::sleep(Duration::from_millis(1));
    }
    for _pause in 0..60 {
        assert_eq!(pass(&mut audio), 0);
        std::thread::sleep(Duration::from_millis(1));
    }
    let folder = flow.flow_folder().to_string();
    for again in 1..=3 {
        drop(flow);
        remove(&folder);
        // The loop sees the ring gone, and asks for it until it is there.
        for _pause in 0..60 {
            pass(&mut audio);
            std::thread::sleep(Duration::from_millis(1));
        }
        flow = writer(&base);
        let started = Instant::now();
        // The head of the new ring is 0: it is taken when the loop gets a head again.
        while audio.ring.write_head() != Some(0) {
            assert!(started.elapsed() < Duration::from_secs(5), "the new ring is taken");
            pass(&mut audio);
            std::thread::sleep(Duration::from_millis(1));
        }
        audio.cursor = 0;
        for number in 0..200 {
            write_planar(&flow, &block(again * 10_000 + number));
            assert_eq!(pass(&mut audio), STEP);
        }
    }
    let _ = std::fs::remove_dir_all(&base);
    (heard, total)
}

#[test]
fn an_audio_thread_hears_the_same_samples_and_does_no_file_work() {
    let (own_work, found_own) = run("own");
    let (by_keeper, found) = std::thread::spawn(|| {
        declare_audio_thread();
        run("keeper")
    })
    .join()
    .unwrap();
    assert_eq!(own_work[0].len(), (1_200 + 3 * 200) * STEP);
    assert!(own_work == by_keeper, "the same samples");
    assert_eq!(found, [0; 3], "allocations, releases and file opens of the audio thread");
    // The counters work: a reader that does its own file work is seen to do it.
    assert!(found_own[1] > 0 && (found_own[2] > 0 || !cfg!(target_os = "linux")), "{found_own:?}");
}

/// The keeper sets the reader mark that the audio thread asked for, and none for a look for the facts.
#[test]
fn the_keeper_marks_for_an_audio_thread() {
    let base = base("mark");
    let flow = writer(&base);
    let stamp = Path::new(flow.flow_folder()).join("read.stamp");
    let old = SystemTime::now() - Duration::from_secs(60);
    let make_old = || std::fs::File::options().write(true).open(&stamp).unwrap().set_modified(old).unwrap();
    let is_new = || std::fs::metadata(&stamp).unwrap().modified().unwrap() > old + Duration::from_secs(30);
    make_old();
    declare_audio_thread();
    let held = HeldRing::new(external(&flow));
    wbs_mxl::facts_only(|| held.write_head());
    std::thread::sleep(Duration::from_millis(50));
    assert!(!is_new(), "a look for the facts leaves no mark");
    let started = Instant::now();
    while !is_new() {
        assert!(started.elapsed() < Duration::from_secs(5), "the mark comes");
        held.write_head();
        std::thread::sleep(Duration::from_millis(1));
    }
    make_old();
    std::thread::sleep(Duration::from_millis(1_100));
    let started = Instant::now();
    while !is_new() {
        assert!(started.elapsed() < Duration::from_secs(5), "a flow of this process is marked too");
        flow.mark_read();
        std::thread::sleep(Duration::from_millis(1));
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// A ring that never can be held (its samples are shorter than its header says) is still read on an audio thread, by path.
#[test]
fn a_ring_that_cannot_be_held_is_read_by_path() {
    let base = base("short");
    let flow = writer(&base);
    write_planar(&flow, &block(0));
    let folder = base.join("short");
    std::fs::create_dir_all(&folder).unwrap();
    declare_audio_thread();
    let held = HeldRing::new(ExternalFlow { folder: folder.clone(), ..external(&flow) });
    assert_eq!(held.write_head(), None, "no ring yet");
    std::fs::copy(Path::new(flow.flow_folder()).join("ring.header"), folder.join("ring.header")).unwrap();
    std::fs::write(folder.join("ring.data"), [0u8; 400]).unwrap();
    let started = Instant::now();
    while held.write_head() != Some(STEP) {
        assert!(started.elapsed() < Duration::from_secs(5), "the ring is read");
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut buffers = Vec::new();
    held.read_planar_into(0, STEP, &mut buffers);
    assert_eq!(buffers, vec![vec![0.0; STEP]; 2]);
    let _ = std::fs::remove_dir_all(&base);
}
