//! Finds phones on the LAN by the _telescope._tcp announcement their app makes. The TXT "id"
//! is the phone id; the address is only a hint, since every connection still checks the pin. The name
//! ("Telescope <phone name>") is what Found on your network shows for a phone not paired yet.

use mdns_sd::ServiceEvent;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use telescope_core::lan::{self, Listening};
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
    listening: Mutex<Option<Listening>>,
}

impl LanDiscovery {
    pub fn start() -> LanDiscovery {
        let me = LanDiscovery::default();
        let by_id = me.by_id.clone();
        let mut by_name: HashMap<String, String> = HashMap::new();
        let listening = lan::listen(SERVICE_TYPE, move |event| match event {
            Some(ServiceEvent::ServiceResolved(info)) => {
                let Some(id) = info.get_property_val_str(TXT_ID).map(str::to_string) else { return };
                let ips: Vec<String> = info.get_addresses_v4().iter().take(MAX_ADDRESSES).map(|a| a.to_string()).collect();
                announced(&mut by_id.lock().unwrap(), &mut by_name, info.get_fullname(), id, ips);
            }
            Some(ServiceEvent::ServiceRemoved(_, name)) => withdrawn(&mut by_id.lock().unwrap(), &mut by_name, &name),
            Some(_) => {}
            None => {
                by_name.clear();
                by_id.lock().unwrap().clear();
            }
        });
        if listening.is_none() {
            log::warn!("LAN discovery unavailable");
        }
        *me.listening.lock().unwrap() = listening;
        me
    }

    pub fn stop(&self) {
        self.listening.lock().unwrap().take();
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

/// A service resolved: its phone is kept under the id it says now, not one it said before (the app was installed again).
fn announced(phones: &mut Phones, by_name: &mut HashMap<String, String>, service: &str, id: String, ips: Vec<String>) {
    if by_name.get(service).is_some_and(|before| *before != id) {
        withdrawn(phones, by_name, service);
    }
    if remember(phones, id.clone(), phone_name(service), ips) {
        by_name.insert(service.to_string(), id);
    }
}

/// A service is gone, and its phone with it unless that announces itself under another name too ("Pixel (2)").
fn withdrawn(phones: &mut Phones, by_name: &mut HashMap<String, String>, service: &str) {
    if let Some(id) = by_name.remove(service).filter(|id| !by_name.values().any(|other| other == id)) {
        phones.remove(&id);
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
    fn a_phone_announced_under_a_new_name_stays_when_the_old_name_runs_out() {
        let (mut phones, mut by_name) = (Phones::new(), HashMap::new());
        let ip = || vec!["10.0.0.5".to_string()];
        announced(&mut phones, &mut by_name, "Telescope Pixel._telescope._tcp.local.", "a".into(), ip());
        announced(&mut phones, &mut by_name, "Telescope Pixel (2)._telescope._tcp.local.", "a".into(), ip());
        withdrawn(&mut phones, &mut by_name, "Telescope Pixel._telescope._tcp.local.");
        assert!(phones.contains_key("a"), "it still announces itself");
        withdrawn(&mut phones, &mut by_name, "Telescope Pixel (2)._telescope._tcp.local.");
        assert!(phones.is_empty());
    }

    #[test]
    fn a_name_that_says_another_id_now_leaves_no_phone_behind_under_the_old_one() {
        let (mut phones, mut by_name) = (Phones::new(), HashMap::new());
        for id in ["old", "new"] {
            announced(&mut phones, &mut by_name, "Telescope Pixel._telescope._tcp.local.", id.into(), vec!["10.0.0.5".into()]);
        }
        assert_eq!(phones.keys().collect::<Vec<_>>(), ["new"]);
    }

    #[test]
    fn the_phone_name_comes_from_the_service_name() {
        assert_eq!(phone_name("Telescope Pixel 8._telescope._tcp.local."), "Pixel 8");
        assert_eq!(phone_name("Telescope Galaxy S10\\.5._telescope._tcp.local."), "Galaxy S10.5");
        assert_eq!(phone_name("Something._telescope._tcp.local."), "Something");
    }
}
