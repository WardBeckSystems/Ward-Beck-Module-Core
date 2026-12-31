// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! A saved list of files that follows its files when they move.
//!
//! A program of the Tap (the carts, the loops, the video player) keeps each file as a text, its **track**: the path from the
//! folder of its library, with `/` between the folders, or a whole path when the file is somewhere else. In the memory of
//! the program a track is one of two things:
//!
//! - a path, and the file there is the right one;
//! - the address itself, when the file is not found. So another file at the old place is never taken for it.
//!
//! On the disk the list of the paths stays as it always was, and [`ASSETS`] stands beside it: for each path its address, or
//! null. An older Tap reads the paths and does not see the rest. When it saves the list, the addresses are gone, and they
//! come back at the next start of a Tap that knows them.
//!
//! `open` and `follow` look only at files of this computer. `ask` asks the asset catalogue, which can take minutes.

use crate::{ask, identity_of, Address, Answer};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The name of the list of the addresses in a saved file.
pub const ASSETS: &str = "assets";

/// The tracks that have another text now: the old one, and the new one.
pub type Followed = BTreeMap<String, String>;

/// Where a file was that is not found.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    track: String,
    /// Another file was there when it was last looked at.
    is_taken: bool,
}

impl Place {
    fn look(folder: &Path, track: &str) -> Place {
        Place { track: track.into(), is_taken: folder.join(track).is_file() }
    }
}

/// Which address each track has. One value belongs to one library folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct References {
    /// The address of each track that is a path.
    known: BTreeMap<String, Address>,
    /// The files that are not found: where each one was last.
    places: BTreeMap<Address, Place>,
    /// What the catalogue said of a file that is not found.
    reasons: BTreeMap<Address, String>,
}

/// Gives the address of the file at `path`. A file in the quarantine of an import has none here: it is not to be played.
fn address_at(path: &Path) -> Option<Address> {
    identity_of(path).filter(|identity| !identity.is_quarantined).map(|identity| identity.address)
}

/// Gives the address that is saved for the path at `place` of the list. Somebody can have edited the file by hand: then the places
/// do not fit any more, and an address counts only when the whole list has one address for this path.
fn saved_address(assets: &Value, place: usize, path: &str) -> Option<Address> {
    let of = |asset: &Value| (asset["track"] == path).then(|| Address::parse(asset["address"].as_str()?)).flatten();
    of(&assets[place]).or_else(|| {
        let all: BTreeSet<Address> = assets.as_array().into_iter().flatten().filter_map(of).collect();
        if all.len() == 1 { all.into_iter().next() } else { None }
    })
}

/// Gives `path` as a track of the library in `folder`. None: its name is no Unicode text, which a saved list cannot keep.
fn track_of(folder: &Path, path: &Path) -> Option<String> {
    let inside = path.strip_prefix(folder).ok().map(Path::to_path_buf).or_else(|| path.strip_prefix(folder.canonicalize().ok()?).ok().map(Path::to_path_buf));
    match inside {
        Some(inside) => inside.components().map(|part| part.as_os_str().to_str()).collect::<Option<Vec<_>>>().map(|parts| parts.join("/")),
        None => path.to_str().map(String::from),
    }
}

impl References {
    /// Gives the tracks of a saved list. `assets` is what stood beside it. An old list has none: then each file that has a UUID (Universally
    /// Unique Identifier) gets its address here, and the others keep their paths.
    pub fn open(&mut self, folder: &Path, paths: &[String], assets: &Value) -> Vec<String> {
        paths.iter().enumerate().map(|(place, path)| self.open_one(folder, path, saved_address(assets, place, path))).collect()
    }

