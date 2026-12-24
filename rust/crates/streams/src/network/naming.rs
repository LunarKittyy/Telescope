//! What an added stream is called until someone names it: by the camera's own name, the device it's on, or its address.

use super::address;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use telescope_core::i18n::{tr, Fields};
use telescope_core::media::NetworkStream;
use telescope_core::names::{clean_name, given_name, host_name, with_tag};

/// What the first connection found out, as the settings file keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Named {
    /// The title the stream has.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// The name of the device at the other end.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub device: String,
    /// The program that sends it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app: String,
    /// The address it came from, for a stream sent to this computer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender: Option<IpAddr>,
    /// What tells it apart from another stream of the same name.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tag: String,
    /// It connected once, so the name stays as it is.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub settled: bool,
}

impl Named {
    pub fn is_empty(&self) -> bool {
        *self == Named::default()
    }

    /// As it was saved, with nothing in it that couldn't be shown.
    pub fn cleaned(self) -> Named {
        let clean = |text: String| clean_name(&text);
        Named { title: clean(self.title), device: clean(self.device), app: clean(self.app), tag: clean(self.tag), ..self }
    }

    /// The name without its tag.
    pub fn base(&self, stream: &NetworkStream) -> String {
        if !self.title.is_empty() {
            return self.title.clone();
        }
        let host = host_of(stream);
        let at = self.sender.or_else(|| host.as_ref()?.parse().ok()).map(|ip| ip.to_canonical());
        let device = Some(self.device.clone()).filter(|d| !d.is_empty()).or_else(|| host.as_deref().and_then(host_name));
        let here = at.is_some_and(|ip| ip.is_loopback()) || host.as_deref() == Some("localhost");
        match (self.app.as_str(), device.or_else(|| at.map(|ip| ip.to_string())).or(host)) {
            ("", _) if here => tr("Stream from this computer"),
            (app, _) if here => tr("{app} on this computer").field("app", app),
            ("", Some(place)) if at.is_some_and(|ip| ip.to_string() == place) => tr("Stream from {address}").field("address", place),
            ("", Some(place)) => place,
            (app, Some(place)) => tr("{app} on {device}").field("app", app).field("device", place),
            ("", None) => match stream {
                NetworkStream::SrtListen { port } => tr("SRT stream on port {port}").field("port", port),
                NetworkStream::RtmpListen { port } => tr("RTMP stream on port {port}").field("port", port),
                _ => tr("Network stream"),
            },
            (app, None) => app.to_string(),
        }
    }

    pub fn shown(&self, stream: &NetworkStream) -> String {
        with_tag(&self.base(stream), &self.tag)
    }
}

/// The host in a camera's address, without its port.
pub(super) fn host_of(stream: &NetworkStream) -> Option<String> {
    let (NetworkStream::Rtsp { .. } | NetworkStream::Http { .. }) = stream else { return None };
    let shown = address::shown(stream);
    let authority = shown.split_once("://")?.1.split('/').next()?;
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None => authority.split(':').next()?,
    };
    Some(host.to_string()).filter(|h| !h.is_empty())
}

/// What could tell this stream apart: the last part of its path when that's a word, then its port.
pub(super) fn hints(stream: &NetworkStream) -> Vec<String> {
    match stream {
        NetworkStream::Rtsp { url } | NetworkStream::Http { url } => {
            let shown = address::shown(stream);
            let rest = shown.split_once("://").map_or("", |(_, rest)| rest);
            let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
            let word = path.split('/').rfind(|part| reads_like_a_word(part)).filter(|word| !gives_away(url, word));
            let port = authority.rsplit_once(':').map(|(_, port)| port).filter(|port| port.parse::<u16>().is_ok());
            word.into_iter().chain(port).map(String::from).collect()
        }
        NetworkStream::SrtListen { port } | NetworkStream::RtmpListen { port } => vec![port.to_string()],
    }
}

/// Lower case letters with a number after them at most ("garage", "front-door", "ch2"). Some cameras have a secret for a path.
fn reads_like_a_word(part: &str) -> bool {
    let word = part.trim_end_matches(|c: char| c.is_ascii_digit());
    let vowels = word.chars().filter(|c| "aeiouy".contains(*c)).count();
    (2..=16).contains(&part.len()) && part.len() - word.len() <= 3
        && word.chars().all(|c| c.is_ascii_lowercase() || c == '-' || c == '_')
        && (word.len() <= 4 || vowels * 5 >= word.len())
}

/// Whether a text holds the user name, the password or a value of the query of an address.
fn gives_away(url: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    address::secrets(url).iter().any(|secret| text.contains(&secret.to_lowercase()))
}

