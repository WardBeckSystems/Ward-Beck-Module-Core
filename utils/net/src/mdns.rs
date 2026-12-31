// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The Bonjour daemon of the Tap, which keeps off each local only adapter. Bonjour is the multicast form of DNS (Domain
//! Name System). See adapter.rs and Ward-Beck-Audio-Tap#183.
//!
//! Why: the daemon opens its own sockets on every interface, so the joins and the sends of wbs-net do not see it.

use mdns_sd::ServiceDaemon;

/// Starts a daemon. It leaves an adapter that is or becomes local only, and comes back to one that is opened.
pub fn service_daemon() -> mdns_sd::Result<ServiceDaemon> {
    let daemon = ServiceDaemon::new()?;
    let follower = daemon.clone();
    crate::follow_local_only(move |name, local_only| {
        let told = if local_only { follower.disable_interface(name) } else { follower.enable_interface(name) };
        if let Err(error) = told {
            wbs_log::warn("network", &format!("Bonjour on {name}: {error}"));
        }
    });
    Ok(daemon)
}
