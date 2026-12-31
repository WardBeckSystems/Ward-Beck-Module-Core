// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The address of an asset, which does not depend on its place (WardBeckSystems/WBSps.ca-Site-building-tools#149).
//!
//! - The address is `urn:uuid:<UUID>` (RFC (Request for Comments) 9562), made from the UUID (Universally Unique Identifier) of the
//!   file. The documents of the asset catalogue have the same form. It has no folder, no drive and no computer in it, so it
//!   is the same on Linux, macOS and Windows.
//! - identity.rs: which address a file has. A file without a UUID has none, and its path stays its only name.
//! - search.rs: the files under some folders that have an address.
//! - ask.rs: asks the asset catalogue of the Tap where a file is now (`GET /api/catalogue?address=`).
//! - references.rs: a saved list of files (`carts.json`, `loops.json` and others) that follows its files when they move.
//! - seeker.rs: the thread that asks the catalogue for the files of a list that are not found, and asks again.
//!
//! Everything here reads the disk, and some of it waits for another process: never call it on an audio thread.

mod ask;
mod identity;
mod references;
mod search;
mod seeker;

pub use ask::{ask, Answer};
pub use identity::{flac_comments, identity_of, Identity};
pub use references::{rename, replace_file, Followed, References, ASSETS};
pub use search::{find, Search};
pub use seeker::Seeker;

use std::fmt;

/// What an address starts with.
const START: &str = "urn:uuid:";
/// Where the UUID has its dashes, and its length.
const DASHES: [usize; 4] = [8, 13, 18, 23];
const UUID_LENGTH: usize = 36;

/// The address of an asset.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Address(String);

impl Address {
    /// Makes the address of the asset with this UUID. None: the text is no UUID, or it is the one of only zeros.
    pub fn of_uuid(text: &str) -> Option<Address> {
        let text = text.trim().to_ascii_lowercase();
        let is_right = |(place, letter): (usize, u8)| if DASHES.contains(&place) { letter == b'-' } else { letter.is_ascii_hexdigit() };
        let is_uuid = text.len() == UUID_LENGTH && text.bytes().enumerate().all(is_right);
        (is_uuid && text.bytes().any(|letter| !matches!(letter, b'0' | b'-'))).then_some(Address(text))
    }

    /// Reads `urn:uuid:…`. None: the text is something else, such as a path.
    pub fn parse(text: &str) -> Option<Address> {
        let start = text.get(..START.len()).filter(|start| start.eq_ignore_ascii_case(START))?;
        Address::of_uuid(&text[start.len()..])
    }

    /// Gives the UUID alone.
    pub fn uuid(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Address {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(formatter, "{START}{}", self.0)
    }
}

#[cfg(test)]
mod tests;
