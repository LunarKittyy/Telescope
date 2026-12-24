//! Pages for other devices on the network, over HTTPS (telescope.browser_server's TlsServer and PageHandler): the certificate every
//! such server shares, the server with its connection caps and the headers every page gets. The On Air sign is the first
//! thing served and the Browser camera's page is the next. The link crate implements it.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// One request, as far as a page cares: what was asked for and the headers it came with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// "GET" or "HEAD", the only ones that get this far.
    pub method: String,
    /// The path and query as sent ("/state?after=3").
    pub target: String,
    /// Names as sent; look them up with header().
    pub headers: Vec<(String, String)>,
}

impl Request {
    pub fn path(&self) -> &str {
        self.target.split_once('?').map_or(self.target.as_str(), |(path, _)| path)
    }

    pub fn query(&self) -> &str {
        self.target.split_once('?').map_or("", |(_, query)| query)
    }

    /// The value of the first query parameter with this name, still percent-encoded.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.query().split('&').filter_map(|pair| pair.split_once('=').or(Some((pair, "")))).find(|(k, _)| *k == name).map(|(_, v)| v)
    }

    /// A header's value by name, whatever the case it was sent in.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// What to answer. The server adds the headers every page gets (Cache-Control, the content security policy...) and leaves
/// the body off an answer to HEAD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    /// How long the server holds it back first. The connection may be closed meanwhile to make room for another.
    pub hold: Duration,
    /// The request gave the link's code, so the server keeps places for the device it came from. An upgrade says that by itself.
    pub known: bool,
}

impl Reply {
    pub fn new(status: u16, body: impl Into<Vec<u8>>, content_type: &str) -> Reply {
        Reply { status, content_type: content_type.into(), body: body.into(), hold: Duration::ZERO, known: false }
    }

    /// A short plain-text answer (_reply's default content type).
    pub fn text(status: u16, body: &str) -> Reply {
        Reply::new(status, body, "text/plain; charset=utf-8")
    }
}

/// What a page does with each request. Called on the connection's own thread, so it may wait (a page held open until
/// something changes) without holding up anything else. `stats` is the server's, for counting a page loaded or a link refused.
pub trait PageHandler: Send + Sync {
    fn handle(&self, request: &Request, stats: &ServerStats) -> Reply;
    /// Asked before handle(): Some takes the connection over (a WebSocket). The server answers 101 with its headers,
    /// then hands the connection to its run on this same thread and closes it once run returns.
    fn upgrade(&self, _request: &Request, _stats: &ServerStats) -> Option<Upgrade> {
        None
    }
}

/// A connection a page took over after its 101 answer: reads and writes go over its TLS.
pub trait Socket: std::io::Read + std::io::Write + Send {
    /// How long a read waits before it fails with WouldBlock or TimedOut; None for as long as it takes.
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> std::io::Result<()>;
}

/// What a page that takes a connection over answers with, and what it does with it after.
pub struct Upgrade {
    /// Headers for the 101 answer, besides the status line ("Upgrade", "Sec-WebSocket-Accept"...).
    pub headers: Vec<(String, String)>,
    pub run: Box<dyn FnOnce(Box<dyn Socket>) + Send>,
}

/// How far devices got, for telling a firewall from a certificate warning from an old link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    /// A device reached this computer.
    Connections,
    /// A browser hung up during the TLS handshake (it hasn't accepted the certificate yet).
    TlsFailed,
    /// A browser loaded the page.
    Pages,
    /// A browser was refused with an old or wrong link.
    Refused,
    /// A browser connected.
    Browsers,
}

impl Step {
    pub const ALL: [Step; 5] = [Step::Connections, Step::TlsFailed, Step::Pages, Step::Refused, Step::Browsers];

    /// What the log says the first time it happens.
    pub fn text(self) -> &'static str {
        match self {
            Step::Connections => "a device reached this computer",
            Step::TlsFailed => "a browser hung up during the TLS handshake (it hasn't accepted the certificate yet)",
            Step::Pages => "a browser loaded the page",
            Step::Refused => "a browser was refused with an old or wrong link",
            Step::Browsers => "a browser connected",
        }
    }
}

/// Counts only: no addresses or tokens. Each step is logged the first time it happens.
#[derive(Debug)]
pub struct ServerStats {
    pub port: u16,
    pub wanted_port: u16,
    /// wanted_port was taken, so port is whatever was free.
    pub fell_back: bool,
    /// What its log lines start with.
    pub label: String,
    pub started: Instant,
    counts: Mutex<HashMap<Step, u64>>,
}

impl ServerStats {
    pub fn new(port: u16, wanted_port: u16, fell_back: bool, label: &str) -> ServerStats {
        ServerStats { port, wanted_port, fell_back, label: label.into(), started: Instant::now(), counts: Mutex::default() }
    }

