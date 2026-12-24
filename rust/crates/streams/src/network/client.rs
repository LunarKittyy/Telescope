//! What every request for an HTTP stream goes through, the first address as well as each part of a playlist: time limits, the login (Basic
//! or Digest) and redirects. Only http(s) addresses are asked, and the login only goes to the server it was typed for.

use super::lookup::Lookup;
use base64::Engine;
use sha2::Digest as _;
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::media::FeedStopper;
use ureq::http::header::{ACCEPT, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, LOCATION, RANGE, USER_AGENT, WWW_AUTHENTICATE};
use ureq::unversioned::transport::DefaultConnector;
use url::Url;

/// How long a connect or a wait for the next bytes may take before the camera counts as gone.
const TIMEOUT: Duration = Duration::from_secs(6);
const MAX_REDIRECTS: u32 = 5;

/// Why an HTTP address didn't give video.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpError {
    Stopped,
    /// 401 or 403: the user name or password is wrong or missing.
    Unauthorized,
    /// 404 or 410: nothing at that path.
    NotFound,
    /// Another status.
    Status(u16),
    /// Video in a container Telescope doesn't read; its name.
    Unread(&'static str),
    /// A web page and not a stream.
    WebPage,
    /// A file or playlist with an end.
    Recording,
    /// A playlist whose parts are encrypted.
    Encrypted,
    /// Every quality of the playlist is in this video format.
    Codec(String),
    /// A stream with only sound.
    NoVideo,
    /// An answer that is no video Telescope knows; its Content-Type, "" without one.
    NotVideo(String),
    /// The camera's certificate isn't trusted.
    Certificate,
    /// Couldn't connect or the answer broke off (English, for the log).
    Unreachable(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Stopped => write!(f, "stopped"),
            HttpError::Unauthorized => write!(f, "HTTP 401, the user name or password is wrong"),
            HttpError::NotFound => write!(f, "HTTP 404, nothing at that path"),
            HttpError::Status(code) => write!(f, "HTTP {code}"),
            HttpError::Unread(what) => write!(f, "{what} isn't read over HTTP"),
            HttpError::WebPage => write!(f, "the answer is a web page"),
            HttpError::Recording => write!(f, "a recording, or a live stream that has ended"),
            HttpError::Encrypted => write!(f, "the playlist's parts are encrypted"),
            HttpError::Codec(codec) => write!(f, "unsupported video ({codec})"),
            HttpError::NoVideo => write!(f, "the stream has no video"),
            HttpError::NotVideo(kind) if kind.is_empty() => write!(f, "the answer isn't video and has no type"),
            HttpError::NotVideo(kind) => write!(f, "the answer isn't video ({kind})"),
            HttpError::Certificate => write!(f, "the certificate isn't trusted"),
            HttpError::Unreachable(why) => write!(f, "{why}"),
        }
    }
}

impl From<HttpError> for std::io::Error {
    fn from(e: HttpError) -> Self {
        std::io::Error::other(e.to_string())
    }
}

/// The user name and password of an address, and what the server last asked for them with.
struct Login {
    user: String,
    password: String,
    /// Where they were typed for.
    server: Url,
    /// None until the server asked for Digest: Basic is sent.
    digest: Mutex<Option<Digest>>,
}

/// A server's Digest challenge (RFC 7616), with how often it was answered.
#[derive(Clone, Debug, Default, PartialEq)]
struct Digest {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    /// The name as the server wrote it; None is MD5.
    algorithm: Option<String>,
    /// It takes qop=auth. Without it the old answer of RFC 2069 is sent.
    qop: bool,
    count: u32,
}

/// Splits `a=b, c="d, e"` into its names and values.
fn params(text: &str) -> Vec<(String, String)> {
    let (mut out, mut rest) = (Vec::new(), text);
    while let Some((name, after)) = rest.split_once('=') {
        let after = after.trim_start();
        let (value, tail) = match after.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => after.split_at(after.find(',').unwrap_or(after.len())),
        };
        out.push((name.trim_matches([' ', ',', '\t']).to_ascii_lowercase(), value.trim().to_string()));
        rest = tail;
    }
    out
}

