//! This computer's addresses a phone could pair over, and the address helpers routes use.

use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::Duration;

/// One address the phone can try to reach this desktop on, with what the pairing dialog and the phone need to pick.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PairingAddress {
    pub ip: String,
    pub interface: String,
    /// "lan", "tailscale" or "other".
    pub kind: &'static str,
}

const VIRTUAL_PREFIXES: &[&str] = &["docker", "br-", "veth", "virbr", "vboxnet", "vmnet"];
const VIRTUAL_SUBSTRINGS: &[&str] = &["virtualbox host-only", "vmware network adapter"];
const VPN_PREFIXES: &[&str] = &["tun", "tap", "wg", "utun", "ppp", "ipsec", "nordlynx"];
const VPN_SUBSTRINGS: &[&str] = &["vpn", "wireguard", "tailscale"];
/// QR code size matters: keep the list short and the names trimmed.
pub const MAX_PAIRING_CANDIDATES: usize = 8;
const MAX_INTERFACE_NAME_LEN: usize = 32;

/// The kind of pairing candidate ip is, or None if no phone could usefully pair over it.
pub fn classify_ip(ip: &str) -> Option<&'static str> {
    let Ok(IpAddr::V4(addr)) = ip.parse::<IpAddr>() else { return None };
    classify(addr)
}

pub fn classify(ip: Ipv4Addr) -> Option<&'static str> {
    if ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || ip.is_unspecified() {
        return None;
    }
    let o = ip.octets();
    if o[0] == 100 && (64..128).contains(&o[1]) {
        return Some("tailscale");
    }
    Some(if ip.is_private() { "lan" } else { "other" })
}

pub fn is_virtual_interface(name: &str) -> bool {
    let lowered = name.trim().to_lowercase();
    // vEthernet is a real interface (Hyper-V bridge), not a container adapter
    if lowered.starts_with("vethernet") {
        return false;
    }
    VIRTUAL_PREFIXES.iter().any(|p| lowered.starts_with(p)) || VIRTUAL_SUBSTRINGS.iter().any(|s| lowered.contains(s))
}

/// Tunnel adapters: kept as candidates, but tried last within their kind.
pub fn looks_like_vpn_interface(name: &str) -> bool {
    let lowered = name.trim().to_lowercase();
    VPN_PREFIXES.iter().any(|p| lowered.starts_with(p)) || VPN_SUBSTRINGS.iter().any(|s| lowered.contains(s))
}

/// Hyper-V's own adapters (WSL's too). One bridged to the real network looks the same and is how the computer is reached, so they stay in the list.
fn is_hyper_v_interface(name: &str) -> bool {
    name.trim().to_lowercase().starts_with("vethernet")
}

/// The Hyper-V networks Windows makes by itself, which nothing outside this computer can reach.
fn is_inside_only_interface(name: &str) -> bool {
    let lowered = name.to_lowercase();
    is_hyper_v_interface(name) && (lowered.contains("(wsl") || lowered.contains("(default switch"))
}

/// The candidates from (adapter name, address) pairs in the order the system lists them, best first.
pub fn pick_addresses(adapters: &[(String, IpAddr)]) -> Vec<PairingAddress> {
    let mut out: Vec<PairingAddress> = Vec::new();
    for (name, ip) in adapters {
        if is_virtual_interface(name) {
            continue;
        }
        let IpAddr::V4(v4) = ip else { continue };
        let Some(kind) = classify(*v4) else { continue };
        let ip = v4.to_string();
        if out.iter().any(|c| c.ip == ip) {
            continue;
        }
        out.push(PairingAddress { ip, interface: name.trim().chars().take(MAX_INTERFACE_NAME_LEN).collect(), kind });
    }
    // Stable: within a kind the system's order is as good a guess at the primary adapter as any
    let order = |k: &str| match k { "lan" => 0, "tailscale" => 1, _ => 2 };
    out.sort_by_key(|c| (is_inside_only_interface(&c.interface), order(c.kind), looks_like_vpn_interface(&c.interface), is_hyper_v_interface(&c.interface)));
    out.truncate(MAX_PAIRING_CANDIDATES);
    out
}

