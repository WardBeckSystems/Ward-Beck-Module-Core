// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The opener: the thread of a module that opens and closes its inputs, so that the audio loop opens no file and
//! allocates nothing (WardBeckSystems/WBSps.ca-Site-building-tools#64, XTM (Ward-Beck XTM console) issue 301).
//!
//! - The audio loop has an [`Opener`]: a fixed number of places, one for each input. It says which flow each place wants
//!   ([`Opener::want`]), and takes the opened readers at the top of a pass ([`Opener::meet`]).
//! - The thread has the [`Desk`]: it looks for the wanted flows that are not open, at once after a change and then each
//!   second, closes the readers that the loop gave back, and sets the reader marks of those that the loop reads.
//! - The module gives a [`Clerk`]: its own work around the opening, on the thread: names, error texts, the save, the
//!   output flows that come and go.
//!
//! The two sides meet in one mailbox. The audio loop only tries its lock: when the thread holds it, the old inputs go on
//! for that pass. The thread holds it for a moment at a time, and never while it opens a flow or calls the clerk.

use crate::held_reader::{HeldReader, Notes};
use crate::{lock, Reader};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError, Weak};
use std::thread::Thread;
use std::time::{Duration, Instant};
use wbs_mxl::{engine, MxlFlow, ReaderMark};

/// The time between two tries to open a flow that is not there.
const TRY_AGAIN: Duration = Duration::from_secs(1);
/// The time between two tries for `HURRY_FOR` after a reader was let go. Why: a writer that makes its flow again has it
/// ready a moment later.
const HURRY: Duration = Duration::from_millis(100);
const HURRY_FOR: Duration = Duration::from_secs(1);
/// The time between two rounds over the readers of the loop: their reader marks, and whether each is still the flow
/// under its id. Why: a mark is due each second (wbs_mxl readers.rs).
const ROUND: Duration = Duration::from_millis(500);

/// The room for the name of a flow. Why: a change of an input then allocates nothing in the loop; a longer name does.
const NAME_ROOM: usize = 128;

/// How long the loop may take an input that it just asked for as one that is about to come (`Opener::is_waiting`).
/// Why: under the 40 milliseconds that an output may be from the clock (wbs_mxl `HOLD_MILLISECONDS`).
const WAIT_AT_MOST: Duration = Duration::from_millis(20);

/// One wanted flow that was not open.
pub struct Tried {
    pub place: usize,
    pub source: String,
    /// The thread looked for the flow just now. False: it is known to be missing, and its next try is not due.
    pub is_new: bool,
    /// The opened flow (None: not found). A clerk that refuses it takes it out; it is then tried again as a missing one.
    pub reader: Option<Reader>,
    /// What is wrong with it ("": nothing). The clerk writes it when `is_new`, and finds it again until the next try.
    pub problem: String,
}

/// The work of a module around the opening, on the opener thread, with no lock held.
pub trait Clerk: Send {
    /// Runs after a change of the wanted flows, after [`Opener::ask`] and after each try of the flows that are not open.
    /// `tried` has each wanted flow that was not open before the look (empty: all are open). The readers go to the loop
    /// after this call.
    fn settle(&mut self, tried: &mut [Tried]);
}

/// A clerk with nothing to do. Why: some modules only want their inputs.
impl Clerk for () {
    fn settle(&mut self, _tried: &mut [Tried]) {}
}

/// A reader that the loop has, as the thread knows it.
struct Handed {
    notes: Arc<Notes>,
    mark: Mark,
}

/// Who sets the reader mark of a flow.
#[derive(Clone)]
enum Mark {
    /// A flow of this process.
    Own(Weak<MxlFlow>),
    /// The ring of another writer.
    Other(Arc<ReaderMark>),
}

/// One place in the mailbox.
#[derive(Default)]
struct Place {
    source: String,
    /// The number of the wish: an answer to an older one is closed.
    ticket: u64,
    handed: Option<Handed>,
    /// The loop gave a reader back at this time.
    let_go: Option<Instant>,
    /// The thread looked for this flow since the loop asked for it.
    is_answered: bool,
    /// What the clerk wrote about it.
    problem: String,
}

impl Place {
    fn is_missing(&self) -> bool {
        !self.source.is_empty() && self.handed.is_none()
    }
}

struct Mail {
    places: Vec<Place>,
    /// The readers for the loop: the place, the ticket and the reader.
    ready: Vec<(usize, u64, HeldReader)>,
    /// The answers for the loop that a flow is not there: the place and the ticket.
    absent: Vec<(usize, u64)>,
    /// The readers that the loop gave back.
    returned: Vec<HeldReader>,
    /// The wanted flows changed, or the loop asked for the clerk.
    asked: bool,
}

