// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The tests of opener.rs and held_reader.rs. The test does the looks of the thread itself, so that it sets the pace.

use super::*;
use crate::MAXIMUM_BLOCK;
use std::sync::MutexGuard;
use wbs_mxl::{write_planar, ExternalFlow, HeldRing};
use wbs_pass_proof::{watch, Counting, Found};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Keeps the list of registered flows for one test at a time, and its rings away from a running Audio Tap.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    lock(&ALONE)
}

fn base() -> String {
    std::env::temp_dir().join(format!("wbs-rackio-opener-{}", std::process::id())).to_string_lossy().into_owned()
}

/// Gives a flow that its writer has not registered.
fn flow(name: &str, channels: usize) -> Arc<MxlFlow> {
    let flow = Arc::new(MxlFlow::new_unborn(&base(), "dom", name, "NAME", 48_000, channels, 480_000, 256, "rack"));
    flow.set_clock_locked(false);
    flow
}

fn registered(name: &str, channels: usize) -> Arc<MxlFlow> {
    let flow = flow(name, channels);
    wbs_mxl::register_flow(flow.clone());
    flow
}

/// Meets one time and gives what came for place 0.
fn met(opener: &mut Opener) -> Option<HeldReader> {
    let mut taken = None;
    opener.meet(|_, reader| {
        taken = Some(reader);
        None
    });
    taken
}

/// Notes the calls of the clerk.
#[derive(Default)]
struct Noting {
    calls: Vec<Vec<(usize, bool)>>,
    refuse: bool,
}

impl Clerk for Noting {
    fn settle(&mut self, tried: &mut [Tried]) {
        self.calls.push(tried.iter().map(|entry| (entry.place, entry.reader.is_some())).collect());
        if self.refuse {
            tried.iter_mut().for_each(|entry| entry.reader = None);
        }
    }
}

#[test]
fn a_wanted_flow_is_opened_by_the_look_and_read_by_the_loop() {
    let _alone = alone();
    let source = registered("opener-first", 2);
    let (mut opener, mut clerk, now) = (Opener::new(1), Noting::default(), Instant::now());
    let desk = opener.desk();
    opener.want(0, "opener-first", Instant::now());
    assert!(met(&mut opener).is_none(), "the loop opens nothing itself");
    assert_eq!(desk.look(now, &mut clerk), Some(ROUND));
    assert!(source.is_born(), "the look gave it its ring");
    write_planar(&source, &[vec![0.1; 10], vec![0.1; 10]]); // between the opening and the pass: old audio
    let mut reader = met(&mut opener).expect("opened");
    assert_eq!(reader.available(), Some(0));
    write_planar(&source, &[vec![0.5; 100], vec![0.25; 100]]);
    assert_eq!(reader.available(), Some(100));
    let block = reader.read(100, 120);
    assert_eq!((block.len(), block[0][99], block[1][99], block[1][100], block[1].len()), (2, 0.5, 0.25, 0.0, 120));
    assert_eq!(reader.available(), Some(0));
    assert_eq!(clerk.calls, vec![vec![(0, true)]]);
    wbs_mxl::unregister_flow("opener-first");
}

/// A recorder loses nothing that came after the opening, and nothing moves when a pass went by without the reader.
#[test]
fn a_reader_starts_where_it_was_opened() {
    let _alone = alone();
    let source = registered("opener-kept", 1);
    for passes_gone_by in 0..3 {
        let (mut opener, mut clerk) = (Opener::new(1), ());
        let desk = opener.desk();
        opener.want(0, "opener-kept", Instant::now());
        assert!(met(&mut opener).is_none());
        desk.look(Instant::now(), &mut clerk);
        for pass in 0..=passes_gone_by {
            write_planar(&source, &[vec![0.1 * f64::from(pass + 1); 240]]);
            if pass < passes_gone_by {
                let held = desk.clone();
                let _mail = lock(&held.mail); // the thread holds the mailbox: the loop goes on without it
                assert!(met(&mut opener).is_none());
            }
        }
        let mut reader = met(&mut opener).expect("opened");
        reader.start_where_opened(240);
        assert_eq!(reader.available(), Some(240), "{passes_gone_by} passes went by");
        assert_eq!(reader.read(240, 240)[0][0], (0.1 * f64::from(passes_gone_by + 1)) as f32);
        write_planar(&source, &[vec![0.5; 9600]]);
        assert_eq!(reader.available_up_to(96_000), Some(9600), "more than one block");
        assert_eq!(reader.available(), Some(MAXIMUM_BLOCK), "and the newest block only");
    }
    wbs_mxl::unregister_flow("opener-kept");
}

