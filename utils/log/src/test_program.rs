// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! Is this program a test? A test never uses the folders of the user, however it was started.
//!
//! Why: a test of any crate asks for the default places: the MXL (Media eXchange Layer) rings, tap.json, the log and the
//! settings beside it. Beside a live Tap those are the Tap's own, and a test replaced three of its flows
//! (Ward-Beck-Audio-Tap#64). Cargo gives a library no sign that it is built for another crate's test. The place of the
//! program was the only sign, and a copy of a test in another folder wrote its settings over those of the live Tap. So a
//! program that is somewhere else is looked into: each test has the test runner of Rust in it, whatever its name and place.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The name of a setting of the test runner of Rust (the library `test`), which reads it from the environment: the letters
/// from the last to the first. Why so: this program must not have the name in it, or each program would be a test.
const RUNNER_SETTING_BACKWARDS: &[u8] = b"SDAERHT_TSET_TSUR";
/// The bytes that are read at one time.
const READ_SIZE: usize = 1 << 20;

/// Set by `declare_no_test`.
static NO_TEST: OnceLock<()> = OnceLock::new();

/// Says that this program is no test. The Tap calls it first in its `main`, which no test runs.
///
/// Why: a program that says nothing reads its own file once to find out. The Tap has many processes and a large file.
pub fn declare_no_test() {
    let _ = NO_TEST.set(());
}

/// Says if `executable` is in a folder of Cargo's own: `target/<profile>/deps/<name>-<hash>`, or since the build folder of
/// 2026 `target/<profile>/build/<crate>/<hash>/out/<name>-<hash>`. Why: both layouts are in use (GitHub has the new
/// one), and a program that is run or installed has neither the folder nor the hash in its name.
///
/// An example in the documentation is a program `rust_out` in a folder `rustdoctest…`. It has no test runner in it.
fn cargo_made_for_itself(executable: &Path) -> bool {
    let name = |path: Option<&Path>| path.and_then(|path| path.file_name()).and_then(|file_name| file_name.to_str()).unwrap_or("").to_string();
    let folder = name(executable.parent());
    if folder == "deps" || folder.starts_with("rustdoctest") {
        return true;
    }
    let hash = name(executable.ancestors().nth(2));
    let stem = executable.file_stem().and_then(|file_stem| file_stem.to_str()).unwrap_or("");
    folder == "out" && name(executable.ancestors().nth(4)) == "build" && hash.len() == 16 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) && stem.ends_with(&format!("-{hash}"))
}

/// Says if the program at `executable` has the test runner of Rust in it. An error: the file cannot be read.
pub fn has_test_runner(executable: &Path) -> std::io::Result<bool> {
    let mut wanted = std::hint::black_box(RUNNER_SETTING_BACKWARDS).to_vec();
    wanted.reverse();
    let mut file = File::open(executable)?;
    let mut bytes = Vec::new();
    loop {
        // The end of the part before stays: the name can be across two parts.
        bytes.drain(..bytes.len().saturating_sub(wanted.len() - 1));
        if file.by_ref().take(READ_SIZE as u64).read_to_end(&mut bytes)? == 0 {
            return Ok(false);
        }
        if bytes.windows(wanted.len()).any(|part| part[0] == wanted[0] && part == wanted) {
            return Ok(true);
        }
    }
}

/// Says if this program is a test.
fn is_test() -> bool {
    if NO_TEST.get().is_some() {
        return false;
    }
    let Ok(executable) = std::env::current_exe() else { return false };
    // On Linux the link gives the file of this process also when it was deleted or replaced.
    let file = if cfg!(target_os = "linux") { Path::new("/proc/self/exe") } else { &executable };
    cargo_made_for_itself(&executable) || has_test_runner(file).unwrap_or(false)
}

/// Removes the folders of tests that ended, and one of an older process with the number `me`.
fn remove_ended(all: &Path, me: &str) {
    for folder_entry in fs::read_dir(all).into_iter().flatten().flatten() {
        let name = folder_entry.file_name();
        let ended = if cfg!(target_os = "linux") {
            name.to_str() == Some(me) || !Path::new("/proc").join(&name).exists()
        } else {
            folder_entry.metadata().and_then(|metadata| metadata.modified()).ok().and_then(|modified| modified.elapsed().ok()).is_some_and(|age| age.as_secs() > 86_400)
        };
        if ended {
            let _ = fs::remove_dir_all(folder_entry.path());
        }
    }
}

/// Gives the private folder of this process when it is a test (or a bench of Cargo), else None. The folders of tests that
/// ended are removed.
pub fn test_folder() -> Option<PathBuf> {
    static TEST_FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    TEST_FOLDER
        .get_or_init(|| {
            if !is_test() {
                return None;
            }
            let all = std::env::temp_dir().join("wbs-tests");
            let me = std::process::id().to_string();
            remove_ended(&all, &me);
            let folder = all.join(me);
            let _ = fs::create_dir_all(&folder);
            Some(folder)
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both folders of Cargo are known, and no place of an installed or a built Tap is one (Tap #64).
    #[test]
    fn knows_the_programs_of_cargo() {
        let is = |path: &str| cargo_made_for_itself(Path::new(path));
        assert!(is("/w/target/debug/deps/wbs_log-0123456789abcdef"));
        assert!(is("/w/target/release/build/wbs-a566/ad99c6abf1a3226b/out/wbs_a566-ad99c6abf1a3226b"));
        assert!(is("/w/target/release/build/wbs-a566/ad99c6abf1a3226b/out/wbs_a566-ad99c6abf1a3226b.exe"));
        assert!(is("/tmp/rustdoctestAbCdEf/rust_out"));
        for path in ["/usr/local/bin/ward-beck-audio-tap", "/w/target/release/ward-beck-audio-tap", "/w/target/debug/ward-beck.processes/ward-beck-faders", "/opt/build/tap/1/out/ward-beck-audio-tap"] {
            assert!(!is(path), "{path}");
        }
    }

    /// This test is known by what is in it, so its name and its place do not count. A program that only reads such
    /// settings of its own is no test.
    #[test]
    fn a_test_is_known_by_its_runner() {
        assert!(has_test_runner(&std::env::current_exe().unwrap()).unwrap());
        let file = test_folder().expect("this is a test").join("a-program");
        let mut runner = RUNNER_SETTING_BACKWARDS.to_vec();
        runner.reverse();
        // Across the end of the first part that is read.
        let mut content = vec![b'R'; READ_SIZE - 5];
        content.extend(&runner);
        fs::write(&file, &content).unwrap();
        assert!(has_test_runner(&file).unwrap());
        fs::write(&file, &content[..content.len() - 1]).unwrap();
        assert!(!has_test_runner(&file).unwrap());
        fs::write(&file, RUNNER_SETTING_BACKWARDS).unwrap();
        assert!(!has_test_runner(&file).unwrap(), "a program with this module in it is no test");
        assert!(has_test_runner(Path::new("/no/such/program")).is_err());
    }
}
