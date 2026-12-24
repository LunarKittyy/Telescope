//! Pages for other devices over HTTPS:
//! the self-signed certificate every such server shares, and a small HTTP/1.1 server on rustls with the same caps on
//! connections and the same headers on every answer.

use crate::net;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use telescope_core::web::{Certificate, NamedCertificates, PageHandler, Reply, Request, Serve, ServerStats, Socket, Step, Upgrade, Web,
                         WebServer};

/// Browsers refuse certificates valid for more than 398 days, so it's renewed a month before it runs out.
const CERT_DAYS: i64 = 397;
const CERT_RENEW_DAYS: i64 = 30;
/// The same files Python wrote, so a browser that was told to trust the certificate keeps doing so across the switch.
const CERT_FILE: &str = "browser_camera_cert.pem";
const KEY_FILE: &str = "browser_camera_key.pem";

/// Handshake and HTTP request: nothing for this long ends the connection, a quiet kept-alive one included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// All of one request's line and headers, from its first byte: a slow drip can't keep the connection past this.
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONNECTIONS: usize = 16;
const MAX_PER_ADDRESS: usize = 6;
/// How many of them devices that haven't given the link's code yet may have together; the rest wait for the ones that did.
const MAX_NEW: usize = 10;
/// The addresses remembered for having given it, the latest ones.
const MAX_KNOWN: usize = 64;
/// The longest request line or header line (http.server's limit).
const MAX_LINE: u64 = 65536;
const MAX_HEADERS: usize = 100;

/// What an answer's headers say besides its type and length (PageHandler._reply).
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; connect-src 'self' wss:; img-src 'self' data:; \
                                       style-src 'self' 'unsafe-inline'; media-src 'self' blob: mediastream:; frame-ancestors 'none'";

/// The system's Web: addresses from the network adapters, a certificate made with ring and a server on rustls.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemWeb;

impl Web for SystemWeb {
    fn addresses(&self) -> Vec<String> {
        net::pairing_addresses().into_iter().map(|a| a.ip).collect()
    }

    fn device_name(&self, address: IpAddr) -> Option<String> {
        crate::browser::names::device_name(address)
    }

    fn certificate(&self, folder: &Path, hosts: &[String]) -> Result<Certificate, String> {
        ensure_certificate(folder, hosts, unix_now())
    }

    fn serve(&self, certificate: &Certificate, serve: &Serve, handler: Arc<dyn PageHandler>) -> Result<Box<dyn WebServer>, String> {
        let config = tls_config(&certificate.cert, &certificate.key)?;
        Ok(Box::new(Server::start(config, serve, handler).map_err(|e| e.to_string())?))
    }

    fn named_certificate(&self, folder: &Path, name: &str) -> Result<Certificate, String> {
        ensure_named_certificate(folder, name, unix_now())
    }

