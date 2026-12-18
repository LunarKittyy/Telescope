//! Finds LensLink phones by their `_lenslink._tcp` Bonjour announcement (docs/PROTOCOL.md, Discovery). The port is fixed,
//! so only the instance name and the address count.

use mdns_sd::{RecvTimeoutError, ServiceDaemon, ServiceEvent};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};
use telescope_core::media::OpenStop;

const SERVICE_TYPE: &str = "_lenslink._tcp.local.";
const POLL: Duration = Duration::from_millis(100);

/// A phone that announced itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    pub address: Ipv4Addr,
}

/// Phones that announce themselves, in the order they answered: waits up to `wait` for the first one, then `settle` for any others.
/// Ends early when `open` is stopped. Without multicast (or on a network that drops it) it returns nothing.
pub fn find(open: &OpenStop, wait: Duration, settle: Duration) -> Vec<Found> {
    find_type(SERVICE_TYPE, open, wait, settle)
}

fn find_type(service_type: &str, open: &OpenStop, wait: Duration, settle: Duration) -> Vec<Found> {
    let Ok(daemon) = ServiceDaemon::new() else { return Vec::new() };
    let Ok(events) = daemon.browse(service_type) else { return Vec::new() };
    let mut found: Vec<Found> = Vec::new();
    let mut deadline = Instant::now() + wait;
    while !open.stopped() {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
        match events.recv_timeout(left.min(POLL)) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let mut addresses: Vec<Ipv4Addr> = info.get_addresses_v4().into_iter().collect();
                addresses.sort_by_key(|address| (address.is_link_local(), *address));
                let name = info.get_fullname().strip_suffix(service_type).map_or(info.get_fullname(), |name| name.trim_end_matches('.')).to_string();
                if let Some(address) = addresses.first().copied().filter(|address| !found.iter().any(|f| f.address == *address)) {
                    if found.is_empty() {
                        deadline = deadline.min(Instant::now() + settle);
                    }
                    found.push(Found { name, address });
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
    use mdns_sd::ServiceInfo;

    /// A phone that announces itself the way the app does, on this computer's own addresses.
    fn announce(name: &str) -> ServiceDaemon {
        let daemon = ServiceDaemon::new().unwrap();
        let info = ServiceInfo::new(SERVICE_TYPE, name, &format!("{}.local.", name.replace(' ', "-")), "", 9979, None).unwrap().enable_addr_auto();
        daemon.register(info).unwrap();
        daemon
    }

    #[test]
    fn a_phone_announcing_lenslink_is_found_by_name_and_address() {
        let name = format!("Test phone {}", std::process::id());
        let phone = announce(&name);
        let found = find(&OpenStop::default(), Duration::from_secs(8), Duration::from_secs(2));
        let _ = phone.shutdown();
        let Some(found) = found.iter().find(|phone| phone.name == name) else {
            // A shared CI machine may have no multicast, which nothing here can fix
            assert!(std::env::var_os("CI").is_some(), "found {found:?}");
            eprintln!("no multicast here, skipped");
            return;
        };
        assert!(!found.address.is_unspecified() && !found.address.is_loopback(), "{found:?}");
    }

    #[test]
    fn a_stop_ends_the_search_at_once() {
        let open = OpenStop::default();
        open.stop();
        let started = Instant::now();
        assert!(find(&open, Duration::from_secs(30), Duration::from_secs(1)).is_empty());
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
