// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The send gate, the partner of the multicast join (join.rs): a sender asks it before a packet leaves, and it refuses
//! what would leave by a local only adapter (adapter.rs, Ward-Beck-Audio-Tap#183).
//!
//! Why: each sender made its own socket, and "no interface chosen" lets the system pick Wi-Fi. The gate asks the system
//! which way a packet goes. On a machine with no local only adapter and no send budget the gate refuses nothing: the
//! sockets, their options and the packets are the same as without it.
//!
//! A `GatedSocket` also counts each packet in the account of its module and adapter, and keeps the send budget of the
//! adapter (budget.rs).

use crate::adapter::{adapters, any_local_only, generation, AdapterPolicy, NetworkAdapter};
use crate::budget::{account, Account, Budget, Traffic, OTHER_MODULE};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long an answer of the system is kept. Why: a route can change (a cable is pulled) with no change of an adapter.
const ASK_AGAIN: Duration = Duration::from_secs(2);
/// The bytes of the IPv4 (Internet Protocol version 4) header and the UDP header of each datagram. Why: a send budget
/// is in the bytes that go on the air, and the gate sees the bytes after these headers.
pub const HEADER_BYTES: usize = 28;
/// The most destinations that a gate remembers.
const MAXIMUM_REMEMBERED: usize = 1024;

