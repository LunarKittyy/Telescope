//! Which computers an HTTP stream may connect to. A playlist or a redirect from the internet must not send Telescope to a router, a camera
//! or this computer. It's checked on the addresses a name turned out to have, since anyone can point a name of theirs at 192.168.1.1.

use std::net::IpAddr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use telescope_core::media::OpenStop;
use telescope_core::socket::DeadlineSocket;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::NextTimeout;

/// How long each public address of a home server gets to answer.
const TRY: Duration = Duration::from_secs(1);

/// Whether this is an address of this computer or of a home network, a VPN's (100.64.0.0/10) included.
fn is_home(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified() || (ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_unspecified(),
    }
}

/// Looks up names for one stream. The first is the one that was typed, and only a stream from home may go on to home addresses.
#[derive(Debug, Default)]
pub struct Lookup {
    names: DefaultResolver,
    pub from_home: OnceLock<bool>,
}

impl Resolver for Lookup {
    fn resolve(&self, uri: &Uri, config: &ureq::config::Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let (mut home, mut public) = (self.empty(), self.empty());
        for address in self.names.resolve(uri, config, timeout)?.iter() {
            if is_home(address.ip()) { &mut home } else { &mut public }.push(*address);
        }
        // A home server can have a public address as well (IPv6). It's from the internet if it answers there
        let from_home = *self.from_home.get_or_init(|| !home.is_empty() && !public.iter().any(|address| DeadlineSocket::connect(*address, Instant::now() + TRY, &OpenStop::default()).is_ok()));
        let allowed = if from_home && !home.is_empty() { home } else { public };
        if allowed.is_empty() {
            return Err(ureq::Error::Other("a stream from the internet leads to an address in the home network".into()));
        }
        Ok(allowed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each of these leads to, one after the other for one stream.
    fn looked_up(addresses: &[&str]) -> Vec<Option<String>> {
        let (lookup, config) = (Lookup::default(), ureq::Agent::config_builder().build());
        addresses.iter().map(|a| lookup.resolve(&a.parse().unwrap(), &config, NextTimeout::default()).ok().map(|found| found[0].to_string())).collect()
    }

    #[test]
    fn a_stream_from_the_internet_never_leads_home() {
        let home = ["http://127.0.0.1/", "http://localhost/", "http://192.168.1.1/", "http://10.0.0.5:8080/", "http://172.20.0.1/", "http://169.254.169.254/", "http://100.100.1.1/", "http://0.0.0.0/",
                    "http://[::1]/", "http://[fe80::1]/", "http://[fd12::1]/", "http://[::ffff:192.168.1.1]/", "http://[::]/"];
        let mut asked = vec!["http://192.0.2.7/"];
        asked.extend(home);
        asked.push("https://[2001:db8::1]/");
        let found = looked_up(&asked);
        assert_eq!(found[0].as_deref(), Some("192.0.2.7:80"));
        assert_eq!(found[1..=home.len()].iter().flatten().collect::<Vec<_>>(), Vec::<&String>::new());
        assert_eq!(found.last().unwrap().as_deref(), Some("[2001:db8::1]:443"));
    }

    #[test]
    fn a_stream_from_home_leads_anywhere() {
        for typed in ["http://127.0.0.1/", "http://localhost/", "http://192.168.1.1/", "http://[fd12::1]/", "http://100.100.1.1/"] {
            assert!(looked_up(&[typed, "http://192.168.7.7/", "http://192.0.2.7/", "http://[::1]/"]).iter().all(Option::is_some), "{typed}");
        }
    }
}