    fn serve_named(&self, certificate: &Certificate, named: Arc<NamedCertificates>, serve: &Serve, handler: Arc<dyn PageHandler>)
                   -> Result<Box<dyn WebServer>, String> {
        let config = named_tls_config(certificate, named)?;
        Ok(Box::new(Server::start(config, serve, handler).map_err(|e| e.to_string())?))
    }
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

// ── The certificate ──────────────────────────────────────────────────────────

/// (cert, key) in folder, made or renewed when missing, unreadable, about to run out or not good for one of `hosts`. The same
/// certificate is used as long as it's valid and covers them. `now` is unix seconds.
pub fn ensure_certificate(folder: &Path, hosts: &[String], now: i64) -> Result<Certificate, String> {
    let beside = folder.join(KEY_FILE);
    let found = pair_at(folder.join(CERT_FILE), beside.clone());
    if certificate_fresh(&found, hosts, now) {
        return Ok(found);
    }
    let (cert, key) = make_certificate(hosts, now)?;
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    write_pair(found.cert, &beside, &cert, &key)
}

/// A certificate's files: the one with its key in it, or the two an earlier version wrote.
fn pair_at(cert: PathBuf, beside: PathBuf) -> Certificate {
    let key = if beside.is_file() { beside } else { cert.clone() };
    Certificate { cert, key }
}

/// Certificate and key go into one file in one step, so that neither a handshake nor a failed write sees one without the other.
fn write_pair(path: PathBuf, beside: &Path, cert: &[u8], key: &[u8]) -> Result<Certificate, String> {
    write_private(&path, [pem("CERTIFICATE", cert), pem("PRIVATE KEY", key)].concat().as_bytes())?;
    let _ = std::fs::remove_file(beside); // an earlier version's key, for the certificate that's gone
    Ok(Certificate { cert: path.clone(), key: path })
}

/// The folder, inside the settings folder, of the certificates made for single names.
const NAMES_FOLDER: &str = "browser_camera_names";

/// Whether `name` is a DNS name that can also be a file name.
pub fn is_dns_name(name: &str) -> bool {
    name.len() <= 253 && name.split('.').all(|label| !label.is_empty() && label.len() <= 63
        && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
}

/// (cert, key) for one DNS name. It is left alone when addresses change, so a browser told to trust it keeps doing so.
pub fn ensure_named_certificate(folder: &Path, name: &str, now: i64) -> Result<Certificate, String> {
    if !is_dns_name(name) {
        return Err("not a name a certificate can be made for".into());
    }
    let folder = folder.join(NAMES_FOLDER);
    let beside = folder.join(format!("{name}.key.pem"));
    let found = pair_at(folder.join(format!("{name}.cert.pem")), beside.clone());
    if certificate_fresh(&found, &[], now) {
        return Ok(found);
    }
    let (cert, key) = make_certificate(&[name.to_string()], now)?;
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    write_pair(found.cert, &beside, &cert, &key)
}

fn certificate_fresh(found: &Certificate, hosts: &[String], now: i64) -> bool {
    if !found.cert.is_file() || tls_config(&found.cert, &found.key).is_err() {
        return false;
    }
    let Ok(der) = CertificateDer::from_pem_file(&found.cert) else { return false };
    if !not_after(&der).is_some_and(|end| end - now > CERT_RENEW_DAYS * 86400) {
        return false;
    }
    // A new network gives the computer an address the certificate wasn't made for, and a browser refuses it
    let covered = alt_addresses(&der);
    hosts.iter().filter_map(|host| host.parse::<IpAddr>().ok()).all(|host| covered.as_ref().is_some_and(|list| list.contains(&host)))
}

/// The addresses a certificate is good for, from its subject alternative names. None when they can't be read.
fn alt_addresses(cert: &[u8]) -> Option<Vec<IpAddr>> {
    let (_, cert, _) = read_der(cert)?;
    let (_, tbs, _) = read_der(cert)?;
    let (tag, _, after) = read_der(tbs)?;
    let mut fields = if tag == 0xa0 { after } else { tbs };
    // Serial, signature algorithm, issuer, validity, subject and key come before the extensions
    for _ in 0..6 {
        fields = read_der(fields)?.2;
    }
    // Extensions are the explicit [3] element; unique IDs may come before it
    let mut extensions = None;
    while !fields.is_empty() {
        let (tag, content, rest) = read_der(fields)?;
        if tag == 0xa3 {
            extensions = Some(content);
        }
        fields = rest;
    }
    let (_, mut list, _) = read_der(extensions?)?;
    while !list.is_empty() {
        let (_, extension, rest) = read_der(list)?;
        list = rest;
        let (_, id, value) = read_der(extension)?;
        if id != [0x55, 0x1d, 0x11] {
            continue;
        }
        // An optional "critical" flag sits before the octet string
        let (mut tag, mut content, after) = read_der(value)?;
        if tag == 0x01 {
            (tag, content, _) = read_der(after)?;
        }
        if tag != 0x04 {
            return None;
        }
        let (_, mut names, _) = read_der(content)?;
        let mut found = Vec::new();
        while !names.is_empty() {
            let (tag, name, rest) = read_der(names)?;
            names = rest;
            match (tag, name.len()) {
                (0x87, 4) => found.push(IpAddr::from(<[u8; 4]>::try_from(name).ok()?)),
                (0x87, 16) => found.push(IpAddr::from(<[u8; 16]>::try_from(name).ok()?)),
                _ => {}
            }
        }
        return Some(found);
    }
    None
}

/// The private key's file is only for us (os.open(..., 0o600)), written beside it and moved over, so a cut-off write never
/// leaves half a file.
pub(crate) fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    let written = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&tmp)?.write_all(data)?;
        std::fs::rename(&tmp, path)
    })();
    written.map_err(|e| e.to_string())
}

fn pem(label: &str, der: &[u8]) -> String {
    use base64::Engine;
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in text.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).unwrap_or_default());
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// A DER element: tag, length and content.
fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match content.len() {
        n if n < 0x80 => out.push(n as u8),
        n if n < 0x100 => out.extend([0x81, n as u8]),
        n => out.extend([0x82, (n >> 8) as u8, n as u8]),
    }
    out.extend_from_slice(content);
    out
}

fn concat(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.iter().flatten().copied().collect()
}

