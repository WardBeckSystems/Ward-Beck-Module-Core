// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The medium of a network interface: the loopback, a wire, a radio (Wi-Fi), or something made by software.
//!
//! Why (Ward-Beck-Audio-Tap#183): multicast on Wi-Fi takes the airtime of everybody near, so the Tap must know which
//! interface is wireless. Each OS (operating system) tells it in its own way:
//! - Linux: `/sys/class/net/<name>/phy80211` or `wireless`.
//! - Windows: the interface type 71 (IF_TYPE_IEEE80211) of GetIfEntry.
//! - macOS: the interface type "IEEE80211" of the System Configuration framework.
//!
//! The limit: a Wi-Fi bridge, a travel router or a telephone on USB (Universal Serial Bus) looks like a wire. What the
//! system does not tell is `Unknown`, never a guess.

/// What carries the packets of an interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Medium {
    Loopback,
    Wired,
    Wireless,
    /// made by software: a bridge, a tunnel, the interface of a container
    Virtual,
    /// the system does not tell
    Unknown,
}

impl Medium {
    /// Every medium. Why: `parse` looks in it.
    pub const ALL: [Medium; 5] = [Medium::Loopback, Medium::Wired, Medium::Wireless, Medium::Virtual, Medium::Unknown];

    /// Gives the name of the medium. Why: the JSON (JavaScript Object Notation) of the Tap and tap.json use it.
    pub fn name(self) -> &'static str {
        match self {
            Medium::Loopback => "loopback",
            Medium::Wired => "wired",
            Medium::Wireless => "wireless",
            Medium::Virtual => "virtual",
            Medium::Unknown => "unknown",
        }
    }

    /// Reads a name, in small or capital letters. Gives None for other text.
    pub fn parse(text: &str) -> Option<Medium> {
        let wanted = text.trim().to_ascii_lowercase();
        Medium::ALL.into_iter().find(|medium| medium.name() == wanted)
    }
}

/// Gives the medium of the interface `name` with the system's number `index`.
#[cfg(target_os = "linux")]
pub fn medium(_index: u32, name: &str) -> Medium {
    medium_in(std::path::Path::new("/sys/class/net"), name)
}

/// Gives the medium of the interface `name` from its folder in `interfaces` (Linux: /sys/class/net).
///
/// Why apart from `medium`: the tests give a folder of their own.
#[cfg(any(target_os = "linux", test))]
fn medium_in(interfaces: &std::path::Path, name: &str) -> Medium {
    /// The link types of the kernel (linux/if_arp.h, ARPHRD_ETHER and ARPHRD_LOOPBACK).
    const ETHERNET: &str = "1";
    const LOOPBACK: &str = "772";
    let folder = interfaces.join(name);
    let Ok(link_type) = std::fs::read_to_string(folder.join("type")) else { return Medium::Unknown };
    if link_type.trim() == LOOPBACK {
        Medium::Loopback
    } else if folder.join("phy80211").exists() || folder.join("wireless").exists() {
        Medium::Wireless
    } else if !folder.join("device").exists() {
        // no hardware behind it
        Medium::Virtual
    } else if link_type.trim() == ETHERNET {
        Medium::Wired
    } else {
        Medium::Unknown
    }
}

/// The first fields of MIB_IFROW (Windows iphlpapi), and the room of the rest. Why: GetIfEntry fills one.
#[cfg(windows)]
#[repr(C)]
struct InterfaceRow {
    name: [u16; 256],
    index: u32,
    interface_type: u32,
    rest: [u32; 85],
}

#[cfg(windows)]
#[link(name = "iphlpapi")]
extern "system" {
    fn GetIfEntry(row: *mut InterfaceRow) -> u32;
}

/// Gives the medium of the interface `name` with the system's number `index`.
#[cfg(windows)]
pub fn medium(index: u32, _name: &str) -> Medium {
    // MIB_IFROW is 860 bytes; a wrong size would let the system write past the row.
    const _: () = assert!(std::mem::size_of::<InterfaceRow>() == 860);
    let mut row = InterfaceRow { name: [0; 256], index, interface_type: 0, rest: [0; 85] };
    // SAFETY: the row has the size and the layout of MIB_IFROW, and lives during the call.
    if unsafe { GetIfEntry(&mut row) } != 0 {
        return Medium::Unknown;
    }
    // The interface types of ipifcons.h: Ethernet, the software loopback, a virtual interface, Wi-Fi and a tunnel.
    match row.interface_type {
        6 => Medium::Wired,
        24 => Medium::Loopback,
        53 | 131 => Medium::Virtual,
        71 => Medium::Wireless,
        _ => Medium::Unknown,
    }
}

