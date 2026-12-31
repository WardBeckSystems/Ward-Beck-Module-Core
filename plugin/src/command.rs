// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The commands as they are made: one listener hears each accepted POST to a command route, whoever makes it: a page over
//! HTTP (HyperText Transfer Protocol), LOGIC, a hardware control surface or a network control protocol
//! (XTM (Ward-Beck XTM console) #347).
//!
//! Why here: a plugin sets another one only through `route_post` (or `params::set`, which uses it), so this is the one
//! place that all of them pass. The host gives the listener: its command journal.
//!
//! One change is heard one time. A command often makes others: POST /api/params sets a fader with POST /api/faders. Only
//! the outer one is heard. The exception is a command that does not say what it changes (a snapshot recall, an undo): what
//! it sets is heard too, with the outer route as its `cause`.
//!
//! In a Tap of more than one process, the process that makes a command hears it. The process that carries it out runs it
//! `within` that command, so it does not hear it again.
//!
//! The listener runs on the thread that made the command, which can be a control thread: it must not wait.

use crate::{rewindle, Reply, RouteResult};
use std::cell::Cell;
use std::sync::OnceLock;
use std::time::SystemTime;

/// One accepted command, for the listener.
pub struct Command<'a> {
    /// the route: "/api/faders"
    pub path: &'a str,
    pub body: &'a str,
    /// who made it: the client of the change log (rewindle.rs), or "tap/<thread name>" when nobody gave a name
    pub from: String,
    /// when it was made, before it was carried out
    pub at: SystemTime,
    /// the route of the command that made this one, when that one does not say what it changes
    pub cause: Option<&'static str>,
}

/// What the host wants to hear.
#[derive(Clone, Copy)]
pub struct Listener {
    /// the command routes
    pub routes: &'static [&'static str],
    /// those of `routes` whose body does not say what they change
    pub indirect: &'static [&'static str],
    pub hear: fn(Command),
}

static LISTENER: OnceLock<Listener> = OnceLock::new();

thread_local! {
    /// The command that this thread carries out now.
    static CURRENT: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// Gives the listener (one time, by the host). Without one nothing is heard.
pub fn provide_listener(listener: Listener) {
    let _ = LISTENER.set(listener);
}

/// Gives the command that this thread carries out now. Why: the host sends it with a call to another process.
pub fn current() -> Option<&'static str> {
    CURRENT.get()
}