/// days since 1970-01-01 to (year, month, day), proleptic Gregorian (Howard Hinnant's civil_from_days).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (month <= 2) as i64, month, day)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - (month <= 2) as i64;
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A time as X.509 writes it: UTCTime up to 2049, GeneralizedTime after.
fn der_time(unix: i64) -> Vec<u8> {
    let (year, month, day) = civil_from_days(unix.div_euclid(86400));
    let secs = unix.rem_euclid(86400);
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    if (1950..2050).contains(&year) {
        der(0x17, format!("{:02}{month:02}{day:02}{h:02}{m:02}{s:02}Z", year % 100).as_bytes())
    } else {
        der(0x18, format!("{year:04}{month:02}{day:02}{h:02}{m:02}{s:02}Z").as_bytes())
    }
}

/// Reads one DER element: (tag, content, what follows).
fn read_der(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = data.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        (rest[..n].iter().fold(0usize, |acc, b| acc << 8 | *b as usize), &rest[n..])
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// When the certificate stops being valid, in unix seconds.
fn not_after(cert: &[u8]) -> Option<i64> {
    let (_, cert, _) = read_der(cert)?;
    let (_, tbs, _) = read_der(cert)?;
    // The version is optional; then the serial, the signature algorithm and the issuer come before the validity
    let (tag, _, after) = read_der(tbs)?;
    let mut fields = if tag == 0xa0 { after } else { tbs };
    for _ in 0..3 {
        fields = read_der(fields)?.2;
    }
    let (_, validity, _) = read_der(fields)?;
    let (_, _, ends) = read_der(validity)?;
    let (tag, text, _) = read_der(ends)?;
    let text = std::str::from_utf8(text).ok()?.strip_suffix('Z')?;
    let digits: Vec<i64> = text.as_bytes().chunks(2).map(|c| std::str::from_utf8(c).ok()?.parse().ok()).collect::<Option<_>>()?;
    let (year, rest) = match (tag, digits.as_slice()) {
        (0x17, [yy, rest @ ..]) => (if *yy < 50 { 2000 + yy } else { 1900 + yy }, rest),
        (0x18, [hi, lo, rest @ ..]) => (hi * 100 + lo, rest),
        _ => return None,
    };
    let [month, day, h, m, s] = rest else { return None };
    Some(days_from_civil(year, *month, *day) * 86400 + h * 3600 + m * 60 + s)
}

/// A self-signed certificate and its PKCS#8 key, both DER: an ECDSA P-256 key, "Telescope" as its name and localhost and `hosts`
/// as the names it's good for, valid from a day ago for 397 days, for a server and nothing else.
fn make_certificate(hosts: &[String], now: i64) -> Result<(Vec<u8>, Vec<u8>), String> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).map_err(|e| e.to_string())?;
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).map_err(|e| e.to_string())?;

    let oid = |bytes: &[u8]| der(0x06, bytes);
    let ecdsa_sha256 = der(0x30, &oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]));
    let name = der(0x30, &der(0x31, &der(0x30, &concat(&[oid(&[0x55, 0x04, 0x03]), der(0x0c, b"Telescope")]))));
    let mut public = vec![0u8];
    public.extend_from_slice(key.public_key().as_ref());
    let spki = der(0x30, &concat(&[
        der(0x30, &concat(&[oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]), oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07])])),
        der(0x03, &public),
    ]));

    let mut serial = [0u8; 16];
    rng.fill(&mut serial).map_err(|e| e.to_string())?;
    serial[0] = serial[0] & 0x3f | 0x40;

    let mut names = der(0x82, b"localhost");
    for host in hosts {
        match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => names.extend(der(0x87, &ip.octets())),
            Ok(IpAddr::V6(ip)) => names.extend(der(0x87, &ip.octets())),
            Err(_) if is_dns_name(host) && host != "localhost" => names.extend(der(0x82, host.as_bytes())),
            Err(_) => {}
        }
    }
    let extension = |id: &[u8], critical: bool, value: Vec<u8>| {
        let mut parts = vec![oid(id)];
        if critical {
            parts.push(der(0x01, &[0xff]));
        }
        parts.push(der(0x04, &value));
        der(0x30, &concat(&parts))
    };
    let extensions = der(0xa3, &der(0x30, &concat(&[
        extension(&[0x55, 0x1d, 0x11], false, der(0x30, &names)),
        extension(&[0x55, 0x1d, 0x13], true, der(0x30, &[])),
        extension(&[0x55, 0x1d, 0x25], false, der(0x30, &oid(&[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01]))),
    ])));

    let tbs = der(0x30, &concat(&[
        der(0xa0, &der(0x02, &[2])),
        der(0x02, &serial),
        ecdsa_sha256.clone(),
        name.clone(),
        der(0x30, &concat(&[der_time(now - 86400), der_time(now + CERT_DAYS * 86400)])),
        name,
        spki,
        extensions,
    ]));
    let signature = key.sign(&rng, &tbs).map_err(|e| e.to_string())?;
    let mut bits = vec![0u8];
    bits.extend_from_slice(signature.as_ref());
    let cert = der(0x30, &concat(&[tbs, ecdsa_sha256, der(0x03, &bits)]));
    Ok((cert, pkcs8.as_ref().to_vec()))
}