    pub fn note(&self, step: Step) {
        let first = {
            let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
            let n = counts.entry(step).or_insert(0);
            *n += 1;
            *n == 1
        };
        if first {
            log::info!("{}: {}", self.label, step.text());
        }
    }

    pub fn count(&self, step: Step) -> u64 {
        self.counts.lock().unwrap_or_else(|e| e.into_inner()).get(&step).copied().unwrap_or(0)
    }

    pub fn nothing_arrived(&self) -> bool {
        self.count(Step::Connections) == 0
    }
}

/// The certificate and key (PEM files) a server presents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Certificate {
    pub cert: PathBuf,
    pub key: PathBuf,
}

/// Where and as what a server listens.
#[derive(Clone, Debug)]
pub struct Serve {
    /// 0 for any free one. A port that's taken falls back to any free one, which stats().fell_back says.
    pub port: u16,
    /// The address to listen on; "" for all of them.
    pub host: String,
    /// What its log lines start with.
    pub label: String,
}

/// A running server. It stops when stop() is called or it's dropped.
pub trait WebServer: Send + Sync {
    /// The port it listens on.
    fn port(&self) -> u16;
    fn stats(&self) -> Arc<ServerStats>;
    fn stop(&self);
}

/// Certificates of their own for names a server is reached by (SNI), so an address change doesn't touch them. The empty name
/// is what an address is shown, once that's been made again.
#[derive(Debug, Default)]
pub struct NamedCertificates(Mutex<HashMap<String, Certificate>>, AtomicU64);

impl NamedCertificates {
    /// What `name` (lower case) is served with from now on.
    pub fn insert(&self, name: &str, certificate: Certificate) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(name.into(), certificate);
        self.1.fetch_add(1, Ordering::SeqCst);
    }

    /// Moves on with each insert: whoever keeps certificates it read starts over.
    pub fn changes(&self) -> u64 {
        self.1.load(Ordering::SeqCst)
    }

    pub fn get(&self, name: &str) -> Option<Certificate> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned()
    }
}

pub trait Web: Send + Sync {
    /// The addresses another device could reach this computer on, best first (ip_utils.get_pairing_addresses).
    fn addresses(&self) -> Vec<String>;
    /// The certificate in folder, made again when it's missing, unreadable or about to run out; the same one for as long
    /// as it's valid, so a browser that was told to trust it once keeps doing so. It names `hosts` (IP addresses) and
    /// localhost. Err says why it couldn't be made.
    fn certificate(&self, folder: &Path, hosts: &[String]) -> Result<Certificate, String>;
    /// Starts serving `handler` over TLS 1.2 or newer. Err says why it couldn't start.
    fn serve(&self, certificate: &Certificate, serve: &Serve, handler: Arc<dyn PageHandler>) -> Result<Box<dyn WebServer>, String>;
    /// A certificate for the DNS name alone, made once in folder and kept until it's about to run out.
    fn named_certificate(&self, _folder: &Path, _name: &str) -> Result<Certificate, String> {
        Err("this server has no certificates for names".into())
    }
    /// serve, showing a connection that asks for a name in `named` that name's certificate and any other one `certificate`.
    fn serve_named(&self, certificate: &Certificate, _named: Arc<NamedCertificates>, serve: &Serve, handler: Arc<dyn PageHandler>)
                   -> Result<Box<dyn WebServer>, String> {
        self.serve(certificate, serve, handler)
    }
    /// The name a device on this network answers to over mDNS ("shed-pi"), asked for about a second. None for an address elsewhere.
    fn device_name(&self, _address: std::net::IpAddr) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(target: &str) -> Request {
        Request { method: "GET".into(), target: target.into(), headers: vec![("Authorization".into(), "Bearer abc".into())] }
    }

    #[test]
    fn a_request_is_taken_apart() {
        let r = request("/state?after=3&x");
        assert_eq!((r.path(), r.query()), ("/state", "after=3&x"));
        assert_eq!((r.param("after"), r.param("x"), r.param("y")), (Some("3"), Some(""), None));
        assert_eq!(request("/").query(), "");
        assert_eq!(r.header("authorization"), Some("Bearer abc"));
        assert_eq!(r.header("Cookie"), None);
    }

    #[test]
    fn the_first_of_each_step_is_logged_and_all_are_counted() {
        let stats = ServerStats::new(7482, 7482, false, "On Air");
        assert!(stats.nothing_arrived());
        stats.note(Step::Connections);
        stats.note(Step::Connections);
        stats.note(Step::Refused);
        assert_eq!((stats.count(Step::Connections), stats.count(Step::Refused), stats.count(Step::Pages)), (2, 1, 0));
        assert!(!stats.nothing_arrived());
        assert!(Step::ALL.iter().all(|s| !s.text().is_empty()));
    }
}
