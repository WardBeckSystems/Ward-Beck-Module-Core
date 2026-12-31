// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! Which address a file has.
//!
//! - A WAVE file has its UUID (Universally Unique Identifier) in the iXML chunk, as `FILE_UID`. A FLAC (Free Lossless Audio
//!   Codec) file has it in a comment of the same name. SPROCKETS writes both.
//! - A file that was imported can have its UUID only in the record beside it (`<name>.json`, WardBeckSystems/WBSps.ca-Site-building-tools#144).
//!   The record counts only when its checksum is that of the file: else another file took the place.
//! - Every other file has no address.

use crate::Address;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// The name of the UUID in an iXML chunk and in the comments of a FLAC file.
const IDENTIFIER: &str = "FILE_UID";
/// The kind of the record of an import.
const IMPORT_SCHEMA: &str = "wbs-ingest/1";
/// The longest metadata that is read. Why: a damaged size must not fill the memory.
const MOST_METADATA: u64 = 16 << 20;
/// The most chunks of a WAVE file. Why: a file of zeros would give a chunk for every eight of them.
const MOST_CHUNKS: usize = 1000;
/// The size that says: the size is in the chunk `ds64`.
const SIZE_IS_ELSEWHERE: u64 = u32::MAX as u64;
/// The kind of the comments among the metadata of a FLAC file, and the bit that marks the last metadata.
const FLAC_COMMENTS: u8 = 4;
const FLAC_LAST: u8 = 0x80;
/// The most files that are remembered.
const MOST_KNOWN: usize = 100_000;

/// What a file is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub address: Address,
    /// The import put the file into its quarantine. It is not to be played.
    pub is_quarantined: bool,
}

/// The size and the time of the last change of a file.
type Stamp = (u64, Option<SystemTime>);

fn stamp(path: &Path) -> Option<Stamp> {
    path.metadata().ok().filter(std::fs::Metadata::is_file).map(|metadata| (metadata.len(), metadata.modified().ok()))
}

fn record_path(path: &Path) -> PathBuf {
    let mut text = path.as_os_str().to_owned();
    text.push(".json");
    text.into()
}

/// Gives what the file at `path` is. None: there is no file, or it has no UUID.
///
/// It reads the headers. An imported file whose record has another UUID than the file is read as a whole, once. The answer is
/// remembered until the file or its record changes.
pub fn identity_of(path: &Path) -> Option<Identity> {
    type Known = HashMap<PathBuf, ((Stamp, Option<Stamp>), Option<Identity>)>;
    static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
    let known = || KNOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = (stamp(path)?, stamp(&record_path(path)));
    if let Some((_, identity)) = known().as_ref().and_then(|known| known.get(path)).filter(|(then, _)| *then == now) {
        return identity.clone();
    }
    let identity = read(path, now.1.is_some());
    let mut known = known();
    let known = known.get_or_insert_default();
    if known.len() >= MOST_KNOWN {
        known.clear();
    }
    known.insert(path.to_path_buf(), (now, identity.clone()));
    identity
}

fn read(path: &Path, has_record: bool) -> Option<Identity> {
    let embedded = embedded(path);
    let record = if has_record { read_record(path) } else { None };
    if let Some((identity, checksum)) = record {
        if embedded.as_ref() == Some(&identity.address) || file_checksum(path).as_deref() == Some(checksum.as_str()) {
            return Some(identity);
        }
    }
    embedded.map(|address| Identity { address, is_quarantined: false })
}

/// Reads the record of an import. None: there is none, or the JSON (JavaScript Object Notation) file is something else, such as the
/// sidecar of SPROCKETS.
fn read_record(path: &Path) -> Option<(Identity, String)> {
    let mut text = String::new();
    File::open(record_path(path)).ok()?.take(MOST_METADATA).read_to_string(&mut text).ok()?;
    let record: Value = serde_json::from_str(&text).ok()?;
    if record["schema"] != IMPORT_SCHEMA {
        return None;
    }
    let address = Address::of_uuid(record["asset"]["uuid"].as_str()?)?;
    Some((Identity { address, is_quarantined: record["state"] == "quarantined" }, record["asset"]["file_sha256"].as_str()?.to_ascii_lowercase()))
}