/// The mailbox of one audio loop, and the thread that serves it.
pub struct Desk {
    mail: Mutex<Mail>,
    /// The times of the last try and of the last round. Only the thread uses them.
    times: Mutex<(Option<Instant>, Option<Instant>)>,
    thread: OnceLock<Thread>,
    stop: AtomicBool,
    /// The meetings of the loop until now, one in each pass ([`Opener::meet`]).
    meetings: AtomicU64,
}

/// What the loop wants at one place.
#[derive(Default)]
struct Wish {
    source: String,
    ticket: u64,
    /// The desk does not have this wish yet.
    changed: bool,
    /// The wish is an old one whose reader was given back.
    again: bool,
    /// When the loop asked, until the answer comes.
    asked_at: Option<Instant>,
}

/// The side of the audio loop.
pub struct Opener {
    desk: Arc<Desk>,
    wishes: Vec<Wish>,
    /// A wish changed.
    changed: bool,
    asked: bool,
    returned: Vec<HeldReader>,
}

impl Opener {
    /// Makes an opener with `places` places and no thread. Why: a test does the looks itself ([`Desk::look`]).
    pub fn new(places: usize) -> Opener {
        // Room for each reader given back, and for one that came too late, before the thread takes them.
        let room = 2 * places;
        let name = || String::with_capacity(NAME_ROOM);
        let mail = Mail { places: (0..places).map(|_| Place { source: name(), ..Place::default() }).collect(), ready: Vec::with_capacity(room), absent: Vec::with_capacity(room), returned: Vec::with_capacity(room), asked: false };
        let desk = Desk { mail: Mutex::new(mail), times: Mutex::new((None, None)), thread: OnceLock::new(), stop: AtomicBool::new(false), meetings: AtomicU64::new(0) };
        Opener { desk: Arc::new(desk), wishes: (0..places).map(|_| Wish { source: name(), ..Wish::default() }).collect(), changed: false, asked: false, returned: Vec::with_capacity(room) }
    }

    /// Makes an opener and starts its thread, `name` (Linux keeps 15 characters). Call it before the caller's thread gets
    /// real-time priority: a new thread takes the scheduling of the one that makes it.
    pub fn start(name: &str, places: usize, mut clerk: impl Clerk + 'static) -> Opener {
        let opener = Opener::new(places);
        let desk = opener.desk();
        if let Err(error) = std::thread::Builder::new().name(name.into()).spawn(move || desk.run(&mut clerk)) {
            wbs_log::error(name, &format!("no opener thread, so no input is opened: {error}"));
        }
        opener
    }

    /// Gives the desk, for the thread or a test.
    pub fn desk(&self) -> Arc<Desk> {
        self.desk.clone()
    }

    /// Says at `now` that `place` wants the flow `source` ("": none), with a new try at once. The loop gives the reader
    /// that it has back first.
    pub fn want(&mut self, place: usize, source: &str, now: Instant) {
        let wish = &mut self.wishes[place];
        wish.source.clear();
        wish.source.push_str(source);
        wish.again = false;
        self.renew(place, now);
    }

    /// Gives the flow that `place` wants ("": none).
    pub fn source(&self, place: usize) -> &str {
        &self.wishes[place].source
    }

    /// Tells if `place` asked for a flow a moment ago and has no answer yet.
    ///
    /// Why: a mixer takes such an input as one that is open and has no frames yet, so that an input that is the clock stays
    /// the clock across the moment in which the thread opens it.
    pub fn is_waiting(&self, place: usize, now: Instant) -> bool {
        self.wishes[place].asked_at.is_some_and(|asked_at| now.saturating_duration_since(asked_at) < WAIT_AT_MOST)
    }

    /// Gives the reader of `place` back at `now` and wants the same flow again. It allocates nothing.
    ///
    /// Why: its writer made the flow again, or it is gone.
    pub fn again(&mut self, place: usize, reader: HeldReader, now: Instant) {
        self.give_back(reader);
        self.want_again(place, now);
    }

    /// Wants the same flow again at `now` while the loop keeps the old reader for what waits in it
    /// ([`HeldReader::rest`]). The loop gives that one back itself. It allocates nothing.
    pub fn want_again(&mut self, place: usize, now: Instant) {
        self.wishes[place].again = !self.wishes[place].changed;
        self.renew(place, now);
    }