/// Puts the outer command back at its end, also after a panic (the thread serves the next request).
struct Scope(Option<&'static str>);

impl Scope {
    fn enter(route: &'static str) -> Scope {
        Scope(CURRENT.replace(Some(route)))
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}

/// Gives `path` as a command route of `listener`.
fn command_route(listener: &Listener, path: &str) -> Option<&'static str> {
    listener.routes.iter().copied().find(|route| *route == path)
}

/// Runs `act` as a part of the command `path`, which was heard elsewhere (or is heard by the caller). A path that is no
/// command changes nothing. Why: a command that came from another process, and the fade of a recall on its own thread.
pub fn within<Output>(path: &str, act: impl FnOnce() -> Output) -> Output {
    let _scope = LISTENER.get().and_then(|listener| command_route(listener, path)).map(Scope::enter);
    act()
}

/// Carries out the command `path` with `act` and, when it was accepted, lets the listener hear it.
///
/// Why public: a plugin that changes another one through a service and not through `route_post` (an NMOS (Networked Media
/// Open Specifications) IS-05 controller connects a receiver) says with it which command that is.
pub fn run(path: &str, body: &str, act: impl FnOnce() -> Option<RouteResult>) -> Option<RouteResult> {
    run_for(LISTENER.get(), path, body, act)
}

/// `run` for a given listener. Why: the tests give their own.
fn run_for(listener: Option<&Listener>, path: &str, body: &str, act: impl FnOnce() -> Option<RouteResult>) -> Option<RouteResult> {
    let Some((listener, route)) = listener.and_then(|listener| Some((listener, command_route(listener, path)?))) else { return act() };
    let at = SystemTime::now();
    let cause = current();
    let result = {
        let _scope = Scope::enter(route);
        act()
    };
    let new = cause.is_none_or(|outer| listener.indirect.contains(&outer));
    if new && result.as_ref().is_some_and(accepted) {
        (listener.hear)(Command { path, body, from: origin(), at, cause });
    }
    result
}

/// Tells if a route took the command.
fn accepted(result: &RouteResult) -> bool {
    match result {
        Ok(Reply::Empty(status) | Reply::Json(status, _) | Reply::Raw(status, _, _)) => *status < 400,
        Ok(Reply::Html(_)) => true,
        Err(_) => false,
    }
}

/// Gives who makes the command of this thread. Why the thread: the control protocols and MIDI (Musical Instrument Digital
/// Interface) give the change log no name, and each thread of the Tap is named "<module>-<job>".
fn origin() -> String {
    let client = rewindle::client().name;
    if client != "tap" {
        return client;
    }
    match thread_name() {
        Some(name) => format!("tap/{name}"),
        None => client,
    }
}

/// Gives the name of this thread. Linux gives a thread without its own name that of the thread that started it.
fn thread_name() -> Option<String> {
    let own = std::thread::current().name().map(String::from);
    #[cfg(target_os = "linux")]
    let own = own.or_else(|| std::fs::read_to_string("/proc/thread-self/comm").ok().map(|name| name.trim_end().to_string()));
    own.filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// What one test heard: (path, from, cause).
    type Heard = (String, String, Option<&'static str>);

    thread_local! {
        static HEARD: RefCell<Vec<Heard>> = const { RefCell::new(Vec::new()) };
    }

    const TEST: Listener = Listener {
        routes: &["/api/faders", "/api/params", "/api/racks", "/api/snapshot"],
        indirect: &["/api/snapshot"],
        hear: |command| HEARD.with_borrow_mut(|heard| heard.push((command.path.into(), command.from, command.cause))),
    };

    fn post(path: &str, act: impl FnOnce() -> Option<RouteResult>) -> Option<RouteResult> {
        run_for(Some(&TEST), path, "{}", act)
    }

    fn done() -> Option<RouteResult> {
        Some(Ok(Reply::Empty(200)))
    }

    fn heard() -> Vec<Heard> {
        HEARD.take()
    }

    #[test]
    fn one_change_is_heard_one_time() {
        rewindle::as_client(rewindle::Who::named("page"), || {
            post("/api/params", || post("/api/faders", || post("/api/racks", done)));
        });
        assert_eq!(heard(), [("/api/params".to_string(), "page".to_string(), None)]);
        // A route that is no command hides nothing.
        post("/api/streamdeck", || post("/api/faders", done));
        assert_eq!(heard().len(), 1);
    }

    #[test]
    fn what_a_recall_sets_is_heard_with_its_cause() {
        rewindle::as_client(rewindle::Who::named("logic"), || {
            post("/api/snapshot", || post("/api/faders", || post("/api/racks", done)));
        });
        let from = "logic".to_string();
        assert_eq!(heard(), [("/api/faders".to_string(), from.clone(), Some("/api/snapshot")), ("/api/snapshot".to_string(), from, None)]);
    }

    #[test]
    fn a_refused_command_is_not_heard() {
        post("/api/faders", || Some(Err("no".into())));
        post("/api/faders", || Some(Ok(Reply::Json(409, Vec::new()))));
        post("/api/faders", || None);
        assert_eq!(heard(), []);
    }

    /// Why: a thread that serves requests goes on after a panic, and its next command must be heard.
    #[test]
    fn a_panic_does_not_hide_the_next_command() {
        let result = std::panic::catch_unwind(|| post("/api/params", || panic!("the test")));
        assert!(result.is_err());
        assert_eq!(current(), None);
        post("/api/faders", done);
        assert_eq!(heard().len(), 1);
    }

    #[test]
    fn a_thread_names_a_command_that_has_no_client() {
        let from = std::thread::Builder::new().name("ember-provider".into()).spawn(|| {
            post("/api/faders", done);
            heard().remove(0).1
        });
        assert_eq!(from.unwrap().join().unwrap(), "tap/ember-provider");
    }
}
