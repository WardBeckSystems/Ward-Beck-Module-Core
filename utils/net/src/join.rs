// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The multicast join of each listener of the Tap (Tap #9): it asks the `receive` gate of the install profile first.
//!
//! Why a separate file: the join is one job. The AoIP listener, the Discovery SAP (Session Announcement Protocol) listener, the network receivers and
//! the ANC (Ancillary data) receiver call it in place of `join_multicast_v4*`. In the profile `local`, no join gets to the network.
//! A local only adapter (adapter.rs, Wi-Fi by default) is refused too, also when the system would pick it.

use socket2::{InterfaceIndexOrAddress, Socket};
use std::io;
use std::net::Ipv4Addr;

/// Gives the error of a refused join, or None when the profile lets the Tap listen.
/// Why: join_v4 and the tests use the same text.
pub fn refused() -> Option<io::Error> {
    if wbs_common::profile::receive() {
        None
    } else {
        let profile_name = wbs_common::profile::current().name();
        Some(io::Error::new(io::ErrorKind::Unsupported, format!("profile {profile_name}: no multicast")))
    }
}

/// Gives the error of a join of `group` on the interface with the address `address` (UNSPECIFIED: the system picks), or
/// None when the profile and the adapter allow it. Why: a caller with a socket of the standard library joins itself.
pub fn refuse_join_on_address(group: Ipv4Addr, address: Ipv4Addr) -> Option<io::Error> {
    refused().or_else(|| crate::send::refuse_group(group, address).map(|refusal| io::Error::new(io::ErrorKind::Unsupported, refusal)))
}

/// Joins `group` on the interface `interface`: an interface index, or an interface address (`UNSPECIFIED` = the system
/// picks). Gives an error, and joins nothing, when the profile does not let the Tap listen (`local`) or the adapter is
/// local only.
///
/// Why: each multicast join of the Tap goes through this one gate. The callers already log a failed join and go on.
pub fn join_multicast_version_4(socket: &Socket, group: &Ipv4Addr, interface: InterfaceIndexOrAddress) -> io::Result<()> {
    let refusal = match interface {
        InterfaceIndexOrAddress::Address(address) => refuse_join_on_address(*group, address),
        // number 0: the system picks
        InterfaceIndexOrAddress::Index(0) => refuse_join_on_address(*group, Ipv4Addr::UNSPECIFIED),
        InterfaceIndexOrAddress::Index(index) => refused().or_else(|| refuse_adapter(index)),
    };
    if let Some(refusal) = refusal {
        return Err(refusal);
    }
    // Linux gives a socket each group that any program joined, on any interface. With a local only adapter here, the
    // socket gets only its own groups.
    #[cfg(target_os = "linux")]
    if crate::any_local_only() {
        let _ = socket.set_multicast_all_v4(false);
    }
    match interface {
        InterfaceIndexOrAddress::Address(address) => socket.join_multicast_v4(group, &address),
        index => socket.join_multicast_v4_n(group, &index),
    }
}

/// Gives the error of a join on the adapter with the system's number `index`, or None when it is not local only.
fn refuse_adapter(index: u32) -> Option<io::Error> {
    if !crate::is_local_only(index) {
        return None;
    }
    let refusal = crate::adapters().iter().find(|adapter| adapter.index == index)?.refusal();
    Some(io::Error::new(io::ErrorKind::Unsupported, refusal))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{set_adapters_for_test, NetworkAdapter};
    use socket2::{Domain, Protocol, Type};
    use wbs_common::profile::{self, Profile};

    /// The join on a wireless adapter is refused by its number, by its address and when the system picks it; the join on
    /// a wired one is as before. The loopback stands for both, so nothing goes to a real interface.
    #[test]
    fn a_wireless_adapter_refuses_each_join() {
        let _serial = profile::serial();
        profile::set_unsaved(Profile::Full);
        let index = wbs_sys::interfaces().into_iter().find(|(_, name)| name.starts_with("lo")).map_or(1, |(index, _)| index);
        let adapter = |medium| Some(vec![NetworkAdapter::new(index, "test0", medium, &[Ipv4Addr::LOCALHOST])]);
        let group: Ipv4Addr = "239.255.83.2".parse().unwrap();
        let ways = || [InterfaceIndexOrAddress::Index(index), InterfaceIndexOrAddress::Address(Ipv4Addr::LOCALHOST)];
        let open = || Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
        for medium in [wbs_sys::Medium::Wired, wbs_sys::Medium::Unknown] {
            set_adapters_for_test(adapter(medium));
            for way in ways() {
                let socket = open();
                join_multicast_version_4(&socket, &group, way).unwrap();
                #[cfg(target_os = "linux")]
                assert!(socket.multicast_all_v4().unwrap(), "the option is as before");
            }
        }
        set_adapters_for_test(adapter(wbs_sys::Medium::Wireless));
        for way in ways() {
            let refusal = join_multicast_version_4(&open(), &group, way).unwrap_err();
            assert_eq!(refusal.kind(), io::ErrorKind::Unsupported);
            assert!(refusal.to_string().starts_with("adapter test0 is wireless"), "{refusal}");
        }
        // the system picks: the adapter with the address that it would send from
        if let Some(std::net::IpAddr::V4(own)) = crate::send::way_out(group.into()) {
            set_adapters_for_test(Some(vec![NetworkAdapter::new(index, "test0", wbs_sys::Medium::Wireless, &[own])]));
            assert!(join_multicast_version_4(&open(), &group, InterfaceIndexOrAddress::Address(Ipv4Addr::UNSPECIFIED)).is_err());
            assert!(join_multicast_version_4(&open(), &group, InterfaceIndexOrAddress::Index(0)).is_err());
        }
        set_adapters_for_test(None);
    }

    #[test]
    fn local_refuses_each_join() {
        let _serial = profile::serial();
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
        let group: Ipv4Addr = "239.255.255.255".parse().unwrap();
        profile::set_unsaved(Profile::Local);
        let refusal = join_multicast_version_4(&socket, &group, InterfaceIndexOrAddress::Address(Ipv4Addr::UNSPECIFIED)).unwrap_err();
        assert_eq!(refusal.kind(), io::ErrorKind::Unsupported);
        assert_eq!(refusal.to_string(), "profile local: no multicast");
        assert!(join_multicast_version_4(&socket, &group, InterfaceIndexOrAddress::Index(1)).is_err());
        profile::set_unsaved(Profile::Listen);
        assert!(refused().is_none(), "listen receives");
        profile::set_unsaved(Profile::Full);
        assert!(refused().is_none(), "full receives");
    }
}
