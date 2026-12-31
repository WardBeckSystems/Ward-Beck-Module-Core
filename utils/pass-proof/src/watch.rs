// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! What a thread allocates, frees and opens while a test watches it.
//!
//! How: the test program sets [`Counting`] as its allocator. On Linux this file also holds the C functions `open`,
//! `open64`, `openat` and `openat64`: the linker takes them before those of the C library, so that each file open of the
//! test program comes here first, and goes on to the system as it came. [`watch`] opens `/dev/null` before each look, and
//! fails when that open or an allocation is not seen: a proof that sees nothing must not pass.
//!
//! With `WBS_PASS_PROOF_TRACE=1` the first few finds of each watch are printed with the calls that led to them.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// What a watched thread did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The new pieces of memory, and the pieces that were made larger or smaller.
    pub allocations: usize,
    /// The pieces of memory given back.
    pub releases: usize,
    /// The files opened (Linux only; elsewhere always 0).
    pub file_opens: usize,
}

impl Found {
    /// A thread that did none of the three.
    pub const NOTHING: Found = Found { allocations: 0, releases: 0, file_opens: 0 };
}

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static FOUND: Cell<Found> = const { Cell::new(Found::NOTHING) };
    /// The finds that may still be printed.
    static TRACES: Cell<usize> = const { Cell::new(0) };
}

/// Counts one find, when this thread is watched.
fn count(what: &str, add: impl FnOnce(&mut Found)) {
    // `try_with`: a thread that ends still frees memory after its own storage is gone.
    let watched = WATCHING.try_with(|watching| watching.replace(false)).unwrap_or(false);
    if !watched {
        return;
    }
    let mut found = FOUND.get();
    add(&mut found);
    FOUND.set(found);
    if TRACES.get() > 0 {
        TRACES.set(TRACES.get() - 1);
        eprintln!("{what} at:\n{}", std::backtrace::Backtrace::force_capture());
    }
    WATCHING.set(true);
}

/// The system allocator, with a count for the thread that is watched. A test program sets it:
/// `#[global_allocator] static ALLOCATOR: wbs_pass_proof::Counting = wbs_pass_proof::Counting;`
pub struct Counting;

// SAFETY: each call goes to the system allocator as it came. A zeroed allocation comes through the first function.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count("an allocation", |found| found.allocations += 1);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count("a release", |found| found.releases += 1);
        System.dealloc(pointer, layout)
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count("a new size", |found| found.allocations += 1);
        System.realloc(pointer, layout, size)
    }
}

/// The C functions that open a file. The mode is a variable argument in C; on the 64-bit Linux systems it comes in the
/// same register as a fixed one.
// Why the allow: these stand in for the C library's own functions, with the variable mode argument as a fixed one (see
// above); a newer compiler refuses that by default. An older one does not know the lint.
#[cfg(target_os = "linux")]
#[allow(unknown_lints, invalid_runtime_symbol_definitions)]
mod file_opens {
    use libc::{c_char, c_int, c_uint, AT_FDCWD};

    fn open_at(folder: c_int, path: *const c_char, flags: c_int, mode: c_uint) -> c_int {
        super::count("a file open", |found| found.file_opens += 1);
        // SAFETY: the arguments go to the system as the caller gave them; the call sets errno (the C error number).
        unsafe { libc::syscall(libc::SYS_openat, folder, path, flags, mode) as c_int }
    }

    #[no_mangle]
    extern "C" fn open(path: *const c_char, flags: c_int, mode: c_uint) -> c_int {
        open_at(AT_FDCWD, path, flags, mode)
    }
    #[no_mangle]
    extern "C" fn open64(path: *const c_char, flags: c_int, mode: c_uint) -> c_int {
        open_at(AT_FDCWD, path, flags | libc::O_LARGEFILE, mode)
    }
    #[no_mangle]
    extern "C" fn openat(folder: c_int, path: *const c_char, flags: c_int, mode: c_uint) -> c_int {
        open_at(folder, path, flags, mode)
    }
    #[no_mangle]
    extern "C" fn openat64(folder: c_int, path: *const c_char, flags: c_int, mode: c_uint) -> c_int {
        open_at(folder, path, flags | libc::O_LARGEFILE, mode)
    }
}

/// Runs `work` and gives what this thread allocated, freed and opened in it. Other threads are not counted.
///
/// It fails when the counts do not work in this test program: no [`Counting`] allocator, or file opens that do not come
/// through this file.
pub fn watch(work: impl FnOnce()) -> Found {
    let check = look(0, || {
        drop(std::hint::black_box(Box::new(1u64)));
        let _ = std::hint::black_box(std::fs::File::open("/dev/null"));
    });
    assert!(check.allocations > 0 && check.releases > 0, "the test program must set wbs_pass_proof::Counting as its allocator");
    assert!(check.file_opens == 1 || !cfg!(target_os = "linux"), "the file opens of this test program are not seen");
    look(if std::env::var_os("WBS_PASS_PROOF_TRACE").is_some() { 3 } else { 0 }, work)
}

/// Counts what `work` does, and prints the first `traces` finds.
fn look(traces: usize, work: impl FnOnce()) -> Found {
    TRACES.set(traces);
    FOUND.set(Found::NOTHING);
    WATCHING.set(true);
    work();
    WATCHING.set(false);
    FOUND.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    #[test]
    fn a_pass_that_reuses_its_buffer_is_found_clean() {
        let mut buffer: Vec<f32> = Vec::with_capacity(64);
        assert_eq!(watch(|| buffer.resize(64, 1.0)), Found::NOTHING);
    }

    #[test]
    fn an_allocation_a_release_and_a_file_open_are_found() {
        assert_eq!(watch(|| std::mem::forget(std::hint::black_box(vec![1u8; 32]))), Found { allocations: 1, ..Found::NOTHING });
        let piece = vec![1u8; 32];
        assert_eq!(watch(|| drop(piece)), Found { releases: 1, ..Found::NOTHING });
        #[cfg(target_os = "linux")]
        assert_eq!(watch(|| drop(std::fs::File::open("/dev/zero"))).file_opens, 1);
    }

    #[test]
    fn another_thread_is_not_counted() {
        let (ask, asked) = std::sync::mpsc::sync_channel::<()>(1);
        let (answer, answered) = std::sync::mpsc::sync_channel::<()>(1);
        let other = std::thread::spawn(move || {
            asked.recv().expect("asked");
            drop(std::hint::black_box(vec![1u8; 32]));
            answer.send(()).expect("answered");
        });
        ask.send(()).expect("sent");
        // The other thread allocates while this one is watched.
        assert_eq!(watch(|| while !other.is_finished() { std::hint::spin_loop() }), Found::NOTHING);
        answered.recv().expect("done");
    }
}