/// Every address a phone could plausibly reach this desktop on, from the real adapters rather than a route probe
/// (which reports the VPN's address instead of the LAN one the phone needs).
pub fn pairing_addresses() -> Vec<PairingAddress> {
    addresses_from(|| Ok(if_addrs::get_if_addrs()?.into_iter().map(|i| (i.name.clone(), i.ip())).collect()))
}

/// Whether this computer is on a network at all: a real adapter with an address a phone could be reached from, which includes a
/// VPN's, an Ethernet cable's and a USB tether's, and an IPv6-only network's. Unknown (the list can't be read) counts as on.
pub fn network_present() -> bool {
    network_from(|| Ok(if_addrs::get_if_addrs()?.into_iter().map(|i| (i.name.clone(), i.ip())).collect()))
}

fn network_from(list: impl FnOnce() -> std::io::Result<Vec<(String, IpAddr)>>) -> bool {
    let Ok(adapters) = list() else { return true };
    adapters.iter().any(|(name, ip)| {
        !is_virtual_interface(name)
            && match ip {
                IpAddr::V4(v4) => classify(*v4).is_some(),
                // fe80::/10 is on every adapter that is up, with or without a network behind it
                IpAddr::V6(v6) => !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (v6.segments()[0] & 0xffc0) == 0xfe80),
            }
    })
}

/// The candidates among what list finds, none when it can't look.
fn addresses_from(list: impl FnOnce() -> std::io::Result<Vec<(String, IpAddr)>>) -> Vec<PairingAddress> {
    list().map_or_else(|_| Vec::new(), |adapters| pick_addresses(&adapters))
}

/// A bounded presence advertisement that retains a Tailscale route alongside LAN candidates.
pub(crate) fn presence_addresses(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut unique = Vec::new();
    for value in values {
        if classify_ip(&value).is_some() && !unique.contains(&value) { unique.push(value); }
    }
    let tailscale = unique.iter().find(|ip| classify_ip(ip) == Some("tailscale")).cloned();
    unique.truncate(4);
    if let Some(ip) = tailscale {
        if !unique.contains(&ip) {
            unique.pop();
            unique.push(ip);
        }
    }
    unique
}

/// Preference among a phone's addresses: Tailscale 0, LAN 1, other 2.
pub fn rank_ip(ip: &str) -> u8 {
    let parts: Vec<&str> = ip.split('.').collect();
    if parts.len() == 4 {
        let Ok(o) = parts.iter().map(|p| p.parse::<i64>()).collect::<Result<Vec<_>, _>>() else { return 2 };
        let (a, b) = (o[0], o[1]);
        if a == 100 && (64..=127).contains(&b) {
            return 0;
        }
        if a == 10 || (a == 192 && b == 168) || (a == 172 && (16..=31).contains(&b)) {
            return 1;
        }
    }
    2
}

/// A dotted IPv4 literal with no leading zeros.
pub fn valid_ipv4(ip: &str) -> bool {
    let parts: Vec<&str> = ip.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u32>().is_ok_and(|n| n <= 255 && n.to_string() == *p)
        })
}