    fn renew(&mut self, place: usize, now: Instant) {
        let wish = &mut self.wishes[place];
        wish.ticket += 1;
        wish.changed = true;
        wish.asked_at = (!wish.source.is_empty()).then_some(now);
        self.changed = true;
    }

    /// Gives a reader back. The thread closes it: the last hold on a flow frees its maps.
    pub fn give_back(&mut self, reader: HeldReader) {
        self.returned.push(reader);
    }

    /// Asks for one call of the clerk soon. Why: the loop sees that something is due that it must not do itself, as an
    /// output flow to make.
    pub fn ask(&mut self) {
        self.asked = true;
    }

    /// Meets the thread, when it does not hold the mailbox now: gives it the changed wishes and the returned readers, and
    /// gives each opened reader to `take`, with its place. `take` gives back what it does not keep. It never waits.
    pub fn meet(&mut self, mut take: impl FnMut(usize, HeldReader) -> Option<HeldReader>) {
        let gone_by = self.desk.meetings.fetch_add(1, Ordering::AcqRel);
        let mut mail = match self.desk.mail.try_lock() {
            Ok(mail) => mail,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        let mail = &mut *mail;
        for (place, ticket, mut reader) in mail.ready.drain(..) {
            let wish = &mut self.wishes[place];
            if wish.ticket == ticket {
                wish.asked_at = None;
                reader.meetings = gone_by - reader.meetings;
                reader.start_at_head(); // what came since the opening is old audio
                self.returned.extend(take(place, reader));
            } else {
                self.returned.push(reader);
            }
        }
        for (place, ticket) in mail.absent.drain(..) {
            let wish = &mut self.wishes[place];
            if wish.ticket == ticket {
                wish.asked_at = None;
            }
        }
        if self.changed {
            for (wish, place) in self.wishes.iter_mut().zip(&mut mail.places).filter(|(wish, _)| wish.changed) {
                if !wish.again {
                    place.source.clone_from(&wish.source);
                }
                (place.ticket, place.handed) = (wish.ticket, None);
                place.let_go = wish.asked_at.filter(|_| wish.again);
                place.is_answered = false;
                place.problem.clear();
                wish.changed = false;
            }
        }
        let work = self.changed || self.asked || !self.returned.is_empty();
        mail.asked |= self.changed || self.asked;
        mail.returned.append(&mut self.returned);
        (self.changed, self.asked) = (false, false);
        if work {
            self.desk.wake();
        }
    }
}

/// The thread ends with the loop.
impl Drop for Opener {
    fn drop(&mut self) {
        self.desk.stop.store(true, Ordering::Release);
        self.desk.wake();
    }
}

impl Desk {
    /// Wakes the thread, when it runs. It does not wait and does not allocate.
    fn wake(&self) {
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
    }

    /// Does one look at `now`: closes what the loop gave back, tries the missing flows that are due, calls the clerk,
    /// hands the opened readers over, and does the round over those that the loop has. Gives the time until the next one
    /// (None: nothing to do until the loop asks).
    pub fn look(&self, now: Instant, clerk: &mut dyn Clerk) -> Option<Duration> {
        let mut times = lock(&self.times);
        let (tried_at, round_at) = &mut *times;
        let (closing, asked, missing) = self.open_mail(now, tried_at);
        drop(closing);
        if asked || missing.iter().any(|(_, entry)| entry.is_new) {
            self.try_missing(missing, clerk);
        }
        if round_at.is_none_or(|round_at| now.saturating_duration_since(round_at) >= ROUND) {
            *round_at = Some(now);
            self.round();
        }
        let mail = lock(&self.mail);
        let next_try = mail.places.iter().filter(|place| place.is_missing()).map(|place| wait_of(place, now, *tried_at)).min();
        let next_round = mail.places.iter().any(|place| place.handed.is_some()).then_some(ROUND);
        next_try.into_iter().chain(next_round).min()
    }

    /// Takes what the loop left. Gives the readers to close, whether the loop asked, and the missing flows with their
    /// tickets. A flow that the loop just asked for is tried alone; the others are tried together, each second.
    fn open_mail(&self, now: Instant, tried_at: &mut Option<Instant>) -> (Vec<HeldReader>, bool, Vec<(u64, Tried)>) {
        let mut mail = lock(&self.mail);
        // `drain`: the list keeps its room, so the loop never makes it longer.
        let closing: Vec<HeldReader> = mail.returned.drain(..).collect();
        let asked = std::mem::take(&mut mail.asked);
        let all_due = mail.places.iter().any(|place| place.is_missing() && place.is_answered && wait_of(place, now, *tried_at).is_zero());
        if all_due || tried_at.is_none() {
            *tried_at = Some(now);
        }
        let mut missing = Vec::new();
        for (place_index, place) in mail.places.iter_mut().enumerate().filter(|(_, place)| place.is_missing()) {
            let is_new = all_due || !place.is_answered;
            place.is_answered = true;
            missing.push((place.ticket, Tried { place: place_index, source: place.source.clone(), is_new, reader: None, problem: place.problem.clone() }));
        }
        (closing, asked, missing)
    }