impl Digest {
    /// The challenge in a WWW-Authenticate header, if it's one that can be answered.
    fn asked(header: &str) -> Option<Digest> {
        let at = header.to_ascii_lowercase().find("digest ")?;
        let mut digest = Digest::default();
        let mut only_other_qop = false;
        for (name, value) in params(&header[at + 7..]) {
            match name.as_str() {
                "realm" => digest.realm = value,
                "nonce" => digest.nonce = value,
                "opaque" => digest.opaque = Some(value),
                "algorithm" => digest.algorithm = Some(value),
                "qop" => {
                    digest.qop = value.split(',').any(|q| q.trim().eq_ignore_ascii_case("auth"));
                    only_other_qop = !digest.qop;
                }
                // Another scheme's challenge follows in the same header
                _ if name.contains(' ') => break,
                _ => {}
            }
        }
        (!digest.nonce.is_empty() && !only_other_qop && digest.hash("").is_some()).then_some(digest)
    }

    /// None for an algorithm that isn't known.
    fn hash(&self, text: &str) -> Option<String> {
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect();
        match self.algorithm.as_deref().unwrap_or("MD5").to_ascii_uppercase().as_str() {
            "MD5" | "MD5-SESS" => Some(hex(&md5::Md5::digest(text))),
            "SHA-256" | "SHA-256-SESS" => Some(hex(&sha2::Sha256::digest(text))),
            _ => None,
        }
    }

    /// The Authorization header for a GET of `uri`.
    fn answer(&mut self, user: &str, password: &str, uri: &str, cnonce: &str) -> Option<String> {
        self.count += 1;
        let Digest { realm, nonce, .. } = &*self;
        let mut secret = self.hash(&format!("{user}:{realm}:{password}"))?;
        if self.algorithm.as_deref().is_some_and(|a| a.to_ascii_uppercase().ends_with("-SESS")) {
            secret = self.hash(&format!("{secret}:{nonce}:{cnonce}"))?;
        }
        let asked = self.hash(&format!("GET:{uri}"))?;
        let count = format!("{:08x}", self.count);
        let response = if self.qop { self.hash(&format!("{secret}:{nonce}:{count}:{cnonce}:auth:{asked}")) } else { self.hash(&format!("{secret}:{nonce}:{asked}")) }?;
        let user = user.replace('\\', "\\\\").replace('"', "\\\"");
        let mut header = format!("Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", response=\"{response}\"");
        if let Some(algorithm) = &self.algorithm {
            header += &format!(", algorithm={algorithm}");
        }
        if self.qop {
            header += &format!(", qop=auth, nc={count}, cnonce=\"{cnonce}\"");
        }
        if let Some(opaque) = &self.opaque {
            header += &format!(", opaque=\"{opaque}\"");
        }
        Some(header)
    }
}

