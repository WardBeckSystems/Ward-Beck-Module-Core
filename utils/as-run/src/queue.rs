// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The queue between the players and the writer.
//!
//! Why the channel of the standard library: with a fixed size it has all its memory from the start, `try_send` takes no
//! lock while the receiver does not sleep in it, and the writer never does: it looks with `try_recv` and sleeps elsewhere.

use crate::Note;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Mutex, OnceLock, PoisonError};

/// The notes that the queue holds. A key that stops and starts every cart and every row at once makes about a hundred.
pub const CAPACITY: usize = 512;

static QUEUE: OnceLock<SyncSender<Note>> = OnceLock::new();
static LOST: AtomicU64 = AtomicU64::new(0);
static STOPPING: AtomicBool = AtomicBool::new(false);
static WRITER: OnceLock<fn()> = OnceLock::new();
/// The players of this program and the folders of their libraries.
static PLAYERS: Mutex<Vec<(&'static str, PathBuf)>> = Mutex::new(Vec::new());

/// Names the function that starts the writer. The host calls it before the players start.
pub fn provide_writer(start: fn()) {
    let _ = WRITER.set(start);
}

/// Tells that `player` is in this program, with the folder that its files are named from. It starts the writer, once. Not for
/// the audio pass.
pub fn open(player: &'static str, folder: PathBuf) {
    let is_first = {
        let mut players = PLAYERS.lock().unwrap_or_else(PoisonError::into_inner);
        let is_first = players.is_empty();
        players.retain(|(known, _)| *known != player);
        players.push((player, folder));
        is_first
    };
    if let Some(start) = WRITER.get().filter(|_| is_first) {
        start();
    }
}

/// Gives the folder of the library of `player`.
pub fn folder_of(player: &str) -> Option<PathBuf> {
    PLAYERS.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(known, _)| *known == player).map(|(_, folder)| folder.clone())
}

/// Makes the queue and gives its end to the writer. None: there is a writer already.
pub fn attach() -> Option<Receiver<Note>> {
    let (sender, receiver) = sync_channel(CAPACITY);
    QUEUE.set(sender).ok().map(|()| receiver)
}

/// Gives a note to the writer, and never waits. A note that finds no room is counted as lost.
pub(crate) fn tell(note: Note) {
    if let Some(queue) = QUEUE.get() {
        if queue.try_send(note).is_err() {
            LOST.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Gives how many notes found no room since the program started.
pub fn lost() -> u64 {
    LOST.load(Ordering::Relaxed)
}

/// Asks each player to tell the end of what it plays, in its next pass. The writer calls it when the program stops.
pub fn ask_to_stop() {
    STOPPING.store(true, Ordering::Release);
}

/// Tells whether the program stops. From then on no start is told.
pub fn is_stopping() -> bool {
    STOPPING.load(Ordering::Acquire)
}
