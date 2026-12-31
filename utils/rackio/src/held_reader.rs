// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! `HeldReader`: an opened input that the opener thread (opener.rs) handed to an audio loop. A read opens no file and
//! allocates nothing: the reader brings its own buffers, and leaves its reader mark to the opener thread.
//!
//! Why a separate file: this is the side of the audio loop; opener.rs is the side that opens and closes
//! (WardBeckSystems/WBSps.ca-Site-building-tools#64).

use crate::{Reader, MAXIMUM_BLOCK};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// What the audio loop and the opener thread tell each other about one reader.
#[derive(Default)]
pub(crate) struct Notes {
    /// The audio loop looked at the reader since the last reader mark.
    pub(crate) looked: AtomicBool,
    /// The flow is no longer the one under its id, or its ring is gone.
    pub(crate) let_go: AtomicBool,
}

/// An opened input with its read position and its buffers.
pub struct HeldReader {
    reader: Reader,
    cursor: usize,
    /// One buffer for each channel, with room for `MAXIMUM_BLOCK` frames.
    block: Vec<Vec<f32>>,
    pub(crate) notes: Arc<Notes>,
}

impl HeldReader {
    /// Makes the reader ready for an audio loop: an engine flow gets its ring now, and the ring of another writer is
    /// held. None when there is no ring to read. It allocates and opens files: never on the audio thread.
    pub fn new(reader: Reader) -> Option<HeldReader> {
        let reader = match reader {
            Reader::Own(flow) => {
                // A read is a want, and its birth writes files (wbs_mxl birth.rs).
                flow.birth();
                if flow.is_let_go() {
                    return None;
                }
                Reader::Own(flow)
            }
            Reader::Ext(ring) => Reader::Ext(Box::new(ring.without_opening()?)),
        };
        let block = (0..reader.channels()).map(|_| Vec::with_capacity(MAXIMUM_BLOCK)).collect();
        let mut held = HeldReader { reader, cursor: 0, block, notes: Arc::default() };
        held.start_at_head();
        Some(held)
    }

    /// The reader itself, for what does not change: the label, the channels, the rate.
    pub fn reader(&self) -> &Reader {
        &self.reader
    }

    /// Gives the write head, or None once the flow was let go.
    pub fn head(&self) -> Option<usize> {
        if self.is_let_go() {
            return None;
        }
        self.notes.looked.store(true, Ordering::Relaxed);
        // `facts_only`: no reader mark here, which opens a file. The opener thread marks.
        let head = wbs_mxl::facts_only(|| self.reader.head());
        if head.is_none() {
            self.notes.let_go.store(true, Ordering::Relaxed);
        }
        head
    }

    /// Tells if the audio loop must give this reader back: its writer closed the flow, made it again or took it away.
    ///
    /// Why: a read of a closed flow makes its files again at the old size, under the new writer.
    pub fn is_let_go(&self) -> bool {
        self.notes.let_go.load(Ordering::Relaxed) || matches!(&self.reader, Reader::Own(flow) if flow.is_let_go())
    }

    /// Goes to the write head. Why: what came before is old audio.
    pub fn start_at_head(&mut self) {
        self.cursor = self.head().unwrap_or(self.cursor);
    }

    /// Gives the number of new frames, at most `MAXIMUM_BLOCK` (None: the flow was let go). A reader that is further
    /// behind jumps ahead.
    pub fn available(&mut self) -> Option<usize> {
        let head = self.head()?;
        let ring_length = self.reader.ring_length().max(1);
        let available = (head + ring_length - self.cursor) % ring_length;
        if available > MAXIMUM_BLOCK {
            self.cursor = (head + ring_length - MAXIMUM_BLOCK) % ring_length;
        }
        Some(available.min(MAXIMUM_BLOCK))
    }

    /// Lets all but the newest `frame_count` frames go. Why: what waited in an input while it was not the clock is old
    /// audio.
    pub fn keep(&mut self, frame_count: usize) {
        if let Some(head) = self.head() {
            let ring_length = self.reader.ring_length().max(1);
            self.cursor = (head + ring_length - frame_count.min(ring_length)) % ring_length;
        }
    }

    /// Reads the next `count` frames of each channel, and adds silence up to `length` frames. The block stays until the
    /// next read. It waits first while nothing needs the Tap, as each read does.
    pub fn read(&mut self, count: usize, length: usize) -> &[Vec<f32>] {
        let (reader, block) = (&self.reader, &mut self.block);
        wbs_mxl::facts_only(|| reader.read_into(self.cursor, count, block));
        self.cursor = (self.cursor + count) % self.reader.ring_length().max(1);
        for channel in block.iter_mut() {
            channel.resize(length, 0.0);
        }
        &self.block
    }

    /// Gives the block of the last `read`.
    pub fn block(&self) -> &[Vec<f32>] {
        &self.block
    }
}