/// The title a stream gave itself, unless it's a placeholder or repeats something from the address.
pub(super) fn title_of(stream: &NetworkStream, title: &str) -> Option<String> {
    let title = given_name(title)?;
    match stream {
        NetworkStream::Rtsp { url } | NetworkStream::Http { url } if gives_away(url, &title) => None,
        _ => Some(title),
    }
}

/// Programs that put their own name in what they send, by a part of what they write.
const APPS: [(&str, &str); 10] = [
    ("libobs", "OBS"), ("obs-output", "OBS"), ("larix", "Larix"), ("streamlabs", "Streamlabs"), ("prism", "PRISM"), ("xsplit", "XSplit"),
    ("vmix", "vMix"), ("wirecast", "Wirecast"), ("moblin", "Moblin"), ("gopro", "GoPro"),
];

pub(super) fn app_of(encoder: &str) -> &'static str {
    let encoder = encoder.to_lowercase();
    APPS.iter().find(|(part, _)| encoder.contains(part)).map_or("", |(_, app)| app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::entered;

    fn at(protocol: &str, address: &str) -> NetworkStream {
        entered(protocol, address).unwrap()
    }

    #[test]
    fn a_stream_is_named_by_the_best_that_is_known() {
        let ip = at("rtsp", "rtsp://admin:hunter2@192.0.2.20:8554/live?token=abcd");
        let name = |named: Named, stream: &NetworkStream| named.shown(stream);
        assert_eq!(name(Named::default(), &ip), "Stream from 192.0.2.20");
        assert_eq!(name(Named { device: "shed-pi".into(), ..Named::default() }, &ip), "shed-pi");
        assert_eq!(name(Named { device: "shed-pi".into(), title: "Shed".into(), ..Named::default() }, &ip), "Shed");
        assert_eq!(name(Named { tag: "garage".into(), ..Named::default() }, &ip), "Stream from 192.0.2.20 (garage)");
        assert_eq!(name(Named::default(), &at("http", "http://porch-cam.local:81/stream")), "porch-cam");
        assert_eq!(name(Named::default(), &at("http", "http://[fd00::20]:81/stream")), "Stream from fd00::20");
        assert_eq!(name(Named::default(), &at("http", "http://localhost:81/stream")), "Stream from this computer");
        let (srt, rtmp) = (at("srt", "9000"), at("rtmp", "1935"));
        assert_eq!((name(Named::default(), &srt), name(Named::default(), &rtmp)), ("SRT stream on port 9000".into(), "RTMP stream on port 1935".into()));
        let from = |ip: &str| Named { sender: Some(ip.parse().unwrap()), ..Named::default() };
        assert_eq!(name(from("192.0.2.30"), &rtmp), "Stream from 192.0.2.30");
        assert_eq!(name(Named { app: "OBS".into(), ..from("192.0.2.30") }, &rtmp), "OBS on 192.0.2.30");
        assert_eq!(name(Named { app: "OBS".into(), device: "studio".into(), ..from("192.0.2.30") }, &rtmp), "OBS on studio");
        assert_eq!(name(Named { app: "OBS".into(), ..from("127.0.0.1") }, &rtmp), "OBS on this computer");
    }

    #[test]
    fn nothing_secret_from_an_address_gets_into_a_name() {
        let hinted = |url: &str| hints(&at("rtsp", url));
        assert_eq!(hinted("rtsp://192.0.2.1:8554/garage"), ["garage", "8554"]);
        assert_eq!(hinted("rtsp://192.0.2.1/cam/front-door"), ["front-door"]);
        assert_eq!(hinted("rtsp://192.0.2.1/live/ch2"), ["ch2"]);
        for secret in ["aBcDeFgHiJkL", "k3j4h5g6f7", "xkcdqwrtzpsd", "0123456789", "a%20b"] {
            assert!(hinted(&format!("rtsp://192.0.2.1/{secret}")).is_empty(), "{secret}");
        }
        assert!(hinted("rtsp://garage:pw@192.0.2.1/garage").is_empty(), "the user name");
        let stream = at("rtsp", "rtsp://admin:hunter%202@192.0.2.20/live?key=topsecret");
        for title in ["Cam of ADMIN", "hunter 2", "hunter%202", "my topsecret cam", "rtsp://x/y"] {
            assert_eq!(title_of(&stream, title), None, "{title}");
        }
        assert_eq!(title_of(&stream, "Back \u{202e}garden\n").as_deref(), Some("Back garden"));
    }

    #[test]
    fn a_program_is_known_by_what_it_writes() {
        assert_eq!(app_of("obs-output module (libobs version 30.1.2)"), "OBS");
        assert_eq!(app_of("Larix Broadcaster 1.3"), "Larix");
        assert_eq!((app_of("Lavf61.7.100"), app_of("")), ("", ""));
    }
}