/// Gives the own address that the system would send from to `destination`, or None when there is no way.
/// Why: it names the adapter. A UDP (User Datagram Protocol) connect sends no packets.
pub(crate) fn way_out(destination: IpAddr) -> Option<IpAddr> {
    let socket = UdpSocket::bind(if destination.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    let _ = socket.set_broadcast(true);
    socket.connect((destination, 9)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Finds the adapter with the IPv4 (Internet Protocol version 4) address `address`.
fn with_address(adapters: &[NetworkAdapter], address: IpAddr) -> Option<&NetworkAdapter> {
    adapters.iter().find(|adapter| adapter.addresses.iter().any(|own| IpAddr::V4(*own) == address))
}

/// The interface that a sender chose for its multicast: the address, and the number of its adapter when it was chosen.
/// Why the number: the address of a Wi-Fi adapter changes, and the socket stays on the adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chosen {
    address: Ipv4Addr,
    index: Option<u32>,
}

/// Gives the adapter by which a packet to `destination` would leave, or None when it stays on this machine or has no
/// way. `way_out` tells the system's choice. Why a function of its values: the tests give the adapters and the ways.
fn adapter_of_way(adapters: &[NetworkAdapter], chosen: Option<Chosen>, destination: IpAddr, way_out: impl Fn(IpAddr) -> Option<IpAddr>) -> Option<&NetworkAdapter> {
    // to this machine itself: the packet leaves by no adapter
    if destination.is_loopback() || with_address(adapters, destination).is_some() {
        return None;
    }
    match chosen.filter(|_| destination.is_multicast()) {
        Some(Chosen { address, index }) => adapters.iter().find(|adapter| Some(adapter.index) == index).or_else(|| with_address(adapters, address.into())),
        None => with_address(adapters, way_out(destination)?),
    }
}

/// Gives the local only adapter by which a packet to `destination` would leave, or None when it may go.
fn closed_way(adapters: &[NetworkAdapter], chosen: Option<Chosen>, destination: IpAddr, way_out: impl Fn(IpAddr) -> Option<IpAddr>) -> Option<&NetworkAdapter> {
    adapter_of_way(adapters, chosen, destination, way_out).filter(|adapter| adapter.policy == AdapterPolicy::LocalOnly)
}

/// Gives the reason why a multicast join on `address` is refused by its adapter (UNSPECIFIED: the system picks for
/// `group`), or None. Why: join.rs asks it.
pub(crate) fn refuse_group(group: Ipv4Addr, address: Ipv4Addr) -> Option<String> {
    if !any_local_only() {
        return None;
    }
    let chosen = (!address.is_unspecified()).then_some(Chosen { address, index: None });
    closed_way(&adapters(), chosen, group.into(), way_out).map(NetworkAdapter::refusal)
}

/// An answer that the gate gave: the generation of the adapters, the time, and the refusal.
type Answer = (u64, Instant, Option<String>);

/// The way of the packets to one destination: the refusal of its adapter, and the account and the budget there.
#[derive(Clone, Default)]
pub(crate) struct Way {
    /// the reason why nothing may leave by the adapter
    pub(crate) refusal: Option<String>,
    /// None: the packets stay on this machine, or have no way
    pub(crate) account: Option<Arc<Account>>,
    pub(crate) budget: Option<Budget>,
}

/// The gate of one sender.
pub struct SendGate {
    chosen: Option<Chosen>,
    answers: Mutex<BTreeMap<IpAddr, Answer>>,
    /// the name under which the packets are counted
    module: &'static str,
    traffic: Traffic,
    ways: Mutex<BTreeMap<IpAddr, (u64, Instant, Way)>>,
}

impl Default for SendGate {
    fn default() -> SendGate {
        SendGate { chosen: None, answers: Mutex::default(), module: OTHER_MODULE, traffic: Traffic::default(), ways: Mutex::default() }
    }
}

impl SendGate {
    /// Makes the gate of a socket whose multicast leaves by the interface with the address `interface` (None: the system
    /// picks).
    pub fn new(interface: Option<Ipv4Addr>) -> SendGate {
        let index = |address: Ipv4Addr| with_address(&adapters(), address.into()).map(|adapter| adapter.index).filter(|index| *index != 0);
        SendGate { chosen: interface.map(|address| Chosen { address, index: index(address) }), ..SendGate::default() }
    }

    /// Names the module of the sender and what it sends. Why: the packets are counted for each module, and a budget
    /// stops media where it drops an announcement (budget.rs).
    pub fn for_module(mut self, module: &'static str, traffic: Traffic) -> SendGate {
        (self.module, self.traffic) = (module, traffic);
        self
    }

    /// Gives the way to `destination` now: asked again after a change of the adapters and each `ASK_AGAIN`.
    pub(crate) fn way(&self, destination: IpAddr) -> Way {
        let (generation, now) = (generation(), Instant::now());
        let mut ways = self.ways.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((asked, at, way)) = ways.get(&destination) {
            if *asked == generation && now.saturating_duration_since(*at) < ASK_AGAIN {
                return way.clone();
            }
        }
        if ways.len() >= MAXIMUM_REMEMBERED {
            ways.clear();
        }
        let adapters = adapters();
        let way = match adapter_of_way(&adapters, self.chosen, destination, way_out) {
            Some(adapter) if adapter.policy == AdapterPolicy::LocalOnly => Way { refusal: Some(adapter.refusal()), account: None, budget: None },
            Some(adapter) => Way { refusal: None, account: Some(account(&adapter.name, self.module)), budget: adapter.send_budget },
            None => Way::default(),
        };
        ways.insert(destination, (generation, now, way.clone()));
        way
    }

    /// Takes one datagram of `length` bytes to `destination`: counts it with its `HEADER_BYTES`, or gives the reason why
    /// it must not go (the adapter is local only, or its send budget is passed).
    pub fn admit(&self, destination: IpAddr, length: usize) -> Result<(), String> {
        let way = self.way(destination);
        match (way.refusal, way.account) {
            (Some(refusal), _) => Err(refusal),
            (None, Some(account)) => account.admit(way.budget, self.traffic, length + HEADER_BYTES, destination.is_multicast(), Instant::now()),
            (None, None) => Ok(()),
        }
    }

    /// Counts a packet to `destination` that the system did not take.
    fn count_error(&self, destination: IpAddr) {
        let ways = self.ways.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, _, Way { account: Some(account), .. })) = ways.get(&destination) {
            account.count_error();
        }
    }

    /// Gives the reason why nothing may be sent to `destination` now, or None when it may.
    pub fn refusal(&self, destination: IpAddr) -> Option<String> {
        if !any_local_only() {
            return None;
        }
        let (generation, now) = (generation(), Instant::now());
        let mut answers = self.answers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((asked, at, refusal)) = answers.get(&destination) {
            if *asked == generation && now.saturating_duration_since(*at) < ASK_AGAIN {
                return refusal.clone();
            }
        }
        if answers.len() >= MAXIMUM_REMEMBERED {
            answers.clear();
        }
        let refusal = closed_way(&adapters(), self.chosen, destination, way_out).map(NetworkAdapter::refusal);
        answers.insert(destination, (generation, now, refusal.clone()));
        refusal
    }
}