/// Waits until a datagram can be read from the socket, or `limit` passes; whether one can.
#[cfg(unix)]
pub fn wait_readable(sock: &UdpSocket, limit: Duration) -> bool {
    use std::os::fd::AsRawFd;
    let mut fd = libc::pollfd { fd: sock.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: fd is one valid pollfd and the count says so
    unsafe { libc::poll(&mut fd, 1, limit.as_millis() as libc::c_int) > 0 }
}

/// The same on Windows, where a read timeout on a UDP socket now and then crashes the program (rust/clippy.toml refuses it).
#[cfg(windows)]
pub fn wait_readable(sock: &UdpSocket, limit: Duration) -> bool {
    use std::os::windows::io::{AsRawSocket, RawSocket};
    #[repr(C)]
    struct PollFd {
        fd: RawSocket,
        events: i16,
        revents: i16,
    }
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn WSAPoll(fds: *mut PollFd, count: u32, timeout_ms: i32) -> i32;
    }
    const POLLRDNORM: i16 = 0x0100;
    let mut fd = PollFd { fd: sock.as_raw_socket(), events: POLLRDNORM, revents: 0 };
    // SAFETY: fd is one valid WSAPOLLFD and the count says so
    unsafe { WSAPoll(&mut fd, 1, limit.as_millis() as i32) > 0 }
}

