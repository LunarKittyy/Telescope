//! The names a Browser camera link can use. One is this computer's `.local` name, which Telescope answers for over mDNS
//! if nothing else does. The other is its Tailscale name.

use super::mdns::{self, Responder};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Tailscale's own resolver, which names every address on the tailnet.
const TAILSCALE_DNS: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 100, 100, 100)), 53);
const TAILSCALE_WAIT: Duration = Duration::from_millis(800);
/// How long a device gets to say its name.
const DEVICE_WAIT: Duration = Duration::from_secs(1);

/// What the card can link to besides an address.
pub trait Names: Send {
    /// Starts answering for the `.local` name. `changed` is told when something below changes.
    fn start(&mut self, changed: Arc<dyn Fn() + Send + Sync>);
    fn stop(&mut self);
    /// "computer.local", None when this computer's name can't be one.
    fn local(&self) -> Option<String>;
    /// Another machine on this network answers to the `.local` name.
    fn taken(&self) -> bool;
    /// "computer.tailnet.ts.net", once it's known.
    fn tailscale(&self) -> Option<String>;
    /// Looks again with the addresses this computer has now.
    fn refresh(&mut self, addresses: &[String]);
    /// For diagnostics, without the names.
    fn status(&self) -> &'static str;
}

/// Links by address only.
pub struct NoNames;

impl Names for NoNames {
    fn start(&mut self, _changed: Arc<dyn Fn() + Send + Sync>) {}
    fn stop(&mut self) {}
    fn local(&self) -> Option<String> {
        None
    }
    fn taken(&self) -> bool {
        false
    }
    fn tailscale(&self) -> Option<String> {
        None
    }
    fn refresh(&mut self, _addresses: &[String]) {}
    fn status(&self) -> &'static str {
        "none"
    }
}

/// This computer's.
#[derive(Default)]
pub struct SystemNames {
    responder: Option<Responder>,
    changed: Option<Arc<dyn Fn() + Send + Sync>>,
    tailscale: Arc<Mutex<Option<String>>>,
    asking: Arc<AtomicBool>,
}

impl Names for SystemNames {
    fn start(&mut self, changed: Arc<dyn Fn() + Send + Sync>) {
        self.changed = Some(changed.clone());
        if self.responder.is_none() {
            self.responder = self.local().and_then(|name| Responder::start(name, move || changed()));
        }
    }

    fn stop(&mut self) {
        self.responder = None;
        self.changed = None;
    }

    fn local(&self) -> Option<String> {
        label(&crate::util::dns_hostname()).map(|label| format!("{label}.local"))
    }

    fn taken(&self) -> bool {
        self.responder.as_ref().is_some_and(|r| r.state() == mdns::State::Taken)
    }

    fn tailscale(&self) -> Option<String> {
        self.tailscale.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn refresh(&mut self, addresses: &[String]) {
        let ours = addresses.iter().filter_map(|a| a.parse::<Ipv4Addr>().ok()).find(|a| crate::net::classify(*a) == Some("tailscale"));
        let Some(ours) = ours else {
            self.tailscale.lock().unwrap_or_else(|e| e.into_inner()).take();
            return;
        };
        let (Some(changed), false) = (self.changed.clone(), self.asking.swap(true, Ordering::SeqCst)) else { return };
        let (found, asking) = (self.tailscale.clone(), self.asking.clone());
        std::thread::spawn(move || {
            let name = reverse_name(TAILSCALE_DNS, ours, TAILSCALE_WAIT).filter(|n| n.ends_with(".ts.net"));
            let moved = {
                let mut found = found.lock().unwrap_or_else(|e| e.into_inner());
                // No answer keeps the name already known
                let moved = name.is_some() && *found != name;
                if moved {
                    *found = name;
                }
                moved
            };
            asking.store(false, Ordering::SeqCst);
            if moved {
                changed();
            }
        });
    }

    fn status(&self) -> &'static str {
        match self.responder.as_ref().map(Responder::state) {
            Some(mdns::State::Answering) => "answered by Telescope",
            Some(mdns::State::Computer) => "answered by this computer",
            Some(mdns::State::Taken) => "taken by another device",
            Some(mdns::State::Looking) => "looking",
            None => "not answered",
        }
    }
}

/// A computer name as one DNS label, None when nothing of it can be.
pub fn label(hostname: &str) -> Option<String> {
    let first = hostname.split('.').next().unwrap_or("").to_lowercase();
    let mapped: String = first.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(63).collect();
    let label = mapped.trim_matches('-');
    (!label.is_empty() && label != "localhost" && label != "computer").then(|| label.to_string())
}

fn reversed(address: Ipv4Addr) -> String {
    let [a, b, c, d] = address.octets();
    format!("{d}.{c}.{b}.{a}.in-addr.arpa")
}

/// The name in the answer to question `id`, without its last dot.
fn answered(id: u16, data: &[u8]) -> Option<String> {
    let message = mdns::parse(data).filter(|m| m.id == id && m.response)?;
    let name = message.answers.into_iter().find_map(|r| r.ptr)?;
    Some(name.trim_end_matches('.').to_string())
}