/// Gives the reason why nothing may be sent to `destination` now, or None. Why: a sender with a connected socket and no
/// multicast (a camera, a tally display) has no `GatedSocket`.
pub fn refuse_send(destination: IpAddr) -> Option<String> {
    static GATE: OnceLock<SendGate> = OnceLock::new();
    GATE.get_or_init(SendGate::default).refusal(destination)
}

/// A UDP socket behind the send gate. Each sender of audio, lighting and announcements sends with one.
pub struct GatedSocket {
    socket: Socket,
    gate: SendGate,
}

impl GatedSocket {
    /// Puts a socket behind the gate. Its multicast leaves by the interface that the system picks, until `set_interface`.
    pub fn new(socket: Socket) -> GatedSocket {
        GatedSocket { socket, gate: SendGate::new(None) }
    }

    /// Names the module of the sender and what it sends (`SendGate::for_module`). The name stays through
    /// `set_interface`.
    pub fn for_module(mut self, module: &'static str, traffic: Traffic) -> GatedSocket {
        self.gate = self.gate.for_module(module, traffic);
        self
    }

    /// Puts a socket behind the gate that is bound to `address`, so that its multicast leaves by that interface already.
    pub fn bound_to(socket: Socket, address: Ipv4Addr) -> GatedSocket {
        GatedSocket { socket, gate: SendGate::new(Some(address)) }
    }

