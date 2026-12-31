// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! Looks through folders for the files that have an address.

use crate::{identity_of, Address};
use std::path::{Path, PathBuf};

/// The most folders inside each other that are looked into, as in SPROCKETS.
const MOST_DEPTH: usize = 8;
/// The endings of the files that can have a UUID (Universally Unique Identifier).
const ENDINGS: [&str; 6] = ["wav", "wave", "bwf", "rf64", "bw64", "flac"];

/// What a search found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Search {
    /// The files with the address, in the order of the folders. More than one: copies of one file.
    pub files: Vec<PathBuf>,
    /// The files with the address that the import put into its quarantine.
    pub quarantined: Vec<PathBuf>,
    /// The folders that are not there now, such as those of a drive that is not connected.
    pub absent: Vec<PathBuf>,
}

/// Finds the files under `folders` that have this address, by what the files say and not by their names.
pub fn find(address: &Address, folders: &[PathBuf]) -> Search {
    let mut search = Search::default();
    for folder in folders {
        if !folder.is_dir() {
            search.absent.push(folder.clone());
            continue;
        }
        let mut files = Vec::new();
        files_under(folder, MOST_DEPTH, &mut files);
        files.sort();
        for file in files {
            let Some(identity) = identity_of(&file).filter(|identity| identity.address == *address) else { continue };
            let list = if identity.is_quarantined { &mut search.quarantined } else { &mut search.files };
            // One folder can be inside another.
            if !list.contains(&file) {
                list.push(file);
            }
        }
    }
    search
}

/// Adds the files under `folder`. It does not follow links, so it cannot go in circles.
fn files_under(folder: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let (Ok(kind), path) = (entry.file_type(), entry.path()) else { continue };
        if kind.is_dir() && depth > 0 {
            files_under(&path, depth - 1, files);
        } else if kind.is_file() && path.extension().is_some_and(|ending| ENDINGS.iter().any(|known| ending.eq_ignore_ascii_case(known))) {
            files.push(path);
        }
    }
}
