// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The keeper: one thread of the process that does the file work of the audio loops: it touches the reader marks
//! (readers.rs), and it looks at, opens and closes the rings of other writers (held.rs).
//!
//! Why a separate file: an audio loop must open no file and free no memory (WardBeckSystems/WBSps.ca-Site-building-tools#132).
//! It hands the work over here. It never waits: when the line is busy or full, the loop asks again at its next pass.
//!
//! Only a thread that said that it is an audio thread (`wbs_common::real_time`) hands its work over. Each other reader
//! does its own, at once, as before. The keeper sleeps while nobody asks.

use crate::held::{FileIds, Held, RingFiles};
use crate::readers;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::thread::Thread;

/// Work for the keeper.
pub(crate) enum Request {
    /// Touch this reader mark.
    Mark(Arc<Path>),
    /// Look if the files of a ring are still the ones that its reader holds (None: it holds none), and answer it.
    Look(Arc<RingFiles>, Option<FileIds>),
    /// Close these files.
    Close(Held),
}

/// The room of the line. Why: an audio loop must not make the list longer. Each reader has at most three requests in it.
const ROOM: usize = 4096;

static LINE: Mutex<Vec<Request>> = Mutex::new(Vec::new());
/// The thread (None: the system refused it, so each reader does its own work).
static THREAD: OnceLock<Option<Thread>> = OnceLock::new();

/// Starts the keeper, when it does not run yet. Every maker of a reader calls it, before an audio loop has the reader.
pub(crate) fn start() {
    THREAD.get_or_init(|| {
        LINE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).reserve_exact(ROOM);
        match std::thread::Builder::new().name("mxl-keeper".into()).spawn(run) {
            Ok(handle) => Some(handle.thread().clone()),
            Err(error) => {
                wbs_log::error("mxl", &format!("no keeper thread, so the audio loops open their own files: {error}"));
                None
            }
        }
    });
}

/// Tells if the calling thread hands its file work over: it is an audio thread, and the keeper runs.
pub(crate) fn serves_this_thread() -> bool {
    wbs_common::real_time::is_audio_thread() && THREAD.get().is_some_and(Option::is_some)
}

/// Hands `request` to the keeper, or gives it back when the line is busy or full. It does not wait and does not allocate.
// The request comes back as it is: a box for it would be an allocation.
#[allow(clippy::result_large_err)]
pub(crate) fn offer(request: Request) -> Result<(), Request> {
    let mut line = match LINE.try_lock() {
        Ok(line) => line,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => return Err(request),
    };
    if line.len() >= ROOM.min(line.capacity()) {
        return Err(request);
    }
    line.push(request);
    drop(line);
    if let Some(Some(thread)) = THREAD.get() {
        thread.unpark();
    }
    Ok(())
}

/// Does the requests as they come. It does not return.
fn run() {
    let mut work = Vec::with_capacity(ROOM);
    loop {
        // Only the swap is under the lock: the two lists keep their room.
        std::mem::swap(&mut *LINE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()), &mut work);
        if work.is_empty() {
            std::thread::park();
        }
        for request in work.drain(..) {
            match request {
                Request::Mark(path) => readers::touch(&path),
                Request::Look(files, ids) => files.answer(ids),
                Request::Close(held) => drop(held),
            }
        }
    }
}