/// The chain and key in a certificate's file, from one read. An earlier version's key is in the file at `beside`.
fn read_pair(cert: &Path, beside: &Path) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    let pem = std::fs::read(cert).map_err(|e| e.to_string())?;
    let certs = CertificateDer::pem_slice_iter(&pem).collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    let key = PrivateKeyDer::from_pem_slice(&pem).or_else(|_| PrivateKeyDer::from_pem_file(beside)).map_err(|e| e.to_string())?;
    Ok((certs, key))
}

fn tls_config(cert: &Path, key: &Path) -> Result<Arc<rustls::ServerConfig>, String> {
    let (certs, key) = read_pair(cert, key)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(config))
}

/// The certificate a name asked for has, loaded the first time it's asked; the default for anything else.
#[derive(Debug)]
struct ByName {
    named: Arc<NamedCertificates>,
    default: Arc<CertifiedKey>,
    /// What's been read, for as long as `named` stays as it was then.
    loaded: Mutex<(u64, HashMap<String, Arc<CertifiedKey>>)>,
}

impl ResolvesServerCert for ByName {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        // Browsers send no name for an address: that and an unknown name get the "" entry, or the certificate it started with
        let mut name = hello.server_name().map(str::to_ascii_lowercase).unwrap_or_default();
        let mut loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        if loaded.0 != self.named.changes() {
            *loaded = (self.named.changes(), HashMap::new());
        }
        if self.named.get(&name).is_none() {
            name.clear();
        }
        if let Some(found) = loaded.1.get(&name) {
            return Some(found.clone());
        }
        let Some(files) = self.named.get(&name) else { return Some(self.default.clone()) };
        match certified_key(&files.cert, &files.key) {
            Ok(key) => Some(loaded.1.entry(name).or_insert(key).clone()),
            Err(e) => {
                log::warn!("Couldn't read a certificate: {e}");
                Some(self.default.clone())
            }
        }
    }
}

fn certified_key(cert: &Path, key: &Path) -> Result<Arc<CertifiedKey>, String> {
    let (certs, key) = read_pair(cert, key)?;
    let signer = rustls::crypto::ring::sign::any_supported_type(&key).map_err(|e| e.to_string())?;
    Ok(Arc::new(CertifiedKey::new(certs, signer)))
}

fn named_tls_config(default: &Certificate, named: Arc<NamedCertificates>) -> Result<Arc<rustls::ServerConfig>, String> {
    let resolver = ByName { named, default: certified_key(&default.cert, &default.key)?, loaded: Mutex::default() };
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(resolver));
    Ok(Arc::new(config))
}

// ── The server ───────────────────────────────────────────────────────────────

/// A connection that counts against the caps, and what it takes to close it from outside.
struct Entry {
    id: u64,
    from: IpAddr,
    /// Between requests: nothing is being asked or answered, so it can go to make room.
    idle: Arc<AtomicBool>,
    /// A request on it gave the link's code.
    known: Arc<AtomicBool>,
    tcp: Option<TcpStream>,
}

/// Connections open now, oldest first, in total and for each address.
#[derive(Default)]
struct Open {
    list: Mutex<Vec<Entry>>,
    /// Addresses a connection gave the link's code from, the latest last.
    known: Mutex<Vec<IpAddr>>,
    next: AtomicU64,
}