/// The name a DNS server has for an address (a PTR query), lower case and without its last dot.
pub fn reverse_name(server: SocketAddr, address: Ipv4Addr, wait: Duration) -> Option<String> {
    let socket = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.set_nonblocking(true).ok()?;
    socket.connect(server).ok()?;
    let id = u16::from_be_bytes(crate::util::random_bytes());
    socket.send(&mdns::query(id, &reversed(address), mdns::PTR)).ok()?;
    let mut buf = [0u8; 1500];
    let (n, _) = crate::net::recv_within(&socket, &mut buf, wait).ok()?;
    let name = answered(id, &buf[..n])?.to_ascii_lowercase();
    crate::web::is_dns_name(&name).then_some(name)
}

/// The name a device on one of this computer's private networks gives itself over mDNS, None for any other address.
pub fn device_name(address: IpAddr) -> Option<String> {
    let IpAddr::V4(address) = address.to_canonical() else { return None };
    let on = mdns::system_interfaces().into_iter().find(|i| i.holds(address))?;
    let socket = UdpSocket::bind((on.address, 0)).ok()?;
    socket2::SockRef::from(&socket).set_multicast_if_v4(&on.address).ok()?;
    ask_device(&socket, SocketAddr::from((mdns::GROUP, mdns::PORT)), address, DEVICE_WAIT)
}

/// One question for `address`, sent to `group`. Only what the device itself answers within `wait` counts.
fn ask_device(socket: &UdpSocket, group: SocketAddr, address: Ipv4Addr, wait: Duration) -> Option<String> {
    let until = Instant::now() + wait;
    socket.set_nonblocking(true).ok()?;
    let id = u16::from_be_bytes(crate::util::random_bytes());
    socket.send_to(&mdns::query(id, &reversed(address), mdns::PTR), group).ok()?;
    let mut buf = [0u8; 1500];
    loop {
        let left = until.checked_duration_since(Instant::now()).filter(|left| !left.is_zero())?;
        let (n, from) = crate::net::recv_within(socket, &mut buf, left).ok()?;
        if let Some(name) = answered(id, &buf[..n]).filter(|_| from.ip() == address) {
            return telescope_core::names::host_name(&name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_name_becomes_one_label() {
        for (name, wanted) in [("Studio", Some("studio")), ("media.lan", Some("media")), ("MY_PC", Some("my-pc")),
                               ("Ada's PC", Some("ada-s-pc")), ("___", None), ("localhost", None), ("", None), ("Computer", None)] {
            assert_eq!(label(name).as_deref(), wanted, "{name}");
        }
        assert_eq!(label(&"a".repeat(80)).unwrap().len(), 63);
    }

    #[test]
    fn the_tailnet_resolver_names_an_address() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let at = server.local_addr().unwrap();
        let answering = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let (n, from) = server.recv_from(&mut buf).unwrap();
            let asked = mdns::parse(&buf[..n]).unwrap();
            assert_eq!((asked.questions[0].name.as_str(), asked.questions[0].kind), ("7.6.90.100.in-addr.arpa", mdns::PTR));
            let mut reply = buf[..n].to_vec();
            reply[2] = 0x81;
            reply[7] = 1; // one answer, its name pointing back at the question's
            reply.extend([0xc0, 12, 0, 12, 0, 1, 0, 0, 0, 60]);
            let target = b"\x04Host\x07tail123\x02ts\x03net\x00";
            reply.extend((target.len() as u16).to_be_bytes());
            reply.extend(target);
            server.send_to(&reply, from).unwrap();
        });
        let found = reverse_name(at, Ipv4Addr::new(100, 90, 6, 7), Duration::from_secs(5));
        assert_eq!(found.as_deref(), Some("host.tail123.ts.net"));
        answering.join().unwrap();
    }

    #[test]
    fn a_device_names_itself_and_nobody_else_can() {
        let device = UdpSocket::bind("127.0.0.1:0").unwrap();
        let group = device.local_addr().unwrap();
        let answering = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            for _ in 0..2 {
                let (n, from) = device.recv_from(&mut buf).unwrap();
                let mut reply = buf[..n].to_vec();
                reply[2] = 0x84;
                reply[7] = 1;
                reply.extend([0xc0, 12, 0, 12, 0, 1, 0, 0, 0, 60]);
                let target = b"\x07Shed-Pi\x05local\x00";
                reply.extend((target.len() as u16).to_be_bytes());
                reply.extend(target);
                device.send_to(b"noise", from).unwrap();
                device.send_to(&reply, from).unwrap();
            }
        });
        let ask = |address: [u8; 4], wait| ask_device(&UdpSocket::bind("127.0.0.1:0").unwrap(), group, address.into(), Duration::from_millis(wait));
        assert_eq!(ask([127, 0, 0, 1], 5000).as_deref(), Some("Shed-Pi"));
        assert_eq!(ask([192, 0, 2, 20], 300), None, "another address answered");
        answering.join().unwrap();
        assert_eq!(device_name("203.0.113.9".parse().unwrap()), None, "not on a network of this computer");
    }

    #[test]
    fn a_resolver_that_says_nothing_gives_no_name() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        assert_eq!(reverse_name(server.local_addr().unwrap(), Ipv4Addr::new(100, 90, 6, 7), Duration::from_millis(100)), None);
    }
}
