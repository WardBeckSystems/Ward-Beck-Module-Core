// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! Who sent the request that this thread serves (WardBeckSystems/WBSps.ca-Site-building-tools#161).
//!
//! Why: a plugin gets a path and a body, and not where they came from. The host knows it (`wbs_common::guard::caller_of`)
//! and tells it here, for the one route that was asked.
//!
//! The control protocols, LOGIC, a snapshot and the undo call the routes from inside the Tap, on a thread of their own or
//! inside the request of another route. Such a call is `Caller::Inside`, whoever sent the first request: else a page could
//! lend the right of its request to a program that someone else wrote.

use std::cell::RefCell;
use wbs_common::guard::Caller;

thread_local! {
    /// The route that a caller asked, and the caller.
    static ASKED: RefCell<Option<(String, Caller)>> = const { RefCell::new(None) };
}

/// Puts back what was there before, also after a panic. Why: the threads of the host serve many requests.
struct Before(Option<(String, Caller)>);

impl Drop for Before {
    fn drop(&mut self) {
        let before = self.0.take();
        ASKED.with(|asked| *asked.borrow_mut() = before);
    }
}

/// Runs `run`, which serves the request of `caller` for `path`. Only the host calls it.
pub fn as_caller<Output>(path: &str, caller: Caller, run: impl FnOnce() -> Output) -> Output {
    let _before = Before(ASKED.with(|asked| asked.replace(Some((path.to_string(), caller)))));
    run()
}

/// Gives who asked `path`. A plugin asks for its own route.
pub fn of(path: &str) -> Caller {
    ASKED.with(|asked| asked.borrow().as_ref().filter(|(asked_path, _)| asked_path == path).map_or(Caller::Inside, |(_, caller)| *caller))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caller_is_known_for_the_route_that_it_asked_and_only_while_it_is_served() {
        assert_eq!(of("/api/one"), Caller::Inside);
        as_caller("/api/one", Caller::ThisComputerWithToken, || {
            assert_eq!(of("/api/one"), Caller::ThisComputerWithToken);
            // The route calls another one: that is a call from inside.
            assert_eq!(of("/api/two"), Caller::Inside);
            assert_eq!(std::thread::spawn(|| of("/api/one")).join().unwrap(), Caller::Inside);
        });
        assert!(std::panic::catch_unwind(|| as_caller("/api/one", Caller::ThisComputer, || panic!("a fault in a plugin"))).is_err());
        assert_eq!(of("/api/one"), Caller::Inside);
    }
}