/// The next datagram within `limit`, on a socket that doesn't block.
pub fn recv_within(sock: &UdpSocket, buf: &mut [u8], limit: Duration) -> std::io::Result<(usize, SocketAddr)> {
    match sock.recv_from(buf) {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && wait_readable(sock, limit) => sock.recv_from(buf),
        got => got,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapters(list: &[(&str, &str)]) -> Vec<PairingAddress> {
        let raw: Vec<(String, IpAddr)> = list.iter().map(|(n, ip)| (n.to_string(), ip.parse().unwrap())).collect();
        pick_addresses(&raw)
    }

    fn present(list: &[(&str, &str)]) -> bool {
        network_from(|| Ok(list.iter().map(|(n, ip)| (n.to_string(), ip.parse().unwrap())).collect()))
    }

    #[test]
    fn a_computer_counts_as_on_a_network_through_any_real_adapter() {
        assert!(!present(&[]) && !present(&[("lo", "127.0.0.1")]), "nothing but loopback");
        assert!(!present(&[("eth0", "169.254.8.8"), ("wlan0", "fe80::1")]), "link-local only: nothing is connected");
        assert!(!present(&[("docker0", "172.17.0.1"), ("br-1a2b", "172.18.0.1"), ("virbr0", "192.168.122.1")]), "containers and VMs aren't a network");
        assert!(present(&[("wlan0", "192.168.1.20")]), "Wi-Fi");
        assert!(present(&[("enp3s0", "10.0.0.4"), ("docker0", "172.17.0.1")]), "Ethernet with Docker beside it");
        assert!(present(&[("tun0", "10.8.0.2")]) && present(&[("tailscale0", "100.100.1.1")]), "a VPN on its own");
        assert!(present(&[("usb0", "192.168.42.129")]) && present(&[("Remote NDIS based Internet Sharing Device", "192.168.42.129")]), "a USB tether");
        assert!(present(&[("eth0", "2001:db8::5"), ("eth0", "fe80::1")]), "an IPv6-only network");
        assert!(present(&[("vEthernet (Default Switch)", "172.20.0.1")]), "Hyper-V's bridge is a real adapter");
    }

    #[test]
    fn a_computer_whose_adapters_cant_be_read_isnt_called_offline() {
        assert!(network_from(|| Err(std::io::Error::other("no"))));
    }

    #[test]
    fn bounded_presence_addresses_keep_a_vpn_route_and_reject_unusable_addresses() {
        let values = ["127.0.0.1", "169.254.1.1", "192.168.1.1", "192.168.1.2", "192.168.1.3", "192.168.1.4", "100.90.12.34", "192.168.1.1"];
        assert_eq!(presence_addresses(values.into_iter().map(str::to_string)),
                   ["192.168.1.1", "192.168.1.2", "192.168.1.3", "100.90.12.34"]);
    }

    #[test]
    fn rank_ip_cases() {
        for (ip, rank) in [("100.64.0.5", 0), ("100.127.255.255", 0), ("10.0.0.1", 1), ("192.168.1.1", 1), ("172.16.0.1", 1),
                           ("172.31.255.255", 1), ("172.15.0.1", 2), ("172.32.0.1", 2), ("9.9.9.9", 2)] {
            assert_eq!(rank_ip(ip), rank, "{ip}");
        }
    }

    #[test]
    fn valid_ipv4_cases() {
        for (ip, ok) in [("0.0.0.0", true), ("255.255.255.255", true), ("1.2.3.4", true), ("256.2.3.4", false),
                         ("01.2.3.4", false), ("1.2.3", false), ("a.b.c.d", false), ("+1.2.3.4", false)] {
            assert_eq!(valid_ipv4(ip), ok, "{ip}");
        }
    }

    #[test]
    fn hyper_v_adapters_come_after_the_real_ones_and_are_never_hidden() {
        let order = |list: &[(&str, &str)]| adapters(list).into_iter().map(|a| a.interface).collect::<Vec<_>>();
        assert_eq!(order(&[("vEthernet (WSL (Hyper-V firewall))", "172.28.0.1"), ("vEthernet (Default Switch)", "172.20.0.1"), ("vEthernet (External)", "192.168.1.9"),
                           ("Tailscale", "100.90.12.34"), ("Wi-Fi", "192.168.1.5")]),
                   ["Wi-Fi", "vEthernet (External)", "Tailscale", "vEthernet (WSL (Hyper-V firewall", "vEthernet (Default Switch)"]);
        assert_eq!(order(&[("vEthernet (Default Switch)", "172.20.0.1")]), ["vEthernet (Default Switch)"], "all there is");
    }

    #[test]
    fn pairing_addresses_order_lan_then_tailscale_then_other() {
        let got = adapters(&[("tailscale0", "100.90.12.34"), ("eth9", "203.0.113.7"), ("wlan0", "192.168.1.42"), ("eth0", "10.1.2.3")]);
        let got: Vec<(&str, &str, &str)> = got.iter().map(|a| (a.ip.as_str(), a.interface.as_str(), a.kind)).collect();
        assert_eq!(got, [("192.168.1.42", "wlan0", "lan"), ("10.1.2.3", "eth0", "lan"),
                         ("100.90.12.34", "tailscale0", "tailscale"), ("203.0.113.7", "eth9", "other")]);
    }

    #[test]
    fn pairing_addresses_put_a_vpn_tunnel_behind_the_real_lan() {
        let got = adapters(&[("tun0", "10.8.0.6"), ("wg0", "10.2.0.2"), ("wlan0", "192.168.1.42")]);
        assert_eq!(got.iter().map(|a| a.ip.as_str()).collect::<Vec<_>>(), ["192.168.1.42", "10.8.0.6", "10.2.0.2"]);
        assert!(got.iter().all(|a| a.kind == "lan"));
    }

    #[test]
    fn looks_like_vpn_interface_cases() {
        for (name, vpn) in [("tun0", true), ("wg0", true), ("utun3", true), ("NordLynx", true), ("ProtonVPN", true),
                            ("Tailscale", true), ("wlan0", false), ("eth0", false), ("Wi-Fi", false), ("Ethernet 2", false)] {
            assert_eq!(looks_like_vpn_interface(name), vpn, "{name}");
        }
    }

    #[test]
    fn pairing_addresses_cover_every_private_range() {
        let got = adapters(&[("a", "192.168.0.1"), ("b", "10.255.255.254"), ("c", "172.16.0.1"), ("d", "172.31.255.254"),
                             ("e", "100.64.0.1"), ("f", "100.127.255.254")]);
        let kinds: Vec<(&str, &str)> = got.iter().map(|a| (a.ip.as_str(), a.kind)).collect();
        assert_eq!(kinds, [("192.168.0.1", "lan"), ("10.255.255.254", "lan"), ("172.16.0.1", "lan"), ("172.31.255.254", "lan"),
                           ("100.64.0.1", "tailscale"), ("100.127.255.254", "tailscale")]);
    }

    #[test]
    fn pairing_addresses_skip_loopback_link_local_ipv6_and_duplicates() {
        let got = adapters(&[("lo", "127.0.0.1"), ("wlan0", "169.254.10.11"), ("wlan0", "fe80::1"), ("wlan0", "192.168.1.42"),
                             ("wlan0:1", "192.168.1.42")]);
        assert_eq!(got.iter().map(|a| (a.ip.as_str(), a.interface.as_str())).collect::<Vec<_>>(), [("192.168.1.42", "wlan0")]);
    }

    #[test]
    fn pairing_addresses_skip_container_and_vm_only_adapters() {
        let got = adapters(&[("docker0", "172.17.0.1"), ("br-1a2b3c", "172.18.0.1"), ("veth3f9a", "172.19.0.1"),
                             ("virbr0", "192.168.122.1"), ("vboxnet0", "192.168.56.1"), ("VMware Network Adapter VMnet8", "192.168.75.1"),
                             ("VirtualBox Host-Only Network", "192.168.99.1"), ("Wi-Fi", "192.168.1.42")]);
        assert_eq!(got.iter().map(|a| a.ip.as_str()).collect::<Vec<_>>(), ["192.168.1.42"]);
    }

    #[test]
    fn pairing_addresses_keeps_hyper_v_bridged_lan_adapter() {
        assert_eq!(adapters(&[("vEthernet (External)", "192.168.1.42")]).len(), 1);
    }

    #[test]
    fn pairing_addresses_are_capped_and_keep_the_best_ones() {
        let mut list: Vec<(String, String)> = (0..8).map(|i| (format!("tailscale{i}"), format!("100.64.0.{i}"))).collect();
        list.push(("wlan0".into(), "192.168.1.42".into()));
        let raw: Vec<(String, IpAddr)> = list.iter().map(|(n, ip)| (n.clone(), ip.parse().unwrap())).collect();
        let got = pick_addresses(&raw);
        assert_eq!(got.len(), MAX_PAIRING_CANDIDATES);
        assert_eq!(MAX_PAIRING_CANDIDATES, 8);
        assert_eq!(got[0].ip, "192.168.1.42");
    }

    #[test]
    fn pairing_addresses_tolerate_enumeration_failure() {
        assert_eq!(addresses_from(|| Err(std::io::Error::other("no adapters for you"))), []);
        let found = addresses_from(|| Ok(vec![("wlan0".to_string(), "192.168.1.42".parse().unwrap())]));
        assert_eq!(found.len(), 1, "the same road works when the list comes");
    }

    #[test]
    fn pairing_addresses_trim_very_long_interface_names() {
        let got = adapters(&[("Intel(R) Wi-Fi 6E AX211 160MHz Adapter #2", "192.168.1.42")]);
        assert_eq!(got[0].interface, "Intel(R) Wi-Fi 6E AX211 160MHz A");
    }

    #[test]
    fn classify_ip_cases() {
        for (ip, kind) in [("192.168.1.1", Some("lan")), ("10.0.0.1", Some("lan")), ("172.16.0.1", Some("lan")),
                           ("172.15.0.1", Some("other")), ("172.32.0.1", Some("other")), ("100.64.0.1", Some("tailscale")),
                           ("100.63.255.255", Some("other")), ("100.128.0.0", Some("other")), ("9.9.9.9", Some("other")),
                           ("127.0.0.1", None), ("169.254.1.1", None), ("224.0.0.1", None), ("0.0.0.0", None), ("::1", None),
                           ("not-an-ip", None)] {
            assert_eq!(classify_ip(ip), kind, "{ip}");
        }
    }

    #[test]
    fn no_route_probe_towards_a_public_address_remains() {
        let probe = ["8", "8", "8", "8"].join(".");
        // The whole app, as Python's looks through the whole package
        let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut dirs = vec![here.join("../../crates"), here.join("../../app")];
        let mut read = 0;
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    read += 1;
                    assert!(!text.contains(&probe), "{path:?}");
                }
            }
        }
        assert!(read > 300, "only {read} files");
    }
}