impl Open {
    /// Takes a place for a connection from this address. At a cap, the oldest idle connection (kept alive and quiet) gives
    /// its place up, from this address first, so a browser holding spare sockets can still open a new one. An address that never gave
    /// the link's code shares MAX_NEW places with the others like it.
    fn enter(self: &Arc<Self>, from: IpAddr, tcp: &TcpStream) -> Option<Place> {
        let mut open = self.list.lock().unwrap_or_else(|e| e.into_inner());
        for entry in open.iter().filter(|e| e.known.load(Ordering::SeqCst)) {
            self.remember(entry.from);
        }
        let known = self.known.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let new = |address: &IpAddr| !known.contains(address);
        let address_full = |open: &[Entry]| open.iter().filter(|e| e.from == from).count() >= MAX_PER_ADDRESS;
        let new_full = |open: &[Entry]| new(&from) && open.iter().filter(|e| new(&e.from)).count() >= MAX_NEW;
        let full = |open: &[Entry]| open.len() >= MAX_CONNECTIONS || address_full(open) || new_full(open);
        if full(&open) {
            let idle = |e: &Entry| e.idle.load(Ordering::SeqCst);
            let victim = open.iter().position(|e| e.from == from && idle(e))
                .or_else(|| if address_full(&open) { None } else { open.iter().position(|e| idle(e) && new(&e.from)) })
                .or_else(|| if address_full(&open) || new_full(&open) { None } else { open.iter().position(idle) })?;
            let gone = open.remove(victim);
            gone.idle.store(false, Ordering::SeqCst); // tells an answer being held back to stop
            if let Some(tcp) = gone.tcp {
                let _ = tcp.shutdown(Shutdown::Both);
            }
            if full(&open) {
                return None;
            }
        }
        let (id, idle, known) = (self.next.fetch_add(1, Ordering::SeqCst), Arc::<AtomicBool>::default(), Arc::<AtomicBool>::default());
        open.push(Entry { id, from, idle: idle.clone(), known: known.clone(), tcp: tcp.try_clone().ok() });
        Some(Place { open: self.clone(), id, idle, known })
    }

    fn remember(&self, address: IpAddr) {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        known.retain(|a| *a != address);
        known.push(address);
        if known.len() > MAX_KNOWN {
            known.remove(0);
        }
    }
}

struct Place {
    open: Arc<Open>,
    id: u64,
    idle: Arc<AtomicBool>,
    known: Arc<AtomicBool>,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut open = self.open.list.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = open.iter().position(|e| e.id == self.id) {
            let gone = open.remove(i);
            if gone.known.load(Ordering::SeqCst) {
                self.open.remember(gone.from);
            }
        }
    }
}

