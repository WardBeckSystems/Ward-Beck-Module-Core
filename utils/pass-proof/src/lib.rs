// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The proof of an audio pass, for tests only (a dev-dependency, as wbs-golden).
//!
//! - [`Counting`] and [`watch`] (watch.rs): what one thread allocates, frees and opens while a test watches it. A warm
//!   pass of an audio worker must do none of the three.
//! - [`TestClock`], [`Noise`] and [`Recording`] (recording.rs): a run that gives the same blocks each time, and the bytes
//!   that the worker wrote in it, so that a change of the worker is compared with the worker before it.
//!
//! Why: an audio thread that asks the allocator or the file system for something waits for as long as they take
//! (WardBeckSystems/WBSps.ca-Site-building-tools#64). Each worker proves it with the same few lines.

mod recording;
mod watch;
pub use recording::{Noise, Recording, TestClock};
pub use watch::{watch, Counting, Found};