/// The last frames of a flow that is made again are read from the old reader, and the new flow comes in its place.
#[test]
fn the_rest_of_a_flow_that_was_let_go_is_read() {
    let _alone = alone();
    let source = registered("opener-rest", 1);
    let (mut opener, mut clerk, now) = (Opener::new(1), (), Instant::now());
    let desk = opener.desk();
    opener.want(0, "opener-rest", now);
    assert!(met(&mut opener).is_none());
    desk.look(now, &mut clerk);
    let mut old = None;
    opener.meet(|_, reader| old.replace(reader));
    let mut old = old.expect("opened");
    assert_eq!(old.rest(), 0, "a flow that runs has no rest");
    write_planar(&source, &[vec![0.5; 300]]);
    source.close();
    let source = registered("opener-rest", 1);
    assert_eq!((old.available(), old.rest()), (None, 300));
    opener.want_again(0, now);
    assert!(met(&mut opener).is_none());
    desk.look(now, &mut clerk);
    let new = met(&mut opener).expect("the new flow");
    assert!(matches!(new.reader(), Reader::Own(flow) if Arc::ptr_eq(flow, &source)));
    assert_eq!((old.read(300, 300)[0][299], old.rest()), (0.5, 0));
    wbs_mxl::unregister_flow("opener-rest");
}

#[test]
fn a_missing_flow_is_tried_each_second_and_a_refused_one_too() {
    let _alone = alone();
    let (mut opener, mut clerk, start) = (Opener::new(1), Noting::default(), Instant::now());
    let desk = opener.desk();
    opener.want(0, "opener-late", Instant::now());
    opener.meet(|_, _| None);
    assert_eq!(desk.look(start, &mut clerk), Some(TRY_AGAIN));
    let _source = registered("opener-late", 1);
    assert_eq!(desk.look(start + Duration::from_millis(400), &mut clerk), Some(Duration::from_millis(600)));
    assert!(met(&mut opener).is_none(), "not due yet");
    clerk.refuse = true;
    desk.look(start + TRY_AGAIN, &mut clerk);
    assert!(met(&mut opener).is_none(), "the clerk refused it");
    clerk.refuse = false;
    desk.look(start + 2 * TRY_AGAIN, &mut clerk);
    assert!(met(&mut opener).is_some());
    assert_eq!(clerk.calls, vec![vec![(0, false)], vec![(0, true)], vec![(0, true)]]);
    opener.ask();
    opener.meet(|_, _| None);
    desk.look(start + 2 * TRY_AGAIN, &mut clerk);
    assert_eq!(clerk.calls.last(), Some(&vec![]), "asked, with nothing missing");
    wbs_mxl::unregister_flow("opener-late");
}

/// The answer comes for a flow that is there and for one that is not. A flow asked for is looked for alone: the known
/// missing one keeps its problem until its next try.
#[test]
fn the_loop_waits_only_for_an_answer() {
    struct Writing;
    impl Clerk for Writing {
        fn settle(&mut self, tried: &mut [Tried]) {
            for entry in tried.iter_mut().filter(|entry| entry.is_new) {
                entry.problem = format!("problem {}", entry.problem.len());
            }
        }
    }
    let _alone = alone();
    let _source = registered("opener-there", 1);
    let (mut opener, now) = (Opener::new(2), Instant::now());
    let desk = opener.desk();
    opener.want(0, "opener-nowhere", now);
    assert!(opener.is_waiting(0, now) && !opener.is_waiting(0, now + WAIT_AT_MOST) && !opener.is_waiting(1, now));
    opener.meet(|_, _| None);
    desk.look(now, &mut Writing);
    opener.meet(|_, _| None);
    assert!(!opener.is_waiting(0, now), "not there");
    let later = now + Duration::from_millis(5);
    opener.want(1, "opener-there", later);
    opener.meet(|_, _| None);
    desk.look(later, &mut Writing);
    assert_eq!(lock(&desk.mail).places[0].problem, "problem 0", "not tried again");
    let mut taken = Vec::new();
    opener.meet(|place, _| {
        taken.push(place);
        None
    });
    assert_eq!(taken, vec![1]);
    assert!(!opener.is_waiting(1, later));
    desk.look(now + TRY_AGAIN, &mut Writing);
    assert_eq!(lock(&desk.mail).places[0].problem, "problem 9", "tried again");
    wbs_mxl::unregister_flow("opener-there");
}