struct Server {
    stats: Arc<ServerStats>,
    stopping: Arc<AtomicBool>,
    address: SocketAddr,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Server {
    fn start(config: Arc<rustls::ServerConfig>, serve: &Serve, handler: Arc<dyn PageHandler>) -> std::io::Result<Server> {
        let host = if serve.host.is_empty() { "0.0.0.0" } else { serve.host.as_str() };
        let (listener, fell_back) = match TcpListener::bind((host, serve.port)) {
            Ok(listener) => (listener, false),
            // Taken: any free port
            Err(_) => (TcpListener::bind((host, 0))?, true),
        };
        let address = listener.local_addr()?;
        let stats = Arc::new(ServerStats::new(address.port(), serve.port, fell_back, &serve.label));
        if fell_back {
            log::warn!("{}: port {} was taken, listening on {} instead", serve.label, serve.port, address.port());
        } else {
            log::info!("{}: listening on port {}", serve.label, address.port());
        }
        let stopping = Arc::new(AtomicBool::new(false));
        let (seen, quit, open) = (stats.clone(), stopping.clone(), Arc::new(Open::default()));
        let thread = std::thread::Builder::new().name("web-server".into()).spawn(move || {
            for conn in listener.incoming() {
                if quit.load(Ordering::SeqCst) {
                    return;
                }
                let conn = match conn {
                    Ok(conn) => conn,
                    Err(e) => {
                        // Out of file handles fails at once every time: a pause keeps the loop from spinning a core until one frees up
                        if !matches!(e.kind(), std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::Interrupted) {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        continue;
                    }
                };
                let Some(place) = conn.peer_addr().ok().and_then(|a| open.enter(a.ip(), &conn)) else {
                    let _ = conn.shutdown(Shutdown::Both);
                    continue;
                };
                seen.note(Step::Connections);
                let (config, handler, stats) = (config.clone(), handler.clone(), seen.clone());
                let spawned = std::thread::Builder::new().name("web-connection".into()).spawn(move || {
                    connection(conn, config, &*handler, &stats, place.idle.clone(), place.known.clone());
                    drop(place);
                });
                if let Err(e) = spawned {
                    log::warn!("A connection couldn't get a thread: {e}");
                }
            }
        })?;
        Ok(Server { stats, stopping, address, thread: Mutex::new(Some(thread)) })
    }
}

impl WebServer for Server {
    fn port(&self) -> u16 {
        self.address.port()
    }

    fn stats(&self) -> Arc<ServerStats> {
        self.stats.clone()
    }

    fn stop(&self) {
        if !self.stopping.swap(true, Ordering::SeqCst) {
            // The accept loop is waiting for a connection: this is the one that lets it see it's over
            let ip = if self.address.ip().is_unspecified() { IpAddr::from([127, 0, 0, 1]) } else { self.address.ip() };
            let woken = TcpStream::connect_timeout(&SocketAddr::new(ip, self.address.port()), Duration::from_secs(1)).is_ok();
            // The port is free once that loop has ended: a server started right after this gets it back
            if let Some(thread) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take().filter(|_| woken) {
                let _ = thread.join();
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        414 => "Request-URI Too Long",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "Unknown",
    }
}

/// An HTTP date ("Thu, 29 Oct 2026 16:00:00 GMT").
fn http_date(unix: i64) -> String {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = unix.div_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    let secs = unix.rem_euclid(86400);
    format!("{}, {day:02} {} {year} {:02}:{:02}:{:02} GMT", DAYS[(days + 3).rem_euclid(7) as usize], MONTHS[month as usize - 1],
            secs / 3600, secs % 3600 / 60, secs % 60)
}

/// A socket whose reads end at a deadline, however many reads TLS makes to get one record: the timeout of each read is
/// what's left of it, so a peer dripping a byte at a time can't hold a connection past it.
struct Limited {
    tcp: TcpStream,
    /// The longest one read waits, deadline or not; None for as long as it takes.
    timeout: Option<Duration>,
    deadline: Option<Instant>,
    /// Set while the connection waits for a request to begin, for the caps to find what can make room.
    idle: Arc<AtomicBool>,
    /// Set once a request gave the link's code, which keeps places for its address.
    known: Arc<AtomicBool>,
}

impl Limited {
    fn new(tcp: TcpStream) -> Limited {
        Limited { tcp, timeout: Some(REQUEST_TIMEOUT), deadline: None, idle: Arc::default(), known: Arc::default() }
    }
}

impl Read for Limited {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut wait = self.timeout;
        if let Some(deadline) = self.deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            wait = Some(wait.map_or(left, |w| w.min(left)));
        }
        self.tcp.set_read_timeout(wait)?;
        self.tcp.read(buf)
    }
}

impl Write for Limited {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.tcp.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.tcp.flush()
    }
}

/// The TLS handshake, all of it inside `within`.
fn finish_handshake(tls: &mut rustls::ServerConnection, tcp: &mut Limited, within: Duration) -> std::io::Result<()> {
    tcp.deadline = Some(Instant::now() + within);
    while tls.is_handshaking() {
        tls.complete_io(tcp)?;
    }
    tcp.deadline = None;
    Ok(())
}

/// One connection on its own thread: the TLS handshake, then requests until the other end or a timeout ends it.
fn connection(tcp: TcpStream, config: Arc<rustls::ServerConfig>, handler: &dyn PageHandler, stats: &ServerStats, idle: Arc<AtomicBool>, known: Arc<AtomicBool>) {
    let _ = tcp.set_write_timeout(Some(REQUEST_TIMEOUT));
    let _ = tcp.set_nodelay(true);
    let Ok(mut tls) = rustls::ServerConnection::new(config) else { return };
    let mut tcp = Limited::new(tcp);
    (tcp.idle, tcp.known) = (idle, known);
    if finish_handshake(&mut tls, &mut tcp, REQUEST_TIMEOUT).is_err() {
        // A browser that hasn't accepted the certificate yet hangs up here, which is expected
        stats.note(Step::TlsFailed);
        return;
    }
    let mut stream = BufReader::new(rustls::StreamOwned::new(tls, tcp));
    let upgrade = loop {
        match serve_request(&mut stream, handler, stats) {
            Served::Again => {}
            Served::Done => break None,
            Served::Upgrade(upgrade) => break Some(upgrade),
        }
    };
    if let Some(upgrade) = upgrade {
        let mut socket = Taken(stream);
        if switch_protocols(&mut socket, &upgrade.headers) {
            let run = upgrade.run;
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || run(Box::new(socket))));
        }
        return;
    }
    let tls = stream.get_mut();
    tls.conn.send_close_notify();
    let _ = tls.flush();
}

/// A connection a page took over: what was read ahead stays in the buffer, so nothing the other end sent is lost.
struct Taken(BufReader<rustls::StreamOwned<rustls::ServerConnection, Limited>>);