/// Gives the SHA-256 (Secure Hash Algorithm, 256 bits) of the whole file.
fn file_checksum(path: &Path) -> Option<String> {
    let (mut file, mut checksum, mut bytes) = (File::open(path).ok()?, Sha256::new(), vec![0u8; 1 << 20]);
    loop {
        match file.read(&mut bytes).ok()? {
            0 => return Some(checksum.finalize().iter().map(|byte| format!("{byte:02x}")).collect()),
            count => checksum.update(&bytes[..count]),
        }
    }
}

/// Gives the address that the file has inside.
fn embedded(path: &Path) -> Option<Address> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let mut form = [0u8; 12];
    file.read_exact(&mut form).ok()?;
    if &form[..4] == b"fLaC" {
        let comments = flac_comments(path).ok()?;
        return comments.iter().find(|(name, _)| name.eq_ignore_ascii_case(IDENTIFIER)).and_then(|(_, text)| Address::of_uuid(text));
    }
    if ![b"RIFF", b"RF64", b"BW64"].iter().any(|known| form[..4] == known[..]) || &form[8..] != b"WAVE" {
        return None;
    }
    wave_identifier(&mut file).and_then(|text| Address::of_uuid(&text))
}

fn metadata(file: &mut impl Read, length: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(length.min(MOST_METADATA)).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Walks the chunks of a WAVE file to the iXML chunk, and gives its `FILE_UID`.
fn wave_identifier(file: &mut (impl Read + Seek)) -> Option<String> {
    let (mut position, mut long_size) = (12u64, None);
    for _ in 0..MOST_CHUNKS {
        let mut header = [0u8; 8];
        file.read_exact(&mut header).ok()?;
        let mut length = u64::from(u32::from_le_bytes([header[4], header[5], header[6], header[7]]));
        match &header[..4] {
            b"iXML" => {
                let bytes = metadata(file, length)?;
                let text = String::from_utf8_lossy(&bytes);
                let (_, after) = text.split_once("<FILE_UID>")?;
                return Some(after.split_once("</FILE_UID>")?.0.trim().to_string());
            }
            b"ds64" => long_size = metadata(file, length.min(16))?.get(8..16).and_then(|bytes| bytes.try_into().ok()).map(u64::from_le_bytes),
            b"data" if length == SIZE_IS_ELSEWHERE => length = long_size?,
            _ => {}
        }
        position = position.checked_add(8)?.checked_add(length)?.checked_add(length % 2)?;
        file.seek(SeekFrom::Start(position)).ok()?;
    }
    None
}

/// Gives the comments of the FLAC file at `path`, each with its name (RFC (Request for Comments) 9639, section 8.6).
pub fn flac_comments(path: &Path) -> Result<Vec<(String, String)>, String> {
    let damaged = || format!("{}: not a FLAC file, or a damaged one", path.display());
    let mut file = BufReader::new(File::open(path).map_err(|error| format!("{}: {error}", path.display()))?);
    let mut form = [0u8; 4];
    file.read_exact(&mut form).ok().filter(|()| &form == b"fLaC").ok_or_else(damaged)?;
    loop {
        let mut header = [0u8; 4];
        file.read_exact(&mut header).map_err(|_| damaged())?;
        let length = u32::from_be_bytes([0, header[1], header[2], header[3]]);
        if header[0] & !FLAC_LAST == FLAC_COMMENTS {
            return metadata(&mut file, u64::from(length)).and_then(|bytes| comments_in(&bytes)).ok_or_else(damaged);
        }
        if header[0] & FLAC_LAST != 0 {
            return Ok(Vec::new());
        }
        file.seek_relative(i64::from(length)).map_err(|_| damaged())?;
    }
}

/// Reads the comments: the name of the program, then each comment, every text after its length.
fn comments_in(mut bytes: &[u8]) -> Option<Vec<(String, String)>> {
    let number = |bytes: &mut &[u8]| bytes.split_off(..4).and_then(|bytes| bytes.try_into().ok()).map(|bytes| u32::from_le_bytes(bytes) as usize);
    let program = number(&mut bytes)?;
    bytes.split_off(..program)?;
    let count = number(&mut bytes)?;
    let mut comments = Vec::new();
    for _ in 0..count {
        let length = number(&mut bytes)?;
        let text = String::from_utf8_lossy(bytes.split_off(..length)?);
        comments.extend(text.split_once('=').map(|(name, text)| (name.to_string(), text.to_string())));
    }
    Some(comments)
}
