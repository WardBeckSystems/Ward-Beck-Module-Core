// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! `HeldRing`: one reader's hold on the ring of another writer, for an audio loop: the ring is opened one time, and the
//! head and the samples are then read with no file open and no allocation
//! (WardBeckSystems/WBSps.ca-Site-building-tools#64).
//!
//! Why a separate file: `ExternalFlow` (external_flow.rs) is the description of a flow, cached and copied, and reads by
//! path; this is one reader's open state. User: wbs-rackio `Reader`.
//!
//! A Ward-Beck ring (ring.header + ring.data) is mapped (`RingMap`, which also keeps the sweep off it). The CBC
//! (Canadian Broadcasting Corporation) continuous layout (`data` + `channels`) keeps its two files open. A writer
//! that makes its ring again writes new files: a head that stands still is asked at most each `LOOK_AGAIN` whether its
//! files are still the ones at the paths, and they are opened again when not. A ring that cannot be held (unborn,
//! shorter than its header says) is read by path as before, and tried again each `TRY_AGAIN`.
//!
//! On an audio thread the keeper (keeper.rs) looks at the files, opens the new ones and closes the old ones. The loop
//! asks at the same times, reads the ring that it holds meanwhile, and takes the new one at its first look after the answer.

use super::*;
use crate::ringmap::{file_id, same_file_as};
use std::path::PathBuf;
use std::sync::{MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// How often a head that stands still is asked whether its ring was made again.
const LOOK_AGAIN: Duration = Duration::from_millis(20);
/// How often a ring that could not be held is tried again.
const TRY_AGAIN: Duration = Duration::from_millis(100);

/// The open files of one ring.
pub(crate) enum Held {
    Native(RingMap),
    Continuous { data: File, channels: File, ids: (u64, u64) },
}

/// Which files a reader holds: ring.header and ring.data, or `data` and `channels`.
#[derive(Clone, Copy)]
pub(crate) enum FileIds {
    Native((u64, u64)),
    Continuous((u64, u64)),
}

impl Held {
    fn ids(&self) -> FileIds {
        match self {
            Held::Native(map) => FileIds::Native(map.ids()),
            Held::Continuous { ids, .. } => FileIds::Continuous(*ids),
        }
    }
}

/// What the keeper found at the paths of a ring.
enum Answer {
    /// The files that the reader holds.
    Same,
    /// Other files, opened.
    Opened(Held),
    /// A ring that cannot be held now.
    Unheld,
    /// No ring.
    Gone,
}

/// A flow, the paths of its files, and the place for the keeper's answer.
pub(crate) struct RingFiles {
    flow: ExternalFlow,
    native_paths: (PathBuf, PathBuf),
    continuous_paths: (PathBuf, PathBuf),
    answer: Mutex<Option<Answer>>,
}

impl RingFiles {
    fn new(flow: ExternalFlow) -> RingFiles {
        let pair = |first: &str, second: &str| (flow.folder.join(first), flow.folder.join(second));
        let (native_paths, continuous_paths) = (pair("ring.header", "ring.data"), pair("data", "channels"));
        RingFiles { flow, native_paths, continuous_paths, answer: Mutex::new(None) }
    }

    fn open(&self) -> Option<Held> {
        if self.flow.is_native() {
            return RingMap::open(&self.flow.folder).map(Held::Native);
        }
        let open = |path: &PathBuf| {
            let file = File::open(path).ok()?;
            let id = file_id(&file.metadata().ok()?);
            Some((file, id))
        };
        open(&self.continuous_paths.0).zip(open(&self.continuous_paths.1))
            .map(|((data, data_id), (channels, channels_id))| Held::Continuous { data, channels, ids: (data_id, channels_id) })
    }

    /// Tells if the files at the paths are still those with `ids`.
    fn are_still(&self, ids: FileIds) -> bool {
        let (paths, ids) = match ids {
            FileIds::Native(ids) => (&self.native_paths, ids),
            FileIds::Continuous(ids) => (&self.continuous_paths, ids),
        };
        same_file_as(&paths.0, ids.0) && same_file_as(&paths.1, ids.1)
    }

    /// Looks for a reader that holds the files with `ids`, and leaves the answer for it. Only the keeper calls it.
    pub(crate) fn answer(&self, ids: Option<FileIds>) {
        let answer = if ids.is_some_and(|ids| self.are_still(ids)) {
            Answer::Same
        } else {
            match self.open() {
                Some(held) => Answer::Opened(held),
                None if self.flow.exists() => Answer::Unheld,
                None => Answer::Gone,
            }
        };
        // An answer that nobody took is closed here, after the lock.
        let _untaken = self.answer.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).replace(answer);
    }
}

