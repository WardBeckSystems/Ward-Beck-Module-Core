// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The whole life of the queue, in one test because a program has one queue: silent without a writer, exact with one,
//! full with the loss counted, and the end of the program. Each part is watched: no memory, no file.

use wbs_as_run::{ask_to_stop, attach, lost, Airing, Event, Failure, Note, CAPACITY};
use wbs_pass_proof::{watch, Counting, Found};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const SECOND: u64 = 1_000_000_000;

fn clean(what: &str, work: impl FnOnce()) {
    assert_eq!(watch(work), Found::NOTHING, "{what}");
}

#[test]
fn a_player_tells_without_waiting_and_a_loss_is_counted() {
    let mut airing = Airing::new("carts", "wbs-carts-pl400-1", 48_000);
    clean("without a writer", || {
        for _ in 0..2 * CAPACITY {
            airing.start("nobody.wav", None, None, 0);
            airing.finish(Event::Stopped);
        }
    });
    assert_eq!(lost(), 0, "nobody listens: nothing is lost");

    let receiver = attach().expect("the first writer");
    assert!(attach().is_none(), "one writer");
    let long = format!("{}é.wav", "a".repeat(wbs_as_run::MOST_ITEM - 1));
    clean("an airing of each kind", || {
        airing.start("one.wav", Some((7, None)), Some(48_000), 10 * SECOND);
        airing.play(24_000, 10 * SECOND);
        airing.play(48_000, 10 * SECOND + SECOND / 2);
        airing.finish(Event::Stopped);
        airing.finish(Event::Stopped);
        airing.start("two.wav", None, None, 20 * SECOND);
        airing.play(48, 20 * SECOND);
        airing.start(&long, None, None, 21 * SECOND);
        airing.finish(Event::Ended);
        airing.fail("three.wav", Failure::NotReadable, 22 * SECOND);
        airing.fail("three.wav", Failure::NotReadable, 23 * SECOND);
        airing.rest();
        airing.fail("three.wav", Failure::NoAudio, 24 * SECOND);
    });
    let notes: Vec<Note> = receiver.try_iter().collect();
    let events: Vec<Event> = notes.iter().map(|note| note.event).collect();
    assert_eq!(events, [Event::Started, Event::Stopped, Event::Started, Event::Cut, Event::Started, Event::Ended, Event::Failed(Failure::NotReadable), Event::Failed(Failure::NoAudio)]);
    let stopped = notes[1];
    assert_eq!((stopped.airing, stopped.player, stopped.output.as_str(), stopped.item.as_str()), (notes[0].airing, "carts", "wbs-carts-pl400-1", "one.wav"));
    assert_eq!((stopped.started, stopped.until, stopped.played_samples, stopped.length_samples, stopped.is_through), (10 * SECOND, 11 * SECOND + SECOND / 2, 72_000, Some(48_000), true));
    assert_eq!((notes[3].airing, notes[3].played_samples, notes[3].is_through), (notes[2].airing, 48, false));
    assert!(notes[4].item.is_cut() && notes[4].item.as_str() == "a".repeat(wbs_as_run::MOST_ITEM - 1), "no half character");
    assert!(notes[5].is_through && notes[5].airing != notes[3].airing);

    clean("a full queue", || {
        for _ in 0..CAPACITY {
            airing.start("full.wav", None, None, 0);
            airing.finish(Event::Ended);
        }
    });
    assert_eq!(lost(), CAPACITY as u64);
    assert_eq!(receiver.try_iter().count(), CAPACITY);

    airing.start("last.wav", None, None, 30 * SECOND);
    airing.play(480, 30 * SECOND);
    ask_to_stop();
    clean("the end of the program", || {
        airing.play(480, 30 * SECOND + SECOND / 100);
        airing.start("never.wav", None, None, 31 * SECOND);
    });
    let last: Vec<(Event, u64)> = receiver.try_iter().map(|note| (note.event, note.played_samples)).collect();
    assert_eq!(last, [(Event::Started, 0), (Event::ProgramStopped, 960)]);
    drop(receiver);
}

#[test]
fn a_sample_of_the_media_clock_has_its_time() {
    let seconds = 1_798_700_000u64;
    let sample = (seconds + wbs_common::TAI_OFFSET_SECONDS as u64) * 48_000 + 24_000;
    assert_eq!(wbs_as_run::time_of_sample(sample, 48_000), seconds * SECOND + SECOND / 2);
}
