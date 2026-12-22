//! Finds what announces itself over mDNS (Bonjour): LensLink phones and cameras with Telescope's camera API.

use mdns_sd::{RecvTimeoutError, ServiceDaemon, ServiceEvent};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};
use telescope_core::media::OpenStop;
use telescope_core::names::clean_name;

/// LensLink phones (its docs/PROTOCOL.md, Discovery). Their port is fixed, so the announced one doesn't count.
pub const LENSLINK: &str = "_lenslink._tcp.local.";
/// Cameras with Telescope's camera API (docs/development/camera-api.md).
pub const CAMERAS: &str = "_telescope-camera._tcp.local.";
const POLL: Duration = Duration::from_millis(100);
/// How many phones the watch keeps, so a busy network can't bloat the list.
const MAX_PHONES: usize = 64;

/// A phone or camera that announced itself.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Found {
    pub name: String,
    pub address: IpAddr,
    pub port: u16,
}

pub struct Watcher {
    daemon: ServiceDaemon,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // Ends the browse's channel, which wakes the thread for the last time
        let _ = self.daemon.shutdown();
    }
}

/// Watches for announcements until dropped, calling `changed` with every phone there is now whenever that changes.
/// Its thread sleeps until the network says something.
pub fn watch(service_type: &'static str, mut changed: impl FnMut(&[Found]) + Send + 'static) -> Option<Watcher> {
    let daemon = ServiceDaemon::new().ok()?;
    let events = daemon.browse(service_type).ok()?;
    std::thread::spawn(move || {
        let mut phones: BTreeMap<String, Found> = BTreeMap::new();
        while let Ok(event) = events.recv() {
            let moved = match event {
                ServiceEvent::ServiceResolved(info) => announced(info.get_fullname(), info.get_port(), info.get_addresses().iter().map(mdns_sd::ScopedIp::to_ip_addr))
                    .is_some_and(|phone| remember(&mut phones, info.get_fullname(), phone)),
                ServiceEvent::ServiceRemoved(_, fullname) => phones.remove(&fullname).is_some(),
                _ => false,
            };
            if moved {
                changed(&phones.values().cloned().collect::<Vec<_>>());
            }
        }
    });
    Some(Watcher { daemon })
}

/// Keeps a phone and says whether the list changed. A new phone is dropped when the list is full.
fn remember(phones: &mut BTreeMap<String, Found>, fullname: &str, phone: Found) -> bool {
    if !phones.contains_key(fullname) && phones.len() >= MAX_PHONES {
        return false;
    }
    phones.insert(fullname.to_string(), phone.clone()).as_ref() != Some(&phone)
}

/// The phone behind one announcement: its instance name and the address most likely to be reachable, if it has one.
/// An IPv4 address comes first, then an IPv6 one. An IPv6 link-local address is left out, since it can't be reached without its interface.
fn announced(fullname: &str, port: u16, addresses: impl IntoIterator<Item = IpAddr>) -> Option<Found> {
    let rank = |address: &IpAddr| match address {
        IpAddr::V4(a) => u8::from(a.is_link_local()) * 2,
        IpAddr::V6(_) => 1,
    };
    let address = addresses
        .into_iter()
        .map(|a| a.to_canonical())
        .filter(|a| !a.is_loopback() && !a.is_unspecified() && !matches!(a, IpAddr::V6(v6) if v6.is_unicast_link_local()))
        .min_by_key(|a| (rank(a), *a))?;
    let name = shown_name(fullname);
    // An empty name would read as an address someone typed, which isn't followed
    Some(Found { name: if name.is_empty() { address.to_string() } else { name }, address, port })
}

/// The instance name out of an mDNS full name, without its escapes and safe to show.
pub(crate) fn shown_name(fullname: &str) -> String {
    clean_name(&mdns_sd::instance_name_unescaped(fullname))
}

