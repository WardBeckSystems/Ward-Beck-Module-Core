// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The connection limit of a server that gives each connection its own thread.
//!
//! Why a separate file: without a limit a flood of connections makes a thread for each one, until the Tap has no
//! memory or threads left (WardBeckSystems/WBSps.ca-Site-building-tools#16). Each such server keeps one
//! `ConnectionLimit` for its listener, and each thread holds its place until it ends.

use std::collections::HashMap;
use std::io::Read;
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The most connections of one server at a time, as the Ember+ provider has it.
pub const MAXIMUM_CONNECTIONS: usize = 32;

/// A connection that is silent this long is closed, as the Ember+ provider has it. Why: a silent connection must not
/// hold its place for ever.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(600);

/// The places of one server.
#[derive(Clone)]
pub struct ConnectionLimit {
    server: &'static str,
    maximum: usize,
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    open: AtomicUsize,
    /// A refusal is in the log already. Why: a flood must not fill the log.
    told: AtomicBool,
    /// The places of each address that `spawn_from` counted.
    addresses: Mutex<HashMap<IpAddr, usize>>,
}

impl State {
    fn addresses(&self) -> MutexGuard<'_, HashMap<IpAddr, usize>> {
        self.addresses.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The place of one connection. It is free again when this is dropped (also when the thread panics).
struct Place(Arc<State>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The place of one connection among those of its address. It is free again when this is dropped.
struct AddressPlace(Arc<State>, IpAddr);

impl Drop for AddressPlace {
    fn drop(&mut self) {
        let mut addresses = self.0.addresses();
        if let Some(count) = addresses.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                addresses.remove(&self.1);
            }
        }
    }
}

/// Reads the requests of one connection. A silence of `silence` before a request ends it, and a request that takes
/// longer than `longest` in all.
///
/// Why: the read timeout of a socket starts again with each byte. A caller that sent one byte a minute held its place for
/// hours.
pub struct RequestReader {
    stream: TcpStream,
    silence: Duration,
    longest: Duration,
    started: Option<Instant>,
}

impl RequestReader {
    pub fn new(stream: TcpStream, silence: Duration, longest: Duration) -> Self {
        Self { stream, silence, longest, started: None }
    }

    /// A request is read whole: the time of the next one starts with its first byte.
    pub fn next_request(&mut self) {
        self.started = None;
    }
}

impl Read for RequestReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let wait = match self.started {
            None => self.silence,
            Some(started) => self.longest.saturating_sub(started.elapsed()).min(self.silence),
        };
        if wait.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(wait))?;
        let count = self.stream.read(buffer)?;
        self.started.get_or_insert_with(Instant::now);
        Ok(count)
    }
}

impl ConnectionLimit {
    /// The limit of the server named `server` (for the log): at most `maximum` connections.
    pub fn new(server: &'static str, maximum: usize) -> Self {
        Self { server, maximum, state: Arc::default() }
    }

    /// Runs `body` on a new thread with the name `name`, if a place is free. If none is free (or the thread cannot
    /// start), `body` is dropped unrun, which closes the connection that it owns, and the answer is false.
    pub fn spawn(&self, name: &str, body: impl FnOnce() + Send + 'static) -> bool {
        let taken = self.state.open.fetch_update(Ordering::AcqRel, Ordering::Acquire, |open| (open < self.maximum).then_some(open + 1));
        if taken.is_err() {
            if !self.state.told.swap(true, Ordering::AcqRel) {
                wbs_log::warn(self.server, &format!("{} connections are open, the most: more are closed until one ends", self.maximum));
            }
            return false;
        }
        self.state.told.store(false, Ordering::Release);
        let place = Place(self.state.clone());
        std::thread::Builder::new()
            .name(crate::thread::short_name(name))
            .spawn(move || {
                let _place = place;
                body();
            })
            .is_ok()
    }

    /// `spawn`, for a connection from `address`, of which no more than `most_of_one` have a place at a time.
    ///
    /// Why: one machine must not take all the places of a server that the whole network uses.
    pub fn spawn_from(&self, address: IpAddr, most_of_one: usize, name: &str, body: impl FnOnce() + Send + 'static) -> bool {
        {
            let mut addresses = self.state.addresses();
            let count = addresses.entry(address).or_default();
            if *count >= most_of_one {
                return false;
            }
            *count += 1;
        }
        let place = AddressPlace(self.state.clone(), address);
        self.spawn(name, move || {
            let _place = place;
            body();
        })
    }

