// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The tests: files are made, moved and replaced in a folder that goes away.

use super::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const TAKE: &str = "019b7212-0000-7000-8000-000000000001";
const OTHER: &str = "019b7212-0000-7000-8000-000000000002";

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let folder = std::env::temp_dir().join(format!("wbs-asset-address-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Folder(folder.canonicalize().unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    fn wave(&self, name: &str, uuid: Option<&str>) -> PathBuf {
        let path = self.path(name);
        std::fs::write(&path, wave(b"RIFF", uuid)).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Makes a small WAVE file with its audio before the iXML chunk, as some makers write it.
fn wave(form: &[u8; 4], uuid: Option<&str>) -> Vec<u8> {
    let ixml = uuid.map_or(String::new(), |uuid| format!("<BWFXML><FILE_UID>{uuid}</FILE_UID></BWFXML>"));
    let mut bytes = [&form[..], &[0; 4], b"WAVE"].concat();
    let is_long = form != b"RIFF";
    if is_long {
        bytes.extend([&b"ds64"[..], &16u32.to_le_bytes(), &0u64.to_le_bytes(), &3u64.to_le_bytes()].concat());
    }
    bytes.extend([&b"data"[..], &(if is_long { u32::MAX } else { 3 }).to_le_bytes(), &[1, 2, 3, 0]].concat());
    bytes.extend([&b"iXML"[..], &(ixml.len() as u32).to_le_bytes(), ixml.as_bytes()].concat());
    bytes
}

fn address(uuid: &str) -> Address {
    Address::of_uuid(uuid).unwrap()
}

fn texts(tracks: &[&str]) -> Vec<String> {
    tracks.iter().map(|track| track.to_string()).collect()
}

/// Opens a list in a program that has just started.
fn opened(folder: &Folder, paths: &[String], assets: &Value) -> (References, Vec<String>) {
    let mut references = References::default();
    let tracks = references.open(&folder.0, paths, assets);
    (references, tracks)
}

fn follow(references: &mut References, folder: &Folder, library: &[&str], tracks: &[String]) -> Followed {
    references.follow(&folder.0, library.iter().copied(), tracks.iter().map(String::as_str))
}

#[test]
fn an_address_has_one_form() {
    let whole = format!("urn:uuid:{TAKE}");
    for text in [whole.clone(), whole.to_uppercase()] {
        assert_eq!(Address::parse(&text).unwrap().to_string(), whole);
    }
    assert_eq!(address(TAKE).uuid(), TAKE);
    for text in ["", TAKE, "urn:uuid:", "urn:uuid:é", "jingle.wav", "urn:uuid:00000000-0000-0000-0000-000000000000", "urn:uuid:019b7212x0000-7000-8000-000000000001", "urn:uuid:019b7212-0000-7000-8000-00000000000g"] {
        assert_eq!(Address::parse(text), None, "{text}");
    }
}

#[test]
fn each_kind_of_file_says_its_address() {
    let folder = Folder::new("identity");
    let identity = |path: &Path| identity_of(path).map(|identity| (identity.address, identity.is_quarantined));
    assert_eq!(identity(&folder.wave("a.wav", Some(TAKE))), Some((address(TAKE), false)));
    assert_eq!(identity(&folder.wave("none.wav", None)), None);
    assert_eq!(identity(&folder.wave("maker.wav", Some("AAAA1234"))), None);
    for form in [b"RF64", b"BW64"] {
        let path = folder.path("long.wav");
        std::fs::write(&path, wave(form, Some(TAKE))).unwrap();
        assert_eq!(identity(&path), Some((address(TAKE), false)));
        std::fs::remove_file(&path).unwrap();
    }
    let comment = format!("file_uid={TAKE}");
    let comments = [&3u32.to_le_bytes()[..], b"wbs", &2u32.to_le_bytes(), &5u32.to_le_bytes(), b"A=1=2", &(comment.len() as u32).to_le_bytes(), comment.as_bytes()].concat();
    let flac = [b"fLaC", &[0u8, 0, 0, 2, 9, 9][..], &[0x84, 0, 0, comments.len() as u8], &comments].concat();
    let path = folder.path("copy.flac");
    std::fs::write(&path, &flac).unwrap();
    assert_eq!(identity(&path), Some((address(TAKE), false)));
    assert_eq!(flac_comments(&path).unwrap()[0], ("A".to_string(), "1=2".to_string()));
    // A file that is cut short or damaged has no address, and stops nobody.
    for length in 0..flac.len() {
        std::fs::write(&path, &flac[..length]).unwrap();
        assert_eq!(identity(&path), None, "{length}");
    }
    assert_eq!(identity(&folder.0), None);
    assert_eq!(identity(&folder.0.join("absent.wav")), None);
}

/// Writes the record that the import leaves beside a file.
fn record(path: &Path, uuid: &str, state: &str) {
    let checksum: String = <sha2::Sha256 as sha2::Digest>::digest(std::fs::read(path).unwrap()).iter().map(|byte| format!("{byte:02x}")).collect();
    let text = json!({"schema": "wbs-ingest/1", "state": state, "asset": {"uuid": uuid, "file_sha256": checksum}}).to_string();
    std::fs::write(format!("{}.json", path.display()), text).unwrap();
}

#[test]
fn an_imported_file_has_the_address_of_its_record_until_another_file_takes_its_place() {
    let folder = Folder::new("record");
    let path = folder.wave("foreign.wav", None);
    record(&path, TAKE, "imported");
    assert_eq!(identity_of(&path), Some(Identity { address: address(TAKE), is_quarantined: false }));
    std::fs::write(&path, b"something else that is longer than before, and no WAVE file").unwrap();
    assert_eq!(identity_of(&path), None);
    // The UUID (Universally Unique Identifier) in this file was refused, because other audio had it already.
    let path = folder.wave("refused.wav", Some(OTHER));
    record(&path, TAKE, "quarantined");
    assert_eq!(identity_of(&path), Some(Identity { address: address(TAKE), is_quarantined: true }));
    let search = find(&address(TAKE), &[folder.0.clone(), folder.0.join("no drive")]);
    assert_eq!(search, Search { files: vec![], quarantined: vec![path], absent: vec![folder.0.join("no drive")] });
}

#[test]
fn copies_are_found_by_what_the_files_say() {
    let folder = Folder::new("search");
    let (first, second) = (folder.wave("b/c/renamed.WAV", Some(TAKE)), folder.wave("a.wav", Some(TAKE)));
    folder.wave("take.wav", Some(OTHER));
    folder.wave("notes.txt", Some(TAKE));
    // One folder is inside the other, and gives nothing twice.
    assert_eq!(find(&address(TAKE), &[folder.0.clone(), folder.0.join("b")]).files, [second, first]);
}

#[test]
fn an_old_list_loads_and_gets_its_addresses() {
    let folder = Folder::new("old-list");
    folder.wave("take.wav", Some(TAKE));
    folder.wave("plain.wav", None);
    let old = texts(&["take.wav", "", "plain.wav", "gone.wav"]);
    let (references, tracks) = opened(&folder, &old, &Value::Null);
    assert_eq!(tracks, old);
    let (paths, assets) = references.saved(&tracks);
    // The paths stay as an old Tap reads them.
    assert_eq!((paths, &assets), (old, &json!([{"track": "take.wav", "address": format!("urn:uuid:{TAKE}")}, null, null, null])));
    assert_eq!(references.saved(&texts(&["plain.wav"])).1, Value::Null);
}

#[test]
fn a_moved_file_is_found_again_in_the_library() {
    let folder = Folder::new("moved");
    let path = folder.wave("take.wav", Some(TAKE));
    let (mut references, tracks) = opened(&folder, &texts(&["take.wav"]), &Value::Null);
    let (paths, assets) = references.saved(&tracks);
    std::fs::rename(path, folder.path("night/new name.wav")).unwrap();
    // While the program runs.
    let moved = Followed::from([("take.wav".to_string(), "night/new name.wav".to_string())]);
    assert_eq!(follow(&mut references, &folder, &["night/new name.wav"], &tracks), moved);
    assert_eq!(references.saved(&texts(&["night/new name.wav"])).1[0]["address"], format!("urn:uuid:{TAKE}"));
    // After a start of the program.
    let (mut references, tracks) = opened(&folder, &paths, &assets);
    assert_eq!(tracks, [format!("urn:uuid:{TAKE}")]);
    assert_eq!(references.shown(&tracks[0]), "take.wav");
    let followed = follow(&mut references, &folder, &["night/new name.wav"], &tracks);
    assert_eq!(followed[&tracks[0]], "night/new name.wav");
    assert_eq!(References::default().load(&folder.0, &paths, &assets, ["night/new name.wav"].into_iter()), ["night/new name.wav"]);
    assert_eq!(references.problem("night/new name.wav"), None);
}

#[test]
fn a_drive_that_is_connected_again_brings_its_files_back() {
    let (library, drive) = (Folder::new("drive-library"), Folder::new("drive"));
    let path = drive.wave("take.wav", Some(TAKE));
    let place = path.to_str().unwrap().to_string();
    std::fs::rename(&path, drive.0.join("away")).unwrap();
    let (mut references, tracks) = opened(&library, &[place.clone()], &json!([{"track": place, "address": format!("urn:uuid:{TAKE}")}]));
    assert_eq!(follow(&mut references, &library, &[], &tracks), Followed::new());
    std::fs::rename(drive.0.join("away"), &path).unwrap();
    assert_eq!(follow(&mut references, &library, &[], &tracks)[&tracks[0]], place);
}

#[test]
fn another_file_at_the_old_place_is_not_taken_for_it() {
    for other in [Some(OTHER), None] {
        let folder = Folder::new(if other.is_some() { "replaced" } else { "replaced-without" });
        folder.wave("take.wav", Some(TAKE));
        let (mut references, tracks) = opened(&folder, &texts(&["take.wav"]), &Value::Null);
        let saved = references.saved(&tracks);
        std::fs::remove_file(folder.0.join("take.wav")).unwrap();
        folder.wave("take.wav", other);
        let lost = format!("urn:uuid:{TAKE}");
        assert_eq!(follow(&mut references, &folder, &["take.wav"], &tracks)["take.wav"], lost);
        let (again, tracks) = opened(&folder, &saved.0, &saved.1);
        assert_eq!(tracks, [lost.clone()]);
        assert!(again.problem(&lost).unwrap().contains("another one: pick it again"));
        // The reference is saved as it was, beside one to the new file at the same place.
        assert_eq!(references.pick("take.wav", other.map(address)), Followed::new());
        let both = references.saved(&[lost.clone(), "take.wav".into()]);
        assert_eq!(both.0, ["take.wav", "take.wav"]);
        assert_eq!((&both.1[0]["address"], &both.1[1]["address"]), (&json!(lost), &other.map_or(Value::Null, |uuid| json!(format!("urn:uuid:{uuid}")))));
        let (_, tracks) = opened(&folder, &both.0, &both.1);
        assert_eq!(tracks, if other.is_some() { texts(&[&lost, "take.wav"]) } else { texts(&[&lost, &lost]) });
    }
}

#[test]
fn a_list_edited_by_hand_keeps_the_addresses_that_are_clear() {
    let folder = Folder::new("by-hand");
    let assets = json!([{"track": "a.wav", "address": format!("urn:uuid:{TAKE}")}, {"track": "b.wav", "address": format!("urn:uuid:{OTHER}")}, {"track": "b.wav", "address": format!("urn:uuid:{TAKE}")}]);
    // A line was put in before the others. `b.wav` has two addresses, and nothing says which one is meant.
    let (_, tracks) = opened(&folder, &texts(&["new.wav", "a.wav", "c.wav", "b.wav"]), &assets);
    assert_eq!(tracks, [texts(&["new.wav"]), vec![format!("urn:uuid:{TAKE}")], texts(&["c.wav", "b.wav"])].concat());
    for wrong in [json!("text"), json!([1, "x", {"track": "a.wav", "address": 7}]), json!({"track": "a.wav"})] {
        assert_eq!(opened(&folder, &texts(&["a.wav"]), &wrong).1, ["a.wav"]);
    }
}

#[test]
fn the_catalogue_is_asked_for_what_the_library_does_not_have() {
    let (library, recordings) = (Folder::new("ask-library"), Folder::new("ask-recordings"));
    let path = recordings.wave("take.wav", Some(TAKE));
    let saved = json!([{"track": "take.wav", "address": format!("urn:uuid:{TAKE}")}]);
    let (mut references, tracks) = opened(&library, &texts(&["take.wav"]), &saved);
    let lost = tracks[0].clone();
    let ask = |references: &mut References, answer: Answer| references.ask_with(&library.0, tracks.iter().map(String::as_str), |asked| {
        assert_eq!(*asked, address(TAKE));
        answer.clone()
    });
    assert_eq!(ask(&mut references, Answer::Unknown("it starts".into())), (Followed::new(), false));
    assert_eq!(references.problem(&lost).unwrap(), "not found: it was last at take.wav (it starts)");
    // Nothing is forgotten: the drive can come back.
    assert_eq!(ask(&mut references, Answer::NotFound(String::new())), (Followed::new(), true));
    assert_eq!(references.saved(&tracks), (texts(&["take.wav"]), saved));
    let mut copy = references.clone();
    let (followed, is_complete) = ask(&mut copy, Answer::Found(path.clone()));
    assert_eq!((followed[&lost].as_str(), is_complete), (path.to_str().unwrap(), true));
    // A person picked another file while the catalogue looked.
    assert_eq!(references.pick("picked.wav", Some(address(OTHER))), Followed::new());
    references.absorb(copy, &followed);
    let (paths, assets) = references.saved(&[followed[&lost].clone(), "picked.wav".into()]);
    assert_eq!((paths[0].as_str(), &assets[0]["address"], &assets[1]["address"]), (path.to_str().unwrap(), &json!(lost), &json!(format!("urn:uuid:{OTHER}"))));
    // A path inside the library is kept from its folder, with the same sign on every computer.
    let inside = library.wave("a/b.wav", Some(TAKE));
    let mut again = opened(&library, &texts(&["take.wav"]), &assets_of(TAKE)).0;
    assert_eq!(ask(&mut again, Answer::Found(inside)).0[&lost], "a/b.wav");
}

fn assets_of(uuid: &str) -> Value {
    json!([{"track": "take.wav", "address": format!("urn:uuid:{uuid}")}])
}

#[test]
fn without_a_catalogue_the_answer_is_not_known() {
    assert!(matches!(ask(&address(TAKE)), Answer::Unknown(_)));
}

#[test]
fn a_file_is_replaced_as_a_whole() {
    let folder = Folder::new("replace");
    let path = folder.path("list.json");
    replace_file(&path, "first").unwrap();
    replace_file(&path, "second").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
    assert!(replace_file(&folder.0.join("no folder/list.json"), "x").is_err());
    let mut permissions = path.metadata().unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).unwrap();
    assert!(replace_file(&path, "third").is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
    assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 1, "nothing is left beside it");
}

/// The catalogue is in a program that starts later than the one that asks.
#[test]
fn a_seeker_asks_again_until_everything_is_told() {
    static SEEKER: Seeker = Seeker::new();
    static ROUNDS: std::sync::Mutex<Vec<bool>> = std::sync::Mutex::new(Vec::new());
    let seek = || SEEKER.seek("test-seek", || Some((PathBuf::new(), References::default(), if ROUNDS.lock().unwrap().len() < 2 { vec![format!("urn:uuid:{TAKE}")] } else { vec![] })), |_, references, followed| {
        assert!(followed.is_empty());
        ROUNDS.lock().unwrap().push(references.problem(&format!("urn:uuid:{TAKE}")).unwrap().contains("does not run"));
    });
    let wait = |rounds: usize| (0..500).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        ROUNDS.lock().unwrap().len() == rounds
    });
    seek();
    assert!(wait(1));
    // It waits now. Another call does not start a second one: it ends the wait.
    seek();
    assert!(wait(2));
    assert_eq!(*ROUNDS.lock().unwrap(), [true, true]);
}

/// The file was replaced, and a person picks the new one before the program looked again. The other entries mean the old one.
#[test]
fn a_pick_changes_only_its_own_entry() {
    let folder = Folder::new("pick");
    folder.wave("take.wav", Some(TAKE));
    let (mut references, _) = opened(&folder, &texts(&["take.wav"]), &Value::Null);
    assert_eq!(references.pick("take.wav", Some(address(TAKE))), Followed::new());
    let lost = format!("urn:uuid:{TAKE}");
    assert_eq!(references.pick("take.wav", Some(address(OTHER)))["take.wav"], lost);
    assert!(references.problem(&lost).unwrap().contains("another one"));
    assert_eq!(references.saved(&[lost, "take.wav".into()]).1[1]["address"], format!("urn:uuid:{OTHER}"));
}