impl Read for Taken {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // The timeout covers this whole read, so a record dripped in pieces still gives the caller its turn
        let sock = &mut self.0.get_mut().sock;
        sock.deadline = sock.timeout.map(|t| Instant::now() + t);
        self.0.read(buf)
    }
}

impl Write for Taken {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let tls = self.0.get_mut();
        tls.sock.deadline = None;
        tls.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let tls = self.0.get_mut();
        tls.sock.deadline = None;
        tls.flush()
    }
}

impl Socket for Taken {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.0.get_mut().sock.timeout = timeout;
        Ok(())
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        let tls = self.0.get_mut();
        tls.conn.send_close_notify();
        let _ = tls.flush();
    }
}

/// The 101 answer an upgrade starts with; false when the other end is gone.
fn switch_protocols(out: &mut impl Write, headers: &[(String, String)]) -> bool {
    let mut text = String::from("HTTP/1.1 101 Switching Protocols\r\nServer: Telescope\r\n");
    text.push_str(&format!("Date: {}\r\n", http_date(unix_now())));
    for (k, v) in headers {
        text.push_str(&format!("{k}: {v}\r\n"));
    }
    text.push_str("\r\n");
    out.write_all(text.as_bytes()).and_then(|_| out.flush()).is_ok()
}

/// What one request left the connection to do.
enum Served {
    Again,
    Done,
    Upgrade(Upgrade),
}

/// A stream whose next reads can be given a deadline, past which they fail whatever trickles in.
trait Timed {
    fn limit_reads(&mut self, until: Option<Instant>);

    /// Whether the connection is between requests, where it may be closed to make room for another.
    fn waiting(&mut self, _idle: bool) {}

    /// Notes that a request on this connection gave the link's code.
    fn gave_code(&mut self) {}

    /// Waits before an answer, open to being closed for room meanwhile; false if it was.
    fn hold(&mut self, time: Duration) -> bool {
        std::thread::sleep(time);
        true
    }
}

impl Timed for rustls::StreamOwned<rustls::ServerConnection, Limited> {
    fn limit_reads(&mut self, until: Option<Instant>) {
        self.sock.deadline = until;
    }

    fn waiting(&mut self, idle: bool) {
        self.sock.idle.store(idle, Ordering::SeqCst);
    }

    fn gave_code(&mut self) {
        self.sock.known.store(true, Ordering::SeqCst);
    }

    fn hold(&mut self, time: Duration) -> bool {
        let until = Instant::now() + time;
        self.waiting(true);
        while self.sock.idle.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(until.saturating_duration_since(Instant::now()).min(Duration::from_millis(20)));
        }
        self.sock.idle.swap(false, Ordering::SeqCst)
    }
}