    /// The accept loop of a server: each connection of `listener` runs `body` on its own thread with the name `name`,
    /// while a place is free; one over the limit is closed. It returns only when `listener` gives no more.
    pub fn serve(&self, listener: TcpListener, name: &str, body: impl Fn(TcpStream) + Clone + Send + 'static) {
        for connection in listener.incoming().flatten() {
            let body = body.clone();
            self.spawn(name, move || body(connection));
        }
    }

    /// The number of connections that hold a place now.
    pub fn open(&self) -> usize {
        self.state.open.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    /// Waits until `limit` holds `count` places.
    fn wait_for_open(limit: &ConnectionLimit, count: usize) {
        let start = Instant::now();
        while limit.open() != count {
            assert!(start.elapsed() < Duration::from_secs(5), "{} open, not {count}", limit.open());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn no_more_than_the_maximum_and_a_place_comes_back() {
        let limit = ConnectionLimit::new("test", 2);
        let (first, first_waits) = mpsc::channel::<()>();
        let (second, second_waits) = mpsc::channel::<()>();
        assert!(limit.spawn("limit-test", move || { let _ = first_waits.recv(); }));
        assert!(limit.spawn("limit-test", move || { let _ = second_waits.recv(); }));
        assert!(!limit.spawn("limit-test", || panic!("a third connection ran")));
        assert_eq!(limit.open(), 2);
        drop(first);
        wait_for_open(&limit, 1);
        assert!(limit.spawn("limit-test", || {}));
        drop(second);
        wait_for_open(&limit, 0);
    }

    #[test]
    fn one_address_does_not_take_all_the_places() {
        let limit = ConnectionLimit::new("test", 3);
        let (first, first_waits) = mpsc::channel::<()>();
        let (one, other) = (IpAddr::from([127, 0, 0, 1]), IpAddr::from([127, 0, 0, 2]));
        assert!(limit.spawn_from(one, 1, "limit-test", move || { let _ = first_waits.recv(); }));
        assert!(!limit.spawn_from(one, 1, "limit-test", || panic!("a second connection of one address ran")));
        assert!(limit.spawn_from(other, 1, "limit-test", || {}));
        drop(first);
        wait_for_open(&limit, 0);
        assert!(limit.state.addresses().is_empty());
        assert!(limit.spawn_from(one, 1, "limit-test", || {}));
    }

    #[test]
    fn a_slow_request_ends_and_a_quick_one_does_not() {
        use std::io::Write;
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut caller = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let server = listener.accept().unwrap().0;
        let mut reader = RequestReader::new(server, Duration::from_secs(5), Duration::from_millis(400));
        caller.write_all(b"one").unwrap();
        assert_eq!(reader.read(&mut [0u8; 8]).unwrap(), 3);
        reader.next_request();
        std::thread::sleep(Duration::from_millis(500));
        std::thread::spawn(move || while caller.write_all(b"x").is_ok() { std::thread::sleep(Duration::from_millis(50)); });
        let started = Instant::now();
        while reader.read(&mut [0u8; 1]).is_ok() {
            assert!(started.elapsed() < Duration::from_secs(4), "without end");
        }
        assert!(started.elapsed() >= Duration::from_millis(300), "a silence between two requests is no slow request");
    }

    #[test]
    fn serve_closes_the_connection_over_the_limit() {
        use std::io::{Read, Write};
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let limit = ConnectionLimit::new("test", 1);
        let server = limit.clone();
        std::thread::spawn(move || server.serve(listener, "limit-test", |mut connection| {
            let _ = connection.write_all(b"in");
            let _ = connection.read(&mut [0u8; 1]);
        }));
        let mut first = TcpStream::connect(address).unwrap();
        let mut greeting = [0u8; 2];
        first.read_exact(&mut greeting).unwrap();
        let mut second = TcpStream::connect(address).unwrap();
        let mut seen = Vec::new();
        second.read_to_end(&mut seen).unwrap();
        assert!(seen.is_empty(), "the second connection was served");
        drop(first);
        wait_for_open(&limit, 0);
        TcpStream::connect(address).unwrap().read_exact(&mut greeting).unwrap();
    }

    #[test]
    fn a_panic_gives_the_place_back() {
        let limit = ConnectionLimit::new("test", 1);
        assert!(limit.spawn("limit-test", || panic!("on purpose")));
        wait_for_open(&limit, 0);
    }
}