#[derive(Default)]
struct State {
    held: Option<Held>,
    tried: Option<Instant>,
    looked: Option<Instant>,
    head: Option<usize>,
    /// There was no ring to hold at the last look.
    gone: bool,
    /// An audio loop asked the keeper to look, and has no answer yet.
    asked: bool,
    /// Since when the keeper finds a ring that cannot be held.
    unheld: Option<Instant>,
    /// Files that the keeper is to close.
    closing: Option<Held>,
}

impl State {
    /// Takes over what the keeper found.
    fn follow(&mut self, answer: Answer) {
        let is_unheld = matches!(answer, Answer::Unheld);
        let held = match answer {
            Answer::Same => return,
            Answer::Opened(held) => Some(held),
            Answer::Unheld | Answer::Gone => None,
        };
        // A ring that cannot be held is one that its writer is making, so there is none yet. One that stays so is read by path.
        self.unheld = if is_unheld { self.unheld.or_else(|| Some(Instant::now())) } else { None };
        self.gone = held.is_none() && self.unheld.is_none_or(|since| since.elapsed() < TRY_AGAIN);
        self.closing = std::mem::replace(&mut self.held, held);
    }
}

/// A flow of another writer, held open by one reader. It gives the flow's facts as the `ExternalFlow` it is made from.
pub struct HeldRing {
    files: Arc<RingFiles>,
    reader_mark: Arc<readers::ReaderMark>,
    /// False: this reader opens no file after `new`, and gives no head once its files are gone (`without_opening`).
    opens: bool,
    /// The reader's own (no other reader takes it): a lock only because a plan of readers is shared between threads.
    state: Mutex<State>,
}

impl std::ops::Deref for HeldRing {
    type Target = ExternalFlow;
    fn deref(&self) -> &ExternalFlow {
        &self.files.flow
    }
}

/// Reads exactly `bytes` at `offset`, without moving a file position where the system can.
pub(crate) fn read_at(file: &File, bytes: &mut [u8], offset: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_exact_at(file, bytes, offset)
    }
    #[cfg(not(unix))]
    {
        use std::io::{Seek, SeekFrom};
        let mut file = file;
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(bytes)
    }
}

impl HeldRing {
    pub fn new(flow: ExternalFlow) -> HeldRing {
        let reader_mark = Arc::new(readers::ReaderMark::new(&flow.folder));
        let held_ring = HeldRing { files: Arc::new(RingFiles::new(flow)), reader_mark, opens: true, state: Mutex::default() };
        held_ring.hold(&mut held_ring.state());
        held_ring
    }

    /// Makes the reader open no file from now on: a ring that its writer makes again, or that goes, then gives no head,
    /// and its user lets this reader go. None when the ring is not held now (unborn, or shorter than it says).
    ///
    /// Why: an audio loop gets its readers from another thread, which opens the ring again
    /// (WardBeckSystems/WBSps.ca-Site-building-tools#64).
    pub fn without_opening(mut self) -> Option<HeldRing> {
        self.opens = false;
        let is_held = self.state().held.is_some();
        is_held.then_some(self)
    }

