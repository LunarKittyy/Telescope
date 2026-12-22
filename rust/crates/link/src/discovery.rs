//! Finds phones on the LAN by the _telescope._tcp announcement their app makes. The TXT "id"
//! is the phone id; the address is only a hint, since every connection still checks the pin. The name
//! ("Telescope <phone name>") is what Found on your network shows for a phone not paired yet.

use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use telescope_core::link::FoundPhone;

pub(crate) const SERVICE_TYPE: &str = "_telescope._tcp.local.";
/// The TXT record that holds the phone id.
pub(crate) const TXT_ID: &str = "id";
/// How many phones and how many addresses per phone are kept, so a busy network can't bloat the list or slow connecting.
const MAX_PHONES: usize = 64;
const MAX_ADDRESSES: usize = 4;

type Phones = HashMap<String, (String, Vec<String>)>;

/// Without multicast (or on a network that drops it) lookups return nothing and stored addresses are used.
#[derive(Default)]
pub struct LanDiscovery {
    by_id: Arc<Mutex<Phones>>,
    daemon: Mutex<Option<ServiceDaemon>>,
}

impl LanDiscovery {
    pub fn start() -> LanDiscovery {
        let me = LanDiscovery::default();
        let Ok(daemon) = ServiceDaemon::new() else {
            log::warn!("LAN discovery unavailable");
            return me;
        };
        let Ok(events) = daemon.browse(SERVICE_TYPE) else { return me };
        let by_id = me.by_id.clone();
        let mut by_name: HashMap<String, String> = HashMap::new();
        std::thread::spawn(move || {
            while let Ok(event) = events.recv() {
                match event {
                    ServiceEvent::ServiceResolved(info) => {
                        let Some(id) = info.get_property_val_str(TXT_ID).map(str::to_string) else { continue };
                        let ips: Vec<String> = info.get_addresses_v4().iter().take(MAX_ADDRESSES).map(|a| a.to_string()).collect();
                        let name = phone_name(info.get_fullname());
                        if remember(&mut by_id.lock().unwrap(), id.clone(), name, ips) {
                            by_name.insert(info.get_fullname().to_string(), id);
                        }
                    }
                    ServiceEvent::ServiceRemoved(_, name) => {
                        if let Some(id) = by_name.remove(&name) {
                            by_id.lock().unwrap().remove(&id);
                        }
                    }
                    _ => {}
                }
            }
        });
        *me.daemon.lock().unwrap() = Some(daemon);
        me
    }

    pub fn stop(&self) {
        if let Some(d) = self.daemon.lock().unwrap().take() {
            let _ = d.shutdown();
        }
    }

    pub fn lookup(&self, phone_id: &str) -> Vec<String> {
        self.by_id.lock().unwrap().get(phone_id).map(|(_, ips)| ips.clone()).unwrap_or_default()
    }

    /// Every phone announcing itself now with an address, by name.
    pub fn found(&self) -> Vec<FoundPhone> {
        let mut found: Vec<FoundPhone> = self.by_id.lock().unwrap().iter()
            .filter_map(|(id, (name, ips))| ips.first().map(|ip| FoundPhone { id: id.clone(), name: name.clone(), address: ip.clone() }))
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        found
    }
}

impl Drop for LanDiscovery {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Keeps a phone unless the list is full of other ids. False when it was dropped.
fn remember(phones: &mut Phones, id: String, name: String, mut ips: Vec<String>) -> bool {
    if !phones.contains_key(&id) && phones.len() >= MAX_PHONES {
        return false;
    }
    ips.truncate(MAX_ADDRESSES);
    phones.insert(id, (name, ips));
    true
}

/// The phone's name from its service's full name ("Telescope Pixel 8._telescope._tcp.local."), as the phone cut it to fit.
fn phone_name(full: &str) -> String {
    let unescaped = mdns_sd::instance_name_unescaped(full);
    let name = unescaped.strip_prefix("Telescope ").unwrap_or(&unescaped);
    crate::util::clean_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_keeps_only_a_few_addresses() {
        let mut phones = Phones::new();
        let ips = (1..=9).map(|n| format!("10.0.0.{n}")).collect();
        assert!(remember(&mut phones, "a".into(), "A".into(), ips));
        assert_eq!(phones["a"].1, ["10.0.0.1", "10.0.0.2", "10.0.0.3", "10.0.0.4"]);
    }

    #[test]
    fn a_full_list_drops_new_ids_but_still_updates_known_ones() {
        let mut phones = Phones::new();
        for n in 0..MAX_PHONES {
            assert!(remember(&mut phones, format!("id{n}"), "Old".into(), vec![]));
        }
        assert!(!remember(&mut phones, "extra".into(), "X".into(), vec!["10.0.0.1".into()]));
        assert_eq!(phones.len(), MAX_PHONES);
        assert!(remember(&mut phones, "id7".into(), "New".into(), vec!["10.0.0.9".into()]));
        assert_eq!(phones["id7"], ("New".to_string(), vec!["10.0.0.9".to_string()]));
    }

    #[test]
    fn the_phone_name_comes_from_the_service_name() {
        assert_eq!(phone_name("Telescope Pixel 8._telescope._tcp.local."), "Pixel 8");
        assert_eq!(phone_name("Telescope Galaxy S10\\.5._telescope._tcp.local."), "Galaxy S10.5");
        assert_eq!(phone_name("Something._telescope._tcp.local."), "Something");
    }
}
