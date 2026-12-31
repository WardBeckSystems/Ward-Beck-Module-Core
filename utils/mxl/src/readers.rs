// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The reader mark: a reader of a Ward-Beck ring touches the file `read.stamp` beside it, at most one time each second.
//! A writer that makes sound only for its readers (PLACE.STAGE's places) looks at the file's time.
//!
//! Why a separate file: "who reads this flow" is one job, apart from the reads (read.rs, held.rs, ringmap.rs). A flow
//! stays born for the life of its process, so "born" cannot say that a flow is used: one look kept a place running
//! until the Tap stopped (Ward-Beck-Audio-Tap#38). A file works across the processes of a split Tap, and the ring header
//! keeps its layout.
//!
//! A look inside `facts_only` leaves no mark: a monitor that samples every flow must not keep every writer at work.
//! A reader outside this crate (another program) leaves none either: `WBS_RINGS_EAGER=1` is for it.

use super::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// The name of the reader mark in a flow folder. Why: the sweep removes it with the ring, and a writer reads its time.
pub(crate) const READ_STAMP: &str = "read.stamp";
/// The time between two marks of one reader. Why: an audio loop looks at the head each millisecond.
const MARK_EVERY: Duration = Duration::from_secs(1);

/// The mark of one reader of one flow folder.
pub struct ReaderMark {
    path: PathBuf,
    /// The milliseconds after `started` of the last mark, plus one (0: no mark yet).
    marked: AtomicU64,
}

/// The start of this process's marks. Why: an `Instant` does not fit in an atomic.
fn elapsed_milliseconds() -> u64 {
    static STARTED: OnceLock<Instant> = OnceLock::new();
    STARTED.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Sets the time of the mark file at `path` to now. Errors are ignored (a folder that is gone).
pub(crate) fn touch(path: &Path) {
    if let Ok(file) = wbs_common::open_options_without_links().write(true).create(true).truncate(false).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

impl ReaderMark {
    /// Gives the mark of one reader of the flow in `folder`. It touches no file.
    pub(crate) fn new(folder: &Path) -> ReaderMark {
        ReaderMark { path: folder.join(READ_STAMP), marked: AtomicU64::new(0) }
    }

    /// Marks that this reader reads now. It does not allocate, but once a second it opens the mark file: an audio loop
    /// lets another thread call it (wbs_rackio opener.rs).
    pub fn mark(&self) {
        if facts_only_now() {
            return;
        }
        let now = elapsed_milliseconds();
        let marked = self.marked.load(Ordering::Relaxed);
        if marked != 0 && now.saturating_sub(marked) < MARK_EVERY.as_millis() as u64 {
            return;
        }
        self.marked.store(now, Ordering::Relaxed);
        touch(&self.path);
    }
}

/// Marks a read of the flow in `folder` for a reader that keeps no state (`ExternalFlow`).
pub(crate) fn mark_folder(folder: &Path) {
    if facts_only_now() {
        return;
    }
    static MARKED: Mutex<Option<HashMap<PathBuf, Instant>>> = Mutex::new(None);
    {
        let mut marked = MARKED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let marked = marked.get_or_insert_with(Default::default);
        if marked.get(folder).is_some_and(|marked_at| marked_at.elapsed() < MARK_EVERY) {
            return;
        }
        if marked.len() > 4096 {
            marked.clear();
        }
        marked.insert(folder.to_path_buf(), Instant::now());
    }
    touch(&folder.join(READ_STAMP));
}

impl MxlFlow {
    /// Marks that a reader in this process reads the flow now (nothing for an unborn flow, which has no folder).
    ///
    /// Why: a module that reads an engine flow is a reader like any other (wbs-rackio `Reader`).
    pub fn mark_read(&self) {
        if self.is_born() {
            self.reader_mark.mark();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A birth counts as a read, the mark ages out, a reader in another process marks again, and a look for the facts
    /// leaves no mark. Why: Ward-Beck-Audio-Tap#38: a place retires after its last reader.
    #[test]
    fn a_read_marks_and_a_look_does_not() {
        let base = std::env::temp_dir().join(format!("wbs-mxl-readers-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        // new_unborn: with the test feature of another crate, `new` gives a born flow.
        let flow = MxlFlow::new_unborn(&base.to_string_lossy(), "dom", "wbs-flow-read", "READ", 48000, 1, 4800, 256, "rack");
        flow.set_clock_locked(false);
        let stamp = Path::new(flow.flow_folder()).join(READ_STAMP);
        flow.mark_read();
        assert!(!stamp.exists(), "unborn: no folder to mark");
        flow.birth();
        let read_within = |keep: Duration| fs::metadata(&stamp).and_then(|metadata| metadata.modified()).is_ok_and(|marked| marked.elapsed().map_or(true, |age| age < keep));
        assert!(read_within(Duration::from_secs(10)), "the want that made it");
        let short = Duration::from_millis(100);
        let age = || std::thread::sleep(Duration::from_millis(150));
        let external = ExternalFlow::native("wbs-flow-read", "READ", "dom", PathBuf::from(flow.flow_folder())).expect("ring.header");
        age();
        assert!(!read_within(short), "nobody read since");
        facts_only(|| {
            external.write_head();
            external.read_planar(0, 16);
            HeldRing::new(external.clone()).write_head();
            flow.mark_read();
        });
        assert!(!read_within(short), "a look for the facts leaves no mark");
        HeldRing::new(external.clone()).write_head();
        assert!(read_within(short), "a held reader of another process");
        age();
        external.write_head();
        assert!(read_within(short), "a reader by path");
        age();
        RingMap::open(Path::new(&flow.flow_folder())).expect("ring").head();
        assert!(read_within(short), "a mapped reader");
        let _ = fs::remove_dir_all(&base);
    }
}