    /// Looks for the missing flows that are due, lets the clerk do its work, and hands over those that are open.
    fn try_missing(&self, missing: Vec<(u64, Tried)>, clerk: &mut dyn Clerk) {
        let (tickets, mut tried): (Vec<u64>, Vec<Tried>) = missing.into_iter().unzip();
        for entry in tried.iter_mut().filter(|entry| entry.is_new) {
            entry.reader = Reader::open(&entry.source);
        }
        clerk.settle(&mut tried);
        for (ticket, entry) in tickets.into_iter().zip(tried) {
            let mut opened = entry.reader.and_then(make_ready);
            if let Some((held, _)) = &mut opened {
                held.meetings = self.meetings.load(Ordering::Acquire); // now: the opening itself can take a pass
            }
            let mut mail = lock(&self.mail);
            let mail = &mut *mail;
            let place = &mut mail.places[entry.place];
            if place.ticket != ticket {
                continue; // the loop wants another flow now: this one is closed here
            }
            place.problem = entry.problem;
            match opened {
                Some((held, mark)) => {
                    (place.handed, place.let_go) = (Some(Handed { notes: held.notes.clone(), mark }), None);
                    mail.ready.push((entry.place, ticket, held));
                }
                None if entry.is_new => mail.absent.push((entry.place, ticket)),
                None => {}
            }
        }
    }

    /// Sets the reader mark of each reader that the loop looked at since the last round, and tells the loop of each flow
    /// that is no longer the one under its id.
    fn round(&self) {
        let handed: Vec<(String, Arc<Notes>, Mark)> =
            lock(&self.mail).places.iter().filter_map(|place| place.handed.as_ref().map(|handed| (place.source.clone(), handed.notes.clone(), handed.mark.clone()))).collect();
        for (source, notes, mark) in handed {
            if notes.looked.swap(false, Ordering::Relaxed) {
                mark.set();
            }
            // A generator that stops leaves the list with no word to its flow.
            if let Mark::Own(flow) = &mark {
                if !engine().flow(&source).is_some_and(|current| std::ptr::eq(Arc::as_ptr(&current), flow.as_ptr())) {
                    notes.let_go.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    /// Looks each time something is due and each time the loop wakes it, until the loop ends.
    fn run(&self, clerk: &mut dyn Clerk) {
        let _ = self.thread.set(std::thread::current());
        while !self.stop.load(Ordering::Acquire) {
            match self.look(Instant::now(), clerk) {
                Some(wait) => std::thread::park_timeout(wait),
                None => std::thread::park(),
            }
        }
    }
}

/// Makes an opened flow ready for the loop, with its first reader mark. None when it has no ring to read.
fn make_ready(reader: Reader) -> Option<(HeldReader, Mark)> {
    let mark = match &reader {
        Reader::Own(flow) => Mark::Own(Arc::downgrade(flow)),
        Reader::Ext(ring) => Mark::Other(ring.reader_mark()),
    };
    let held = HeldReader::new(reader)?;
    mark.set();
    Some((held, mark))
}

/// Gives the time until a missing flow is tried again, after the last try at `tried_at`.
fn wait_of(place: &Place, now: Instant, tried_at: Option<Instant>) -> Duration {
    let hurried = place.let_go.is_some_and(|let_go| now.saturating_duration_since(let_go) < HURRY_FOR);
    if !place.is_answered {
        return Duration::ZERO;
    }
    let period = if hurried { HURRY } else { TRY_AGAIN };
    tried_at.map_or(Duration::ZERO, |tried_at| period.saturating_sub(now.saturating_duration_since(tried_at)))
}

impl Mark {
    fn set(&self) {
        match self {
            Mark::Own(flow) => {
                if let Some(flow) = flow.upgrade() {
                    flow.mark_read();
                }
            }
            Mark::Other(mark) => mark.mark(),
        }
    }
}

/// The handover, the looks and the proof of the loop's side.
#[cfg(test)]
#[path = "opener_tests.rs"]
mod tests;