    /// Opens a socket for multicast from the address of this host, with the time to live `time_to_live`. This machine
    /// hears it too.
    pub fn multicast(time_to_live: u32) -> io::Result<GatedSocket> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_multicast_ttl_v4(time_to_live)?;
        socket.set_multicast_loop_v4(true)?;
        let host = crate::host_ip_version_4();
        // with no network, or when the address is gone, the system picks
        let interface = (!host.is_loopback() && socket.set_multicast_if_v4(&host).is_ok()).then_some(host);
        Ok(GatedSocket { socket, gate: SendGate::new(interface) })
    }

    /// Sets the interface of the multicast packets by its address; None = the system picks. An error means that the
    /// address is not one of this machine.
    pub fn set_interface(&mut self, interface: Option<Ipv4Addr>) -> io::Result<()> {
        self.socket.set_multicast_if_v4(&interface.unwrap_or(Ipv4Addr::UNSPECIFIED))?;
        self.gate = SendGate::new(interface).for_module(self.gate.module, self.gate.traffic);
        Ok(())
    }

    /// Gives the socket. Why: the options that only one sender needs.
    pub fn socket(&self) -> &Socket {
        &self.socket
    }

    /// Sends one datagram, or gives an error of the kind `Unsupported` when it would leave by a local only adapter or
    /// pass the send budget of its adapter.
    pub fn send_to(&self, datagram: &[u8], destination: impl Into<SocketAddr>) -> io::Result<usize> {
        let destination = destination.into();
        match self.gate.admit(destination.ip(), datagram.len()) {
            Err(refusal) => Err(io::Error::new(io::ErrorKind::Unsupported, refusal)),
            Ok(()) => self.socket.send_to(datagram, &SockAddr::from(destination)).inspect_err(|_| self.gate.count_error(destination.ip())),
        }
    }

    /// Gives the plain socket of a sender that keeps its socket and does not ask the gate for each packet. When the gate
    /// refuses multicast now, the socket sends on the loopback: this machine still hears it, and nothing leaves. `what`
    /// names the packets in the log.
    pub fn into_socket_kept_local(self, what: &str) -> io::Result<Socket> {
        /// A group of the range for one organisation. Why: the gate needs a destination.
        const ANY_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 255);
        if let Some(refusal) = self.gate.refusal(ANY_GROUP.into()) {
            self.socket.set_multicast_if_v4(&Ipv4Addr::LOCALHOST)?;
            wbs_log::log_limited(wbs_log::Level::Warn, "network", &format!("kept-local {what}"), Duration::from_secs(300), &format!("{what} stays on this computer: {refusal}"));
        }
        Ok(self.socket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::set_adapters_for_test;
    use wbs_common::profile;
    use wbs_sys::Medium;

    const WIRED: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 5);
    const RADIO: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 5);
    const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 83, 1);

    /// The adapters of a laptop on a dock.
    fn laptop() -> Vec<NetworkAdapter> {
        vec![
            NetworkAdapter::new(1, "lo", Medium::Loopback, &[Ipv4Addr::LOCALHOST]),
            NetworkAdapter::new(2, "enp1s0", Medium::Wired, &[WIRED]),
            NetworkAdapter::new(3, "wlp2s0", Medium::Wireless, &[RADIO]),
        ]
    }

    /// Tells if a packet of the laptop may go, when the system's own way is `way`.
    fn may_go(chosen: Option<Ipv4Addr>, destination: &str, way: Option<Ipv4Addr>) -> bool {
        let chosen = chosen.map(|address| Chosen { address, index: None });
        closed_way(&laptop(), chosen, destination.parse().unwrap(), |_| way.map(IpAddr::V4)).is_none()
    }

    #[test]
    fn nothing_leaves_by_the_radio() {
        assert!(may_go(Some(WIRED), "239.69.1.1", Some(RADIO)), "the chosen interface decides");
        assert!(!may_go(Some(RADIO), "239.69.1.1", Some(WIRED)));
        assert!(!may_go(None, "239.69.1.1", Some(RADIO)), "no choice does not mean Wi-Fi");
        assert!(may_go(None, "239.69.1.1", Some(WIRED)));
        assert!(!may_go(None, "10.0.0.7", Some(RADIO)), "one address over the radio");
        assert!(!may_go(Some(WIRED), "10.0.0.7", Some(RADIO)), "the choice is for multicast only");
        assert!(may_go(None, "127.0.0.1", None));
        assert!(may_go(None, &RADIO.to_string(), Some(RADIO)), "its own address stays on this machine");
        assert!(may_go(None, "239.69.1.1", None), "no way: the send itself fails, as before");
    }

    #[test]
    fn a_new_address_does_not_open_the_radio() {
        let mut adapters = laptop();
        adapters[2].addresses = vec![Ipv4Addr::new(198, 51, 100, 77)];
        let chosen = Some(Chosen { address: RADIO, index: Some(3) });
        assert!(closed_way(&adapters, chosen, GROUP.into(), |_| None).is_some());
    }

    /// The system's way to this machine is this machine. Why: the gate takes the adapter from that address.
    #[test]
    fn the_system_tells_its_way() {
        assert_eq!(way_out(Ipv4Addr::LOCALHOST.into()), Some(Ipv4Addr::LOCALHOST.into()));
    }

    /// Gives a receiver of `GROUP` on the loopback. Why: a test must not send on a real interface.
    fn receiver() -> (UdpSocket, SocketAddr) {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        socket.join_multicast_v4(&GROUP, &Ipv4Addr::LOCALHOST).unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        let port = socket.local_addr().unwrap().port();
        (socket, SocketAddr::from((GROUP, port)))
    }

    /// The same sender on the loopback, once as a wired and once as a wireless adapter: the gate follows the change with
    /// the socket open, and what a wired adapter sends is byte for byte what was given.
    #[test]
    fn an_open_socket_follows_the_adapter() {
        let _serial = profile::serial();
        let adapter = |medium| Some(vec![NetworkAdapter::new(1, "test0", medium, &[Ipv4Addr::LOCALHOST])]);
        let (receiver, destination) = receiver();
        let mut buffer = [0u8; 64];
        set_adapters_for_test(adapter(Medium::Wired));
        let mut socket = GatedSocket::new(Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap());
        socket.set_interface(Some(Ipv4Addr::LOCALHOST)).unwrap();
        for medium in [Medium::Wired, Medium::Virtual, Medium::Unknown] {
            set_adapters_for_test(adapter(medium));
            assert_eq!(socket.send_to(b"wired", destination).unwrap(), 5);
            let length = receiver.recv(&mut buffer).unwrap();
            assert_eq!(&buffer[..length], b"wired", "{medium:?}");
        }
        set_adapters_for_test(adapter(Medium::Wireless));
        let refusal = socket.send_to(b"radio", destination).unwrap_err();
        assert_eq!(refusal.kind(), io::ErrorKind::Unsupported);
        assert_eq!(refusal.to_string(), "adapter test0 is wireless: local only (\"adapters\" in tap.json changes it)");
        assert!(receiver.recv(&mut buffer).is_err(), "nothing was sent");
        set_adapters_for_test(adapter(Medium::Wired));
        socket.send_to(b"again", destination).unwrap();
        assert_eq!(receiver.recv(&mut buffer).unwrap(), 5);
        set_adapters_for_test(None);
    }

    /// Gives the entry of GET /api/ports for the module `module` on the adapter `adapter`.
    fn entry(adapter: &str, module: &str) -> serde_json::Value {
        let sends = crate::budget::sends_json();
        sends.as_array().unwrap().iter().find(|entry| entry["adapter"] == adapter && entry["module"] == module).cloned().unwrap_or_default()
    }

    /// A wireless adapter that a person opened, with a small budget: the packets over it do not reach the receiver, the
    /// counts say so, and a wired adapter has no limit and the same bytes as before.
    #[test]
    fn a_socket_keeps_the_send_budget_of_its_adapter() {
        let _serial = profile::serial();
        let adapter = |name: &str, medium, budget| {
            let mut adapter = NetworkAdapter::new(1, name, medium, &[Ipv4Addr::LOCALHOST]);
            (adapter.policy, adapter.send_budget) = (AdapterPolicy::Full, budget);
            Some(vec![adapter])
        };
        let (receiver, destination) = receiver();
        receiver.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let received = || std::iter::from_fn(|| receiver.recv(&mut [0u8; 64]).ok()).count();
        set_adapters_for_test(adapter("budget0", Medium::Wireless, Some(Budget { packets: 5, bytes: 10_000 })));
        let mut socket = GatedSocket::new(Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap()).for_module("budget-test", Traffic::Announcement);
        socket.set_interface(Some(Ipv4Addr::LOCALHOST)).unwrap();
        let results: Vec<_> = (0..12).map(|_| socket.send_to(b"radio", destination)).collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 5);
        let refusal = results[11].as_ref().unwrap_err();
        assert_eq!(refusal.kind(), io::ErrorKind::Unsupported);
        assert_eq!(refusal.to_string(), "over the send budget of adapter budget0 for budget-test (5 packets and 10000 bytes each second)");
        assert_eq!(received(), 5, "what was over the budget did not leave");
        let counted = entry("budget0", "budget-test");
        assert_eq!((counted["packets"].as_u64(), counted["bytes"].as_u64(), counted["multicast_packets"].as_u64(), counted["dropped"].as_u64()), (Some(5), Some(5 * (5 + HEADER_BYTES as u64)), Some(5), Some(7)));
        // the same socket on a wire: no limit
        set_adapters_for_test(adapter("wire0", Medium::Wired, None));
        for _ in 0..40 {
            assert_eq!(socket.send_to(b"wired", destination).unwrap(), 5);
        }
        assert_eq!(received(), 40);
        assert_eq!(entry("wire0", "budget-test")["packets"].as_u64(), Some(40));
        // media is stopped, and stays stopped
        set_adapters_for_test(adapter("budget1", Medium::Wireless, Some(Budget { packets: 5, bytes: 10_000 })));
        let stream = GatedSocket::bound_to(Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap(), Ipv4Addr::LOCALHOST).for_module("budget-test", Traffic::Media);
        stream.socket().set_multicast_if_v4(&Ipv4Addr::LOCALHOST).unwrap();
        assert_eq!((0..8).filter(|_| stream.send_to(b"media", destination).is_ok()).count(), 5);
        std::thread::sleep(Duration::from_millis(400));
        assert!(stream.send_to(b"media", destination).unwrap_err().to_string().contains("stopped until the Tap starts again"));
        assert!(entry("budget1", "budget-test")["stopped"].is_string());
        assert_eq!(crate::budget::send_warnings(&crate::budget::sends_json()).len(), 1);
        // to this machine itself nothing is counted or limited
        let own = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        for _ in 0..20 {
            stream.send_to(b"own", own.local_addr().unwrap()).unwrap();
        }
        set_adapters_for_test(None);
    }

    /// The rate of a transmitter is asked before it starts.
    #[test]
    fn a_transmitter_is_refused_before_it_starts() {
        let _serial = profile::serial();
        let mut radio = NetworkAdapter::new(1, "rate0", Medium::Wireless, &[Ipv4Addr::LOCALHOST]);
        set_adapters_for_test(Some(vec![radio.clone()]));
        let ask = |packets: f64, bytes: f64| crate::budget::refuse_rate("rate-test", Some(Ipv4Addr::LOCALHOST), GROUP.into(), packets, bytes);
        assert_eq!(ask(8_000.0, 608_000.0), None, "local only: the gate refuses each packet, not the start");
        (radio.policy, radio.send_budget) = (AdapterPolicy::Full, Some(Budget::WIRELESS));
        set_adapters_for_test(Some(vec![radio]));
        assert_eq!(ask(1_000.0, 328_000.0), None, "one stereo stream of 1 millisecond packets");
        assert!(ask(8_000.0, 608_000.0).unwrap().contains("more than the send budget of adapter rate0"));
        set_adapters_for_test(Some(vec![NetworkAdapter::new(1, "rate1", Medium::Wired, &[Ipv4Addr::LOCALHOST])]));
        assert_eq!(ask(80_000.0, 60_800_000.0), None, "a wire has no budget");
        set_adapters_for_test(None);
    }

    /// The options of the socket are those that the senders set themselves before the gate.
    #[test]
    fn a_multicast_socket_has_the_same_options_as_before() {
        let _serial = profile::serial();
        set_adapters_for_test(Some(vec![NetworkAdapter::new(1, "lo", Medium::Loopback, &[Ipv4Addr::LOCALHOST])]));
        let before = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
        before.set_multicast_ttl_v4(16).unwrap();
        before.set_multicast_loop_v4(true).unwrap();
        let host = crate::host_ip_version_4();
        if !host.is_loopback() {
            let _ = before.set_multicast_if_v4(&host);
        }
        let gated = GatedSocket::multicast(16).unwrap();
        let options = |socket: &Socket| (socket.multicast_ttl_v4().unwrap(), socket.multicast_loop_v4().unwrap(), socket.multicast_if_v4().unwrap(), socket.tos().unwrap(), socket.broadcast().unwrap());
        assert_eq!(options(&before), options(gated.socket()));
        assert_eq!(options(&before), options(&gated.into_socket_kept_local("test").unwrap()));
        set_adapters_for_test(None);
    }

    /// A sender that keeps its socket stays on this machine when the host is on the radio.
    #[test]
    fn a_kept_socket_stays_on_the_loopback() {
        let _serial = profile::serial();
        let host = crate::host_ip_version_4();
        set_adapters_for_test(Some(vec![NetworkAdapter::new(9, "test0", Medium::Wireless, &[host])]));
        let socket = GatedSocket::multicast(1).unwrap().into_socket_kept_local("test").unwrap();
        set_adapters_for_test(None);
        if !host.is_loopback() {
            assert_eq!(socket.multicast_if_v4().unwrap(), Ipv4Addr::LOCALHOST);
        }
    }
}