/// A cnonce no two requests share.
fn cnonce() -> String {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("{:016x}{:x}", now.as_nanos() as u64, LAST.fetch_add(1, Ordering::Relaxed))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (bytes[i], bytes.get(i + 1).copied().and_then(hex), bytes.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (b, ..) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Login {
    /// The address without its user name and password, and those by themselves.
    fn split(url: &Url) -> (Url, Option<Login>) {
        let mut bare = url.clone();
        if url.username().is_empty() && url.password().is_none() {
            return (bare, None);
        }
        let _ = bare.set_username("");
        let _ = bare.set_password(None);
        let login = Login { user: percent_decode(url.username()), password: percent_decode(url.password().unwrap_or("")), server: bare.clone(), digest: Mutex::default() };
        (bare, Some(login))
    }

    fn digest(&self) -> MutexGuard<'_, Option<Digest>> {
        self.digest.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The Authorization header for this address, None for another server's.
    fn header(&self, url: &Url) -> Option<String> {
        if !same_server(&self.server, url) {
            return None;
        }
        match &mut *self.digest() {
            Some(digest) => digest.answer(&self.user, &self.password, &path_and_query(url), &cnonce()),
            None => Some(format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", self.user, self.password)))),
        }
    }
}

fn path_and_query(url: &Url) -> String {
    url.query().map_or_else(|| url.path().to_string(), |query| format!("{}?{query}", url.path()))
}

/// Whether the login typed for `from` may go to `to`: the same scheme, host and port, or the same host moving up to https.
pub(super) fn same_server(from: &Url, to: &Url) -> bool {
    from.host() == to.host()
        && match (from.scheme(), to.scheme()) {
            ("http", "https") => true,
            (a, b) => a == b && from.port_or_known_default() == to.port_or_known_default(),
        }
}

/// An address as another one or a playlist names it. Nothing but http(s) is followed: not a file, not another protocol.
pub(super) fn join(base: &Url, reference: &str) -> Result<Url, HttpError> {
    let mut url = base.join(reference.trim()).map_err(|_| HttpError::Unreachable("an address in the answer makes no sense".into()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(HttpError::Unreachable("the answer leads to an address that isn't http or https".into()));
    }
    // A login the server writes into an address is its own business and not sent
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_fragment(None);
    Ok(url)
}

/// A server's answer, its body still to be read.
pub struct Answer {
    /// Where the answer came from, after redirects.
    pub url: Url,
    pub content_type: String,
    /// It's a file: it has a length and the marks a web server gives its files.
    pub is_file: bool,
    pub partial: bool,
    pub body: Body,
}

/// An answer's body, no longer read after a Stop or once `by` has passed. The time limits of each read see neither while bytes trickle in.
pub struct Body {
    /// Bytes looked at already and put back.
    head: Cursor<Vec<u8>>,
    body: Box<dyn Read + Send + Sync>,
    stopped: Arc<AtomicBool>,
    pub by: Option<Instant>,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.by.is_some_and(|by| Instant::now() > by) {
            return Err(std::io::Error::other("a picture took too long to arrive"));
        }
        let read = match self.head.read(buf) {
            Ok(0) if !self.stopped.load(Ordering::SeqCst) => self.body.read(buf),
            read => read,
        };
        // A connection cut by a Stop can look like the end of the answer
        if self.stopped.load(Ordering::SeqCst) { Err(HttpError::Stopped.into()) } else { read }
    }
}

impl Body {
    /// Has the next reads give these bytes first.
    pub fn put_back(&mut self, head: Vec<u8>) {
        self.head = Cursor::new(head);
    }
}

/// The connections and login of one stream.
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    login: Arc<Option<Login>>,
    stopped: Arc<AtomicBool>,
    /// What went wrong last, for the card: FFmpeg, which reads what comes through here, can't say.
    last_error: Arc<Mutex<Option<HttpError>>>,
}

impl Client {
    /// For an address as typed, which comes back without its login.
    pub fn new(url: &str) -> Result<(Client, Url), HttpError> {
        Client::with(url, Lookup::default())
    }

    fn with(url: &str, lookup: Lookup) -> Result<(Client, Url), HttpError> {
        let url = Url::parse(url).map_err(|_| HttpError::Unreachable("the address makes no sense".into()))?;
        let (url, login) = Login::split(&url);
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            // Followed in get(), which knows where the login may go
            .max_redirects(0)
            .timeout_resolve(Some(TIMEOUT))
            .timeout_connect(Some(TIMEOUT))
            .timeout_send_request(Some(TIMEOUT))
            .timeout_recv_response(Some(TIMEOUT))
            .timeout_per_read(Some(TIMEOUT))
            .build();
        let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), lookup);
        Ok((Client { agent, login: Arc::new(login), stopped: Arc::default(), last_error: Arc::default() }, url))
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    pub fn stopper(&self) -> Stop {
        Stop(self.stopped.clone(), self.agent.clone())
    }

    /// Waits this long, or until a Stop, which is an error.
    pub fn wait(&self, time: Duration) -> Result<(), HttpError> {
        let until = Instant::now() + time;
        while !self.stopped() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
        Err(HttpError::Stopped)
    }

    pub fn last_error(&self) -> Option<HttpError> {
        self.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Notes the error and hands it on.
    pub fn failed(&self, error: HttpError) -> HttpError {
        let error = if self.stopped() { HttpError::Stopped } else { error };
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(error.clone());
        error
    }

    /// Asks for an address, following redirects and logging in. `range` is the first byte and how many.
    pub fn get(&self, url: &Url, range: Option<(u64, u64)>) -> Result<Answer, HttpError> {
        self.ask(url, range).map_err(|e| self.failed(e))
    }

    fn ask(&self, url: &Url, range: Option<(u64, u64)>) -> Result<Answer, HttpError> {
        let mut url = url.clone();
        let (mut redirects, mut challenged) = (0, false);
        loop {
            if self.stopped() {
                return Err(HttpError::Stopped);
            }
            let mut request = self.agent.get(url.as_str()).header(USER_AGENT, "Telescope").header(ACCEPT, "multipart/x-mixed-replace, image/jpeg, */*");
            if let Some(auth) = self.login.as_ref().as_ref().and_then(|login| login.header(&url)) {
                request = request.header(AUTHORIZATION, auth);
            }
            if let Some((from, length)) = range {
                request = request.header(RANGE, format!("bytes={from}-{}", from.saturating_add(length).saturating_sub(1)));
            }
            let answer = request.call().map_err(|e| {
                let text = match e {
                    // Has the address in it, which may hold a token
                    ureq::Error::BadUri(_) => "the address makes no sense".into(),
                    ureq::Error::Other(why) => why.to_string(),
                    e => e.to_string(),
                };
                if text.to_ascii_lowercase().contains("certificate") { HttpError::Certificate } else { HttpError::Unreachable(text) }
            })?;
            let header = |name| answer.headers().get(name).and_then(|v| v.to_str().ok());
            let status = answer.status().as_u16();
            match status {
                200..=299 => {
                    let is_file = header(CONTENT_LENGTH).is_some() && ["accept-ranges", "last-modified", "etag"].iter().any(|name| answer.headers().contains_key(*name));
                    let content_type = header(CONTENT_TYPE).unwrap_or("").to_string();
                    let body = Body { head: Cursor::default(), body: Box::new(answer.into_body().into_reader()), stopped: self.stopped.clone(), by: None };
                    return Ok(Answer { url, content_type, is_file, partial: status == 206, body });
                }
                301 | 302 | 303 | 307 | 308 => {
                    redirects += 1;
                    if redirects > MAX_REDIRECTS {
                        return Err(HttpError::Unreachable("too many redirects".into()));
                    }
                    url = join(&url, header(LOCATION).unwrap_or(""))?;
                    challenged = false;
                }
                401 => {
                    let login = self.login.as_ref().as_ref().filter(|login| !challenged && same_server(&login.server, &url)).ok_or(HttpError::Unauthorized)?;
                    let asked = answer.headers().get_all(WWW_AUTHENTICATE).iter().filter_map(|v| v.to_str().ok()).find_map(Digest::asked);
                    *login.digest() = Some(asked.ok_or(HttpError::Unauthorized)?);
                    challenged = true;
                }
                403 => return Err(HttpError::Unauthorized),
                404 | 410 => return Err(HttpError::NotFound),
                code => return Err(HttpError::Status(code)),
            }
        }
    }
}

/// Ends the requests of a client, one the server holds included. Only a lookup or a connect goes on until its time limit.
pub struct Stop(Arc<AtomicBool>, ureq::Agent);

impl FeedStopper for Stop {
    fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
        self.1.clone().shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_digest_login_is_answered_as_the_standard_shows() {
        // The examples of RFC 7616 (3.9.1) and RFC 2069's shape, which old cameras still ask for
        let asked = |algorithm: &str| Digest::asked(&format!("Digest realm=\"http-auth@example.org\", qop=\"auth, auth-int\", algorithm={algorithm}, nonce=\"7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v\", opaque=\"FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS\"")).unwrap();
        for (algorithm, response) in [("MD5", "8ca523f5e9506fed4657c9700eebdbec"), ("SHA-256", "753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1")] {
            let header = asked(algorithm).answer("Mufasa", "Circle of Life", "/dir/index.html", "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ").unwrap();
            assert!(header.contains(&format!("response=\"{response}\"")) && header.contains("nc=00000001"), "{header}");
        }
        let mut old = Digest::asked("Digest realm=\"cam\", nonce=\"abc\"").unwrap();
        let header = old.answer("u", "p", "/", "x").unwrap();
        assert!(!header.contains("qop") && !header.contains("cnonce"), "{header}");
        // Basic and Digest in one header, and one that can't be answered
        assert_eq!(Digest::asked("Basic realm=\"a\", Digest realm=\"b\", nonce=\"c\"").unwrap().realm, "b");
        assert_eq!(Digest::asked("Digest realm=\"b\", nonce=\"c\", Basic realm=\"a\"").unwrap().realm, "b");
        for refused in ["Digest realm=\"b\"", "Digest nonce=\"c\", qop=\"auth-int\"", "Digest nonce=\"c\", algorithm=SHA-512-256", "Basic realm=\"digest\""] {
            assert_eq!(Digest::asked(refused), None, "{refused}");
        }
    }

    #[test]
    fn the_login_goes_to_its_own_server_only_and_out_of_the_address() {
        let (client, url) = Client::new("https://admin:s3%3Acret@10.0.0.5:8443/video?x=1").unwrap();
        assert_eq!(url.as_str(), "https://10.0.0.5:8443/video?x=1");
        let login = client.login.as_ref().as_ref().unwrap();
        // admin:s3:cret
        assert_eq!(login.header(&url).as_deref(), Some("Basic YWRtaW46czM6Y3JldA=="));
        assert_eq!(login.header(&Url::parse("https://10.0.0.6:8443/video").unwrap()), None);
        assert!(Client::new("http://10.0.0.5/video").unwrap().0.login.is_none());
        let same = |from: &str, to: &str| same_server(&Url::parse(from).unwrap(), &Url::parse(to).unwrap());
        assert!(same("http://cam/video", "https://cam/video") && same("http://CAM:80/", "http://cam/x"));
        assert!(!same("https://cam/video", "http://cam/video") && !same("https://cam/", "https://cam:8443/"));
        assert!(!same("http://cam/", "https://other/"));
    }

    #[test]
    fn a_public_server_cant_send_requests_into_the_home_network() {
        let (port, seen) = super::super::http_tests::serve(|_| b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi".to_vec());
        let lookup = Lookup { from_home: std::sync::OnceLock::from(false), ..Lookup::default() };
        let (client, _) = Client::with("http://example.com/live.m3u8", lookup).unwrap();
        for host in ["127.0.0.1", "localhost", "[::ffff:127.0.0.1]", "2130706433"] {
            let error = client.get(&Url::parse(&format!("http://{host}:{port}/")).unwrap(), None).err().unwrap();
            assert!(error.to_string().contains("home network"), "{host}: {error}");
        }
        assert!(seen.lock().unwrap().is_empty());
        let (client, url) = Client::new(&format!("http://localhost:{port}/")).unwrap();
        assert!(client.get(&url, None).is_ok() && client.get(&Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(), None).is_ok());
    }

    #[test]
    fn an_answer_only_leads_to_http_addresses() {
        let base = Url::parse("http://cam/live/index.m3u8?token=1").unwrap();
        for (reference, want) in [("a.ts?n=1", "http://cam/live/a.ts?n=1"), ("/x/b.ts", "http://cam/x/b.ts"), ("//other/c.ts", "http://other/c.ts"), ("https://u:p@other/d.ts#x", "https://other/d.ts")] {
            assert_eq!(join(&base, reference).unwrap().as_str(), want);
        }
        for refused in ["file:///etc/passwd", "concat:a|b", "data:video/mp2t;base64,AAAA", "rtsp://cam/x", "ftp://cam/x", "crypto+http://cam/x"] {
            assert!(join(&base, refused).is_err(), "{refused}");
        }
    }
}
