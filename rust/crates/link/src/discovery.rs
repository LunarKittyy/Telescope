//! Finds phones on the LAN by the _telescope._tcp announcement their app makes. The TXT "id"
//! is the phone id; the address is only a hint, since every connection still checks the pin. The name
//! ("Telescope <phone name>") is what Found on your network shows for a phone not paired yet.

use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use telescope_core::link::FoundPhone;

const SERVICE_TYPE: &str = "_telescope._tcp.local.";

/// Without multicast (or on a network that drops it) lookups return nothing and stored addresses are used.
#[derive(Default)]
pub struct LanDiscovery {
    by_id: Arc<Mutex<HashMap<String, (String, Vec<String>)>>>,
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
                        let Some(id) = info.get_property_val_str("id").map(str::to_string) else { continue };
                        let ips: Vec<String> = info.get_addresses_v4().iter().map(|a| a.to_string()).collect();
                        let name = phone_name(info.get_fullname());
                        by_name.insert(info.get_fullname().to_string(), id.clone());
                        by_id.lock().unwrap().insert(id, (name, ips));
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

/// The phone's name from its service's full name ("Telescope Pixel 8._telescope._tcp.local."), as the phone cut it to fit.
fn phone_name(full: &str) -> String {
    let instance = full.strip_suffix(SERVICE_TYPE).unwrap_or(full).trim_end_matches('.');
    // mDNS escapes dots and backslashes in an instance name
    let unescaped = instance.replace("\\.", ".").replace("\\\\", "\\");
    let name = unescaped.strip_prefix("Telescope ").unwrap_or(&unescaped);
    crate::util::clean_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phone_name_comes_from_the_service_name() {
        assert_eq!(phone_name("Telescope Pixel 8._telescope._tcp.local."), "Pixel 8");
        assert_eq!(phone_name("Telescope Galaxy S10\\.5._telescope._tcp.local."), "Galaxy S10.5");
        assert_eq!(phone_name("Something._telescope._tcp.local."), "Something");
    }
}
