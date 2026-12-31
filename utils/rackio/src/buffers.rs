// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! `Buffers`: the channels of one block that an audio loop keeps from pass to pass, so that a pass with fewer or more
//! channels or frames allocates nothing (WardBeckSystems/WBSps.ca-Site-building-tools#64).
//!
//! Why a separate type: a `Vec` of channels that is made shorter frees the channels it lets go, and allocates them again
//! on the next wide block.

use crate::MAXIMUM_BLOCK;

/// The channels of one block, with room for `MAXIMUM_BLOCK` frames in each.
pub struct Buffers<Sample> {
    channels: Vec<Vec<Sample>>,
}

impl<Sample: Copy + Default> Buffers<Sample> {
    /// Makes room for `width` channels.
    pub fn new(width: usize) -> Buffers<Sample> {
        let mut buffers = Buffers { channels: Vec::new() };
        buffers.make_room(width);
        buffers
    }

    fn make_room(&mut self, width: usize) {
        if self.channels.len() < width {
            self.channels.resize_with(width, || Vec::with_capacity(MAXIMUM_BLOCK));
        }
    }

    /// Gives `width` silent channels of `frame_count` frames. It allocates only for more channels or frames than it has
    /// room for.
    pub fn silent(&mut self, width: usize, frame_count: usize) -> &mut [Vec<Sample>] {
        self.make_room(width);
        let channels = &mut self.channels[..width];
        for channel in channels.iter_mut() {
            channel.clear();
            channel.resize(frame_count, Sample::default());
        }
        channels
    }

    /// Gives the first `width` channels as they are.
    pub fn first(&self, width: usize) -> &[Vec<Sample>] {
        &self.channels[..width]
    }

    /// Gives the first `width` channels as they are, to change them.
    pub fn first_mutable(&mut self, width: usize) -> &mut [Vec<Sample>] {
        &mut self.channels[..width]
    }
}