/// Phones that announce themselves, in the order they answered: waits up to `wait` for the first one, then `settle` for any others.
/// Ends early when `open` is stopped. Without multicast (or on a network that drops it) it returns nothing.
pub fn find(service_type: &str, open: &OpenStop, wait: Duration, settle: Duration) -> Vec<Found> {
    let Ok(daemon) = ServiceDaemon::new() else { return Vec::new() };
    let Ok(events) = daemon.browse(service_type) else { return Vec::new() };
    let mut found: Vec<Found> = Vec::new();
    let mut deadline = Instant::now() + wait;
    while !open.stopped() {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
        match events.recv_timeout(left.min(POLL)) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let Some(phone) = announced(info.get_fullname(), info.get_port(), info.get_addresses().iter().map(mdns_sd::ScopedIp::to_ip_addr)) else { continue };
                if !found.iter().any(|f| f.address == phone.address) {
                    if found.is_empty() {
                        deadline = deadline.min(Instant::now() + settle);
                    }
                    found.push(phone);
                }
            }
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = daemon.shutdown();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_watch_drops_new_phones_but_still_updates_known_ones() {
        let phone = |n: u8| Found { name: format!("p{n}"), address: std::net::Ipv4Addr::new(10, 0, 0, n).into(), port: 80 };
        let mut phones = BTreeMap::new();
        for n in 0..MAX_PHONES {
            assert!(remember(&mut phones, &format!("name{n}"), phone(1)));
        }
        assert!(!remember(&mut phones, "extra", phone(2)));
        assert_eq!(phones.len(), MAX_PHONES);
        assert!(remember(&mut phones, "name3", phone(2)));
        assert_eq!(phones["name3"], phone(2));
        assert!(!remember(&mut phones, "name3", phone(2)));
    }

    #[test]
    fn an_announcement_gives_the_instance_name_and_the_best_address() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let phone = announced("Luna's iPhone._lenslink._tcp.local.", 80, [ip("169.254.3.4"), ip("192.168.1.20"), ip("127.0.0.1")]).unwrap();
        assert_eq!(phone, Found { name: "Luna's iPhone".into(), address: ip("192.168.1.20"), port: 80 });
        // Only a link-local address is still better than none
        assert_eq!(announced("a._lenslink._tcp.local.", 80, [ip("169.254.3.4")]).unwrap().address, ip("169.254.3.4"));
        // IPv6 is kept when there's nothing better, and its link-local addresses never are
        assert_eq!(announced("a._lenslink._tcp.local.", 80, [ip("fe80::1"), ip("2001:db8::7"), ip("169.254.3.4")]).unwrap().address, ip("2001:db8::7"));
        assert_eq!(announced("a._lenslink._tcp.local.", 80, [ip("2001:db8::7"), ip("192.168.1.20")]).unwrap().address, ip("192.168.1.20"));
        assert_eq!(announced("a._lenslink._tcp.local.", 80, [ip("fe80::1")]), None);
    }

    #[test]
    fn a_name_loses_its_escapes_and_whatever_could_disguise_it() {
        let named = |fullname: &str| announced(fullname, 80, [IpAddr::from([10, 0, 0, 2])]).unwrap().name;
        assert_eq!(named(r"Luna 12\.5._lenslink._tcp.local."), "Luna 12.5");
        assert_eq!(named(r"a\\b._lenslink._tcp.local."), r"a\b");
        assert_eq!(named("<b>Your\u{202e} bank</b>\n\x07phone._lenslink._tcp.local."), "bYour bank/b phone");
        assert_eq!(named("\u{202e}\x07._lenslink._tcp.local."), "10.0.0.2");
    }

    #[test]
    fn an_announcement_without_a_usable_address_is_left_out() {
        assert_eq!(announced("a._lenslink._tcp.local.", 80, []), None);
        assert_eq!(announced("a._lenslink._tcp.local.", 80, [IpAddr::from([127, 0, 0, 1]), IpAddr::from([0, 0, 0, 0])]), None);
    }

    #[test]
    fn dropping_the_watcher_ends_its_thread() {
        let (alive, ended) = std::sync::mpsc::channel::<()>();
        let Some(watcher) = watch(LENSLINK, move |_| {
            let _ = &alive;
        }) else { return };
        drop(watcher);
        // The thread holds the callback, so its sender goes when the thread does
        assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
    }

    #[test]
    fn a_stop_ends_the_search_at_once() {
        let open = OpenStop::default();
        open.stop();
        let started = Instant::now();
        assert!(find(LENSLINK, &open, Duration::from_secs(30), Duration::from_secs(1)).is_empty());
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