    /// Opens a saved list as `open` does, and looks for the files that are not at their places in the library, whose files are `library`.
    pub fn load<'text>(&mut self, folder: &Path, paths: &[String], assets: &Value, library: impl Iterator<Item = &'text str>) -> Vec<String> {
        let mut tracks = self.open(folder, paths, assets);
        if tracks.iter().any(|track| Address::parse(track).is_some()) {
            let followed = self.follow(folder, library, tracks.iter().map(String::as_str));
            tracks.iter_mut().for_each(|track| rename(&followed, track));
        }
        tracks
    }

    fn open_one(&mut self, folder: &Path, path: &str, address: Option<Address>) -> String {
        if path.is_empty() {
            return String::new();
        }
        let there = address_at(&folder.join(path));
        match address {
            Some(address) if there.as_ref() != Some(&address) => {
                self.places.insert(address.clone(), Place::look(folder, path));
                address.to_string()
            }
            _ => {
                self.note(path, there);
                path.into()
            }
        }
    }

    /// A person picks the file at `track`, which has this address now. Gives the tracks that have another text now: the other entries
    /// of the list that have this path, when they mean the file that was there before.
    #[must_use]
    pub fn pick(&mut self, track: &str, address: Option<Address>) -> Followed {
        let before = self.known.get(track).filter(|before| Some(*before) != address.as_ref()).cloned();
        self.note(track, address);
        let Some(before) = before else { return Followed::new() };
        self.places.insert(before.clone(), Place { track: track.into(), is_taken: true });
        Followed::from([(track.into(), before.to_string())])
    }

    /// Notes which address the file of a track has.
    fn note(&mut self, track: &str, address: Option<Address>) {
        match address {
            Some(address) => self.known.insert(track.into(), address),
            None => self.known.remove(track),
        };
    }

    /// Looks again at each track after the library was read again: `library` has the paths of its files. Gives the tracks that have
    /// another text now. It asks nobody: `ask` is for the files that are still not found.
    pub fn follow<'library, 'text>(&mut self, folder: &Path, library: impl Iterator<Item = &'library str>, tracks: impl Iterator<Item = &'text str>) -> Followed {
        let mut here: BTreeMap<Address, String> = BTreeMap::new();
        for path in library {
            if let Some(address) = address_at(&folder.join(path)) {
                here.entry(address).or_insert_with(|| path.into());
            }
        }
        let mut followed = Followed::new();
        for track in tracks.filter(|track| !track.is_empty()).collect::<BTreeSet<_>>() {
            let there = address_at(&folder.join(track));
            let Some(address) = Address::parse(track).or_else(|| self.known.get(track).cloned()) else {
                self.note(track, there);
                continue;
            };
            if there.as_ref() == Some(&address) {
                continue;
            }
            // Where it was last can be outside the library: on a drive that is connected again.
            let back = || self.places.get(&address).map(|place| &place.track).filter(|place| address_at(&folder.join(place)).as_ref() == Some(&address));
            let new = match here.get(&address).or_else(back).cloned() {
                Some(path) => self.found(&address, path),
                None => {
                    let last = self.places.get(&address).map_or(track, |place| &place.track);
                    self.places.insert(address.clone(), Place::look(folder, last));
                    address.to_string()
                }
            };
            self.known.remove(track);
            if new != track {
                followed.insert(track.into(), new);
            }
        }
        followed
    }

    fn found(&mut self, address: &Address, track: String) -> String {
        self.places.remove(address);
        self.reasons.remove(address);
        self.known.insert(track.clone(), address.clone());
        track
    }

    /// Asks the asset catalogue for each of `tracks` that is not found. Gives the tracks that have another text now, and false when
    /// the catalogue could not tell, so that asking again later makes sense.
    pub fn ask<'text>(&mut self, folder: &Path, tracks: impl Iterator<Item = &'text str>) -> (Followed, bool) {
        self.ask_with(folder, tracks, ask)
    }

    pub(crate) fn ask_with<'text>(&mut self, folder: &Path, tracks: impl Iterator<Item = &'text str>, ask: impl Fn(&Address) -> Answer) -> (Followed, bool) {
        let mut followed = Followed::new();
        let lost: BTreeMap<Address, &str> = tracks.filter_map(|track| Some((Address::parse(track)?, track))).collect();
        for (address, track) in lost {
            let reason = match ask(&address) {
                Answer::Found(path) => match track_of(folder, &path) {
                    Some(new) => {
                        followed.insert(track.into(), self.found(&address, new));
                        continue;
                    }
                    None => format!("it is at {}, and that name is not Unicode text", path.display()),
                },
                Answer::NotFound(reason) => reason,
                Answer::Unknown(reason) => {
                    self.reasons.insert(address, reason);
                    // The others would wait for the same.
                    return (followed, false);
                }
            };
            self.reasons.insert(address, reason);
        }
        (followed, true)
    }

    /// Takes what a copy of this value found while the program went on: the copy does not know what was picked since then.
    pub fn absorb(&mut self, copy: References, followed: &Followed) {
        for old in followed.keys() {
            self.known.remove(old);
            if let Some(address) = Address::parse(old) {
                self.places.remove(&address);
                self.reasons.remove(&address);
            }
        }
        for (track, address) in copy.known {
            self.known.entry(track).or_insert(address);
        }
        self.places.extend(copy.places);
        self.reasons.extend(copy.reasons);
    }

    /// Gives what a saved list keeps of `tracks`: the paths, and what goes into [`ASSETS`]. Null: no track has an address.
    pub fn saved(&self, tracks: &[String]) -> (Vec<String>, Value) {
        let (mut paths, mut assets) = (Vec::new(), Vec::new());
        for track in tracks {
            let address = Address::parse(track);
            let path = address.as_ref().map_or(track.as_str(), |address| self.places.get(address).map_or("", |place| &place.track));
            let address = address.as_ref().or_else(|| self.known.get(track));
            assets.push(address.map_or(Value::Null, |address| json!({"track": path, "address": address.to_string()})));
            paths.push(path.to_string());
        }
        let assets = if assets.iter().all(Value::is_null) { Value::Null } else { Value::Array(assets) };
        (paths, assets)
    }

    /// Gives the path to show for a track: where the file was last, when it is not found.
    pub fn shown<'text>(&'text self, track: &'text str) -> &'text str {
        Address::parse(track).and_then(|address| self.places.get(&address)).map_or(track, |place| &place.track)
    }

    /// Gives the address of a track. None: its file has no UUID (Universally Unique Identifier), or the track is not of this list.
    pub fn address(&self, track: &str) -> Option<Address> {
        Address::parse(track).or_else(|| self.known.get(track).cloned())
    }

    /// Tells why a track cannot be played. None: its file was found when it was last looked at.
    /// It reads no disk.
    pub fn problem(&self, track: &str) -> Option<String> {
        let address = Address::parse(track)?;
        let place = self.places.get(&address).map_or("", |place| &place.track);
        let there = if self.places.get(&address).is_some_and(|place| place.is_taken) { ", and the file there now is another one: pick it again to use it" } else { "" };
        let reason = self.reasons.get(&address).filter(|reason| !reason.is_empty()).map_or(String::new(), |reason| format!(" ({reason})"));
        Some(format!("not found: it was last at {place}{there}{reason}"))
    }
}

/// Gives `track` its other text, when it has one in `followed`.
pub fn rename(followed: &Followed, track: &mut String) {
    if let Some(new) = followed.get(track.as_str()) {
        track.clone_from(new);
    }
}

/// Puts `text` into the file at `path`: a new file beside it takes its place. So a full disk or a program that stops leaves the old
/// one whole. It does not wait for the disk: a program can call it while its audio waits for the same lock.
pub fn replace_file(path: &Path, text: &str) -> Result<(), String> {
    // A link stays a link: the file that it leads to is replaced.
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut new: PathBuf = path.clone();
    new.as_mut_os_string().push(format!(".{}.new", std::process::id()));
    let write = || {
        // Somebody protected it. The change of its name would go past that.
        if path.metadata().is_ok_and(|metadata| metadata.permissions().readonly()) {
            return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        }
        let mut file = std::fs::File::create(&new)?;
        file.write_all(text.as_bytes())?;
        if let Ok(metadata) = path.metadata() {
            file.set_permissions(metadata.permissions())?;
        }
        std::fs::rename(&new, &path)
    };
    write().map_err(|error| {
        let _ = std::fs::remove_file(&new);
        format!("{}: {error}", path.display())
    })
}