#[test]
fn a_flow_made_again_is_let_go_and_opened_again() {
    let _alone = alone();
    let first = registered("opener-again", 1);
    let (mut opener, now) = (Opener::new(1), Instant::now());
    let desk = opener.desk();
    opener.want(0, "opener-again", Instant::now());
    opener.meet(|_, _| None);
    desk.look(now, &mut ());
    let reader = met(&mut opener).expect("opened");
    assert!(!reader.is_let_go());
    let second = registered("opener-again", 3);
    assert!(reader.is_let_go() && reader.head().is_none(), "at once, with no look");
    opener.again(0, reader, Instant::now());
    opener.meet(|_, _| None);
    desk.look(now, &mut ());
    assert_eq!(met(&mut opener).expect("the new flow").reader().channels(), 3);
    drop((first, second));
    wbs_mxl::unregister_flow("opener-again");
}

/// An answer to a wish that changed meanwhile is closed, not heard.
#[test]
fn an_answer_that_comes_too_late_is_not_taken() {
    let _alone = alone();
    let (first, second) = (registered("opener-one", 1), registered("opener-two", 2));
    let (mut opener, now) = (Opener::new(1), Instant::now());
    let desk = opener.desk();
    opener.want(0, "opener-one", Instant::now());
    opener.meet(|_, _| None);
    desk.look(now, &mut ());
    opener.want(0, "opener-two", Instant::now());
    assert!(met(&mut opener).is_none());
    desk.look(now, &mut ());
    assert_eq!(met(&mut opener).expect("the second").reader().channels(), 2);
    drop((first, second));
    wbs_mxl::unregister_flow("opener-one");
    wbs_mxl::unregister_flow("opener-two");
}

/// The side of the loop allocates, frees and opens nothing: while it reads an engine flow and another writer's ring, for
/// longer than a reader mark lasts, and while a flow is made again.
#[test]
fn the_loop_allocates_and_opens_nothing() {
    let _alone = alone();
    let own = registered("opener-own", 2);
    let other = flow("opener-other", 1); // not registered: read as the ring of another writer
    other.birth();
    let ring = ExternalFlow::native("opener-other", "OTHER", "dom", other.flow_folder().into()).expect("ring.header");
    let mut external = HeldReader::new(Reader::Ext(Box::new(HeldRing::new(ring)))).expect("held");
    let mut opener = Opener::new(1);
    let desk = opener.desk();
    opener.want(0, "opener-own", Instant::now());
    opener.meet(|_, _| None);
    desk.look(Instant::now(), &mut ());
    let mut reader = met(&mut opener);
    let samples = [vec![0.5; 48], vec![0.5; 48]];
    let started = Instant::now();
    let mut own = own;
    let mut found = Found::default();
    let mut made_again = false;
    let mut frames = 0;
    while started.elapsed() < Duration::from_millis(1300) {
        if !made_again && started.elapsed() > Duration::from_millis(1100) {
            own = registered("opener-own", 2);
            made_again = true;
        }
        write_planar(&own, &samples);
        write_planar(&other, &samples[..1]);
        let pass = watch(|| {
            opener.meet(|_, opened| reader.replace(opened));
            if reader.as_ref().is_some_and(HeldReader::is_let_go) {
                opener.again(0, reader.take().expect("a reader"), Instant::now());
            }
            for held in reader.iter_mut().chain([&mut external]) {
                let count = held.available().unwrap_or(0);
                frames += held.read(count, count).first().map_or(0, Vec::len);
            }
        });
        found.allocations += pass.allocations;
        found.releases += pass.releases;
        found.file_opens += pass.file_opens;
        desk.look(Instant::now(), &mut ());
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(made_again && reader.is_some_and(|reader| !reader.is_let_go()), "the new flow is read");
    assert!(frames > 48 * 500, "{frames} frames were read");
    assert_eq!(found, Found::NOTHING);
    wbs_mxl::unregister_flow("opener-own");
}

/// The thread opens, and ends with the loop.
#[test]
fn the_thread_serves_the_loop() {
    let _alone = alone();
    let _source = registered("opener-thread", 1);
    let mut opener = Opener::start("opener-test", 1, ());
    opener.want(0, "opener-thread", Instant::now());
    let started = Instant::now();
    while met(&mut opener).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "opened by the thread");
        std::thread::sleep(Duration::from_millis(1));
    }
    let desk = Arc::downgrade(&opener.desk);
    drop(opener);
    while desk.upgrade().is_some() {
        assert!(started.elapsed() < Duration::from_secs(10), "the thread ends");
        std::thread::sleep(Duration::from_millis(1));
    }
    wbs_mxl::unregister_flow("opener-thread");
}