#[cfg(target_os = "macos")]
mod system_configuration {
    //! The few calls of the System Configuration and Core Foundation frameworks that give the type of an interface.
    use std::ffi::{c_char, c_void, CStr};

    /// A Core Foundation object. Why: every call takes or gives one.
    type Reference = *const c_void;
    /// kCFStringEncodingUTF8. Why: the names are read as UTF-8.
    const UNICODE: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFArrayGetCount(array: Reference) -> isize;
        fn CFArrayGetValueAtIndex(array: Reference, position: isize) -> Reference;
        /// Copies a string as bytes that end with a zero. Why the other name: the system's own has a single letter.
        #[link_name = "CFStringGetCString"]
        fn copy_string(text: Reference, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFRelease(object: Reference);
    }
    #[link(name = "SystemConfiguration", kind = "framework")]
    extern "C" {
        fn SCNetworkInterfaceCopyAll() -> Reference;
        fn SCNetworkInterfaceGetBSDName(interface: Reference) -> Reference;
        fn SCNetworkInterfaceGetInterfaceType(interface: Reference) -> Reference;
    }

    /// Copies a Core Foundation string. Gives None for no string or a long one.
    fn text(string: Reference) -> Option<String> {
        if string.is_null() {
            return None;
        }
        let mut buffer = [0 as c_char; 128];
        // SAFETY: the buffer has the size that is given, and the call ends the text with a zero when it gives true.
        unsafe {
            (copy_string(string, buffer.as_mut_ptr(), buffer.len() as isize, UNICODE) != 0).then(|| CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned())
        }
    }

    /// Gives the type of the interface `name` ("Ethernet", "IEEE80211" …), or None when the system does not list it.
    pub fn interface_type(name: &str) -> Option<String> {
        // SAFETY: the array is ours to release (a Copy call); its members live as long as the array.
        unsafe {
            let all = SCNetworkInterfaceCopyAll();
            if all.is_null() {
                return None;
            }
            let found = (0..CFArrayGetCount(all))
                .map(|position| CFArrayGetValueAtIndex(all, position))
                .find(|interface| text(SCNetworkInterfaceGetBSDName(*interface)).as_deref() == Some(name))
                .and_then(|interface| text(SCNetworkInterfaceGetInterfaceType(interface)));
            CFRelease(all);
            found
        }
    }
}

/// Gives the medium of the interface `name` with the system's number `index`.
#[cfg(target_os = "macos")]
pub fn medium(_index: u32, name: &str) -> Medium {
    if name.starts_with("lo") {
        return Medium::Loopback;
    }
    match system_configuration::interface_type(name).as_deref() {
        Some("IEEE80211") => Medium::Wireless,
        Some("Ethernet") => Medium::Wired,
        _ if ["utun", "bridge", "gif", "stf"].iter().any(|prefix| name.starts_with(prefix)) => Medium::Virtual,
        _ => Medium::Unknown,
    }
}

/// Gives the medium on another system: nobody asked it.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn medium(_index: u32, _name: &str) -> Medium {
    Medium::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_back() {
        for medium in Medium::ALL {
            assert_eq!(Medium::parse(&medium.name().to_uppercase()), Some(medium));
        }
        assert_eq!(Medium::parse("radio"), None);
    }

    /// Each kind of interface, as the folders of /sys/class/net show it.
    #[test]
    fn each_kind_of_linux_interface() {
        let interfaces = std::env::temp_dir().join(format!("wbs-medium-{}", std::process::id()));
        let add = |name: &str, link_type: &str, folders: &[&str]| {
            std::fs::create_dir_all(interfaces.join(name)).unwrap();
            std::fs::write(interfaces.join(name).join("type"), format!("{link_type}\n")).unwrap();
            folders.iter().for_each(|folder| std::fs::create_dir(interfaces.join(name).join(folder)).unwrap());
        };
        add("lo", "772", &[]);
        add("enp1s0", "1", &["device"]);
        add("wlp2s0", "1", &["device", "phy80211", "wireless"]);
        add("old-radio", "1", &["device", "wireless"]);
        add("docker0", "1", &[]);
        add("tun0", "65534", &[]);
        add("wwan0", "65534", &["device"]);
        let found: Vec<Medium> = ["lo", "enp1s0", "wlp2s0", "old-radio", "docker0", "tun0", "wwan0", "gone"].iter().map(|name| medium_in(&interfaces, name)).collect();
        std::fs::remove_dir_all(&interfaces).unwrap();
        use Medium::*;
        assert_eq!(found, [Loopback, Wired, Wireless, Wireless, Virtual, Virtual, Unknown, Unknown]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_loopback_of_this_machine() {
        assert_eq!(medium(1, "lo"), Medium::Loopback);
    }
}