    /// Gives the reader mark, for the thread that marks in place of the reader (`facts_only` keeps the reader from it).
    pub fn reader_mark(&self) -> Arc<readers::ReaderMark> {
        self.reader_mark.clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Opens the ring's files, unless they are open or were tried a moment ago.
    fn hold(&self, state: &mut State) {
        if state.held.is_some() || !self.opens || state.tried.is_some_and(|tried| tried.elapsed() < TRY_AGAIN) {
            return;
        }
        state.tried = Some(Instant::now());
        state.held = self.files.open();
        state.gone = state.held.is_none() && !self.exists();
    }

    /// The head of the held files: None when the ring's shape is no longer this flow's, or the head cannot be read.
    fn held_head(&self, held: &Held) -> Option<usize> {
        match held {
            Held::Native(map) => self.same_shape(&map.header()).then(|| map.head()),
            Held::Continuous { data, .. } => {
                let mut bytes = [0u8; 8];
                read_at(data, &mut bytes, 0xC8).ok()?;
                Some((u64::from_le_bytes(bytes) % self.buffer_length.max(1) as u64) as usize)
            }
        }
    }

    /// `ExternalFlow::write_head`, from the held files.
    pub fn write_head(&self) -> Option<usize> {
        let state = &mut *self.state();
        if keeper::serves_this_thread() {
            return self.write_head_for_a_loop(state);
        }
        self.hold(state);
        let Some(held) = &state.held else { return if self.opens { self.files.flow.write_head() } else { None } };
        if matches!(held, Held::Native(_)) {
            // Also while the head stands still: a writer that stopped for want of readers starts again.
            self.reader_mark.mark();
        }
        let mut head = self.held_head(held);
        if (head.is_none() || head == state.head) && state.looked.is_none_or(|looked| looked.elapsed() >= LOOK_AGAIN) {
            state.looked = Some(Instant::now());
            if !self.files.are_still(held.ids()) {
                if !self.opens {
                    // The files stay open: the thread that takes this reader back closes them.
                    return None;
                }
                // made again, or removed: open what is at the paths now
                state.held = None;
                state.tried = None;
                self.hold(state);
                head = match &state.held {
                    Some(held) => self.held_head(held),
                    None => self.files.flow.write_head(),
                };
            }
        }
        state.head = head;
        head
    }

    /// `write_head` on an audio thread: the keeper does the file work.
    fn write_head_for_a_loop(&self, state: &mut State) -> Option<usize> {
        self.take_answer(state);
        if state.gone && !self.opens {
            return None;
        }
        let head = match &state.held {
            Some(held) => {
                if matches!(held, Held::Native(_)) {
                    self.reader_mark.mark();
                }
                self.held_head(held)
            }
            None if state.gone => None,
            None => self.files.flow.write_head(),
        };
        let (is_due, every) = match &state.held {
            Some(_) => (head.is_none() || head == state.head, LOOK_AGAIN),
            None if state.gone => (true, LOOK_AGAIN),
            None => (true, TRY_AGAIN),
        };
        if is_due && !state.asked && state.looked.is_none_or(|looked| looked.elapsed() >= every) {
            let request = keeper::Request::Look(self.files.clone(), state.held.as_ref().map(Held::ids));
            if keeper::offer(request).is_ok() {
                (state.asked, state.looked) = (true, Some(Instant::now()));
            }
        }
        state.head = head;
        head
    }

    /// Takes the keeper's answer, when it is there, and gives the keeper the files that it replaces. It never waits.
    fn take_answer(&self, state: &mut State) {
        if state.asked && state.closing.is_none() {
            let answer = match self.files.answer.try_lock() {
                Ok(mut answer) => answer.take(),
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner().take(),
                Err(TryLockError::WouldBlock) => None,
            };
            if let Some(answer) = answer {
                state.asked = false;
                if self.opens {
                    state.follow(answer);
                } else if !matches!(answer, Answer::Same) {
                    // The old files stay open: the thread that takes this reader back closes them.
                    state.gone = true;
                    state.closing = if let Answer::Opened(held) = answer { Some(held) } else { None };
                }
            }
        }
        if let Some(old) = state.closing.take() {
            if let Err(keeper::Request::Close(old)) = keeper::offer(keeper::Request::Close(old)) {
                state.closing = Some(old);
            }
        }
    }

    /// `ExternalFlow::read_planar`, into `out` (one buffer for each channel, kept by the caller). It does not allocate
    /// once the buffers have the capacity.
    pub fn read_planar_into(&self, start: usize, count: usize, out: &mut Vec<Vec<f32>>) {
        let state = &mut *self.state();
        if !keeper::serves_this_thread() {
            self.hold(state);
        } else if state.held.is_none() && state.gone {
            out.clear();
            return;
        }
        let count = count.min(self.buffer_length);
        let Some(held) = &state.held else {
            let planar = self.files.flow.read_planar(start, count);
            out.resize_with(planar.len(), Vec::new);
            for (output_channel, channel) in out.iter_mut().zip(planar) {
                output_channel.clear();
                output_channel.extend_from_slice(&channel);
            }
            return;
        };
        out.resize_with(self.channel_count, Vec::new);
        for (channel, buffer) in out.iter_mut().enumerate() {
            buffer.clear();
            buffer.resize(count, 0.0);
            match held {
                Held::Native(map) => map.read_samples(channel, start, buffer),
                Held::Continuous { channels, .. } => {
                    let buffer_length = self.buffer_length;
                    let (mut position, mut done) = (start % buffer_length, 0);
                    let mut raw = [0u8; 4096];
                    while done < count {
                        let take = (count - done).min(buffer_length - position).min(raw.len() / 4);
                        let bytes = &mut raw[..take * 4];
                        // a frame that cannot be read is silence
                        if read_at(channels, bytes, ((channel * buffer_length + position) * 4) as u64).is_err() {
                            bytes.fill(0);
                        }
                        for (sample, four) in buffer[done..done + take].iter_mut().zip(bytes.chunks_exact(4)) {
                            *sample = f32::from_le_bytes([four[0], four[1], four[2], four[3]]);
                        }
                        done += take;
                        position = (position + take) % buffer_length;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("wbs-mxl-held-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        base
    }

    fn writer(base: &std::path::Path, channels: usize) -> Arc<MxlFlow> {
        let flow = Arc::new(MxlFlow::new(&base.to_string_lossy(), "dom", "wbs-held", "HELD", 48000, channels, 4800, 256, "generator"));
        flow.set_clock_locked(false);
        flow.birth();
        flow
    }

    /// The held ring gives what the path reader gives: the head, the samples across the end of the ring, and None
    /// once the writer made the ring again with another shape.
    #[test]
    fn a_native_ring_held_reads_as_by_path() {
        let base = base("native");
        let flow = writer(&base, 2);
        let external = ExternalFlow::native("wbs-held", "HELD", "dom", PathBuf::from(flow.flow_folder())).expect("ring.header");
        let held = HeldRing::new(external.clone());
        for level in [0.25, 0.5] {
            write_planar(&flow, &[vec![level; 3000], vec![-level; 3000]]);
            assert_eq!(held.write_head(), external.write_head());
            let mut out = Vec::new();
            held.read_planar_into(4700, 400, &mut out);
            assert_eq!(out, external.read_planar(4700, 400));
        }
        drop(flow);
        let again = writer(&base, 3);
        std::thread::sleep(LOOK_AGAIN * 2);
        held.write_head();
        std::thread::sleep(LOOK_AGAIN * 2);
        assert_eq!(held.write_head(), None, "another shape: the reader opens the flow again");
        drop(again);
        let _ = fs::remove_dir_all(&base);
    }

    /// A reader that opens no file gives no head once its writer made the ring again, also with the same shape.
    #[test]
    fn a_ring_without_opening_is_let_go_when_it_is_made_again() {
        let_go_when_made_again("without");
        // The same on an audio thread, where the keeper looks at the files.
        let on_an_audio_thread = std::thread::spawn(|| {
            wbs_common::real_time::declare_audio_thread();
            let_go_when_made_again("without-loop");
        });
        on_an_audio_thread.join().unwrap();
    }

    fn let_go_when_made_again(name: &str) {
        let base = base(name);
        let flow = writer(&base, 1);
        let external = ExternalFlow::native("wbs-held", "HELD", "dom", PathBuf::from(flow.flow_folder())).expect("ring.header");
        let held = HeldRing::new(external.clone()).without_opening().expect("a born ring");
        write_planar(&flow, &[vec![0.5; 100]]);
        assert_eq!(held.write_head(), Some(100));
        let folder = flow.flow_folder().to_string();
        drop(flow);
        // Again when the keeper put a reader mark into it meanwhile.
        while Path::new(&folder).exists() {
            let _ = fs::remove_dir_all(&folder);
        }
        assert!(HeldRing::new(external.clone()).without_opening().is_none(), "no ring to hold");
        let again = writer(&base, 1);
        write_planar(&again, &[vec![0.25; 300]]);
        let started = Instant::now();
        // The head stands still: the files are looked at.
        while held.write_head().is_some() {
            assert!(started.elapsed() < Duration::from_secs(5), "the old ring gives no head");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(HeldRing::new(external).write_head(), Some(300));
        let _ = fs::remove_dir_all(&base);
    }

    /// The CBC layout: the head at 0xC8 of `data`, the planar samples in `channels`, and new files are taken up.
    #[test]
    fn a_continuous_ring_held_follows_new_files() {
        let folder = base("continuous");
        fs::create_dir_all(&folder).unwrap();
        let make = |head: u64, level: f32| {
            let mut data = vec![0u8; 0xC8];
            data.extend_from_slice(&head.to_le_bytes());
            let samples: Vec<u8> = std::iter::repeat_n(level.to_le_bytes(), 2 * 4800).flatten().collect();
            for (name, bytes) in [("data", data), ("channels", samples)] {
                fs::write(folder.join("next"), bytes).unwrap();
                fs::rename(folder.join("next"), folder.join(name)).unwrap();
            }
        };
        make(4800 + 7, 0.5);
        let flow = ExternalFlow { flow_id: "cbc".into(), label: "CBC".into(), domain_id: "dom".into(), channel_count: 2, sample_rate: 48000, quantum: 256, buffer_length: 4800, folder: folder.clone() };
        let held = HeldRing::new(flow.clone());
        assert_eq!((held.write_head(), flow.write_head()), (Some(7), Some(7)));
        let mut out = Vec::new();
        held.read_planar_into(4000, 2000, &mut out);
        assert_eq!(out, flow.read_planar(4000, 2000));
        make(100, 0.125);
        std::thread::sleep(LOOK_AGAIN * 2);
        held.write_head(); // the old head stands still: the files are looked at
        std::thread::sleep(LOOK_AGAIN * 2);
        assert_eq!(held.write_head(), Some(100));
        held.read_planar_into(0, 4, &mut out);
        assert_eq!(out, vec![vec![0.125; 4]; 2]);
        let _ = fs::remove_dir_all(&folder);
    }
}