/// The line up to its newline without it, or None when the connection ended or the line is past `MAX_LINE` (Err(true)). Err(false) is a failed read or `deadline` passing.
fn read_line<S: Read + Timed>(stream: &mut BufReader<S>, deadline: Instant) -> Result<Option<String>, bool> {
    let mut line = Vec::new();
    loop {
        if stream.buffer().is_empty() {
            if deadline <= Instant::now() {
                return Err(false);
            }
            stream.get_mut().limit_reads(Some(deadline));
        }
        let chunk = stream.fill_buf().map_err(|_| false)?;
        if chunk.is_empty() {
            return Ok(if line.is_empty() { None } else { Some(finish_line(line)) });
        }
        let (used, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        line.extend_from_slice(&chunk[..used]);
        stream.consume(used);
        if line.len() as u64 > MAX_LINE {
            return Err(true);
        }
        if done {
            return Ok(Some(finish_line(line)));
        }
    }
}

fn finish_line(mut line: Vec<u8>) -> String {
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    String::from_utf8_lossy(&line).into_owned()
}

/// One request and its answer: another request after it, the connection's end, or a page taking it over.
fn serve_request<S: Read + Write + Timed>(stream: &mut BufReader<S>, handler: &dyn PageHandler, stats: &ServerStats) -> Served {
    match serve_one(stream, handler, stats, REQUEST_TIMEOUT, HEAD_TIMEOUT) {
        Ok(true) => Served::Again,
        Ok(false) => Served::Done,
        Err(upgrade) => Served::Upgrade(upgrade),
    }
}

/// serve_request, with an upgrade as the error so the early returns stay plain bools.
fn serve_one<S: Read + Write + Timed>(stream: &mut BufReader<S>, handler: &dyn PageHandler, stats: &ServerStats, quiet: Duration, head_timeout: Duration) -> Result<bool, Upgrade> {
    // A quiet kept-alive connection gets the usual timeout, the clock for the head starts with its first byte
    stream.get_mut().limit_reads(Some(Instant::now() + quiet));
    stream.get_mut().waiting(true);
    let first = stream.fill_buf().map(|chunk| !chunk.is_empty());
    stream.get_mut().waiting(false);
    if !matches!(first, Ok(true)) {
        return Ok(false);
    }
    let deadline = Instant::now() + head_timeout;
    let line = match read_line(stream, deadline) {
        Ok(Some(line)) if !line.is_empty() => line,
        Ok(Some(_)) => return Ok(false),
        Ok(None) | Err(false) => return Ok(false),
        Err(true) => return Ok(refuse(stream.get_mut(), 414, "Request-URI Too Long")),
    };
    let words: Vec<&str> = line.split_whitespace().collect();
    let [method, target, version] = words.as_slice() else {
        return Ok(refuse(stream.get_mut(), 400, "Bad request syntax"));
    };
    let Some((major, minor)) = version.strip_prefix("HTTP/").and_then(|v| v.split_once('.')).and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))) else {
        return Ok(refuse(stream.get_mut(), 400, "Bad request version"));
    };
    if major >= 2 {
        return Ok(refuse(stream.get_mut(), 505, "Invalid HTTP version"));
    }
    let mut headers = Vec::new();
    let mut lines = 0;
    loop {
        match read_line(stream, deadline) {
            Ok(Some(l)) if l.is_empty() => break,
            Ok(Some(l)) => {
                lines += 1;
                if lines > MAX_HEADERS {
                    return Ok(refuse(stream.get_mut(), 431, "Too many headers"));
                }
                if let Some((k, v)) = l.split_once(':') {
                    headers.push((k.trim().to_string(), v.trim().to_string()));
                }
            }
            Ok(None) | Err(false) => return Ok(false),
            Err(true) => return Ok(refuse(stream.get_mut(), 431, "Line too long")),
        }
    }
    stream.get_mut().limit_reads(None);
    let request = Request { method: method.to_string(), target: target.to_string(), headers };
    let connection = request.header("Connection").unwrap_or("").to_ascii_lowercase();
    // HTTP/1.1 stays open unless asked to close; older ones close unless asked to keep alive
    let keep = if (major, minor) >= (1, 1) { connection != "close" } else { connection == "keep-alive" };
    if !matches!(request.method.as_str(), "GET" | "HEAD") {
        let text = format!("Unsupported method ('{}')", request.method);
        return Ok(refuse(stream.get_mut(), 501, &text));
    }
    let head = request.method == "HEAD";
    if let Ok(Some(upgrade)) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler.upgrade(&request, stats))) {
        stream.get_mut().gave_code();
        return Err(upgrade);
    }
    let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler.handle(&request, stats)));
    Ok(match reply {
        Ok(reply) => {
            if reply.known {
                stream.get_mut().gave_code();
            }
            // An older client that asked to keep the connection waits to be told it is kept, and one that asked to close, to be told it will be
            let said = if !keep { Some("close") } else if (major, minor) < (1, 1) { Some("keep-alive") } else { None };
            if !reply.hold.is_zero() && !stream.get_mut().hold(reply.hold) {
                return Ok(false);
            }
            answer(stream.get_mut(), head, reply, said) && keep
        }
        Err(_) => {
            log::error!("A page handler failed");
            refuse(stream.get_mut(), 500, "Something went wrong")
        }
    })
}

/// An error that ends the connection (send_error); always false, so a caller can return it.
fn refuse(out: &mut impl Write, status: u16, text: &str) -> bool {
    answer(out, false, Reply::text(status, text), Some("close"));
    false
}

/// Writes an answer with the headers every page gets; false when the other end is gone. `connection` is what the answer says about the connection, if anything.
fn answer(out: &mut impl Write, head: bool, reply: Reply, connection: Option<&str>) -> bool {
    let mut text = format!(
        "HTTP/1.1 {} {}\r\nServer: Telescope\r\nDate: {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: {CONTENT_SECURITY_POLICY}\r\n",
        reply.status, reason(reply.status), http_date(unix_now()), reply.content_type, reply.body.len());
    if let Some(connection) = connection {
        text.push_str(&format!("Connection: {connection}\r\n"));
    }
    text.push_str("\r\n");
    let mut bytes = text.into_bytes();
    if !head {
        bytes.extend_from_slice(&reply.body);
    }
    out.write_all(&bytes).and_then(|_| out.flush()).is_ok()
}

#[cfg(test)]
#[path = "web_tests.rs"]
mod tests;
