//! What every request for an HTTP stream goes through, the first address as well as each part of a playlist: time limits, the login (Basic
//! or Digest) and redirects. Only http(s) addresses are asked, and the login only goes to the server it was typed for.

use super::camera::Connection;
use super::connection::Tcp;
use super::lookup::Lookup;
use base64::Engine;
use sha2::Digest as _;
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::media::FeedStopper;
use ureq::http::header::{ACCEPT, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, LOCATION, RANGE, USER_AGENT, WWW_AUTHENTICATE};
use ureq::http::{request, Request, Response};
use ureq::unversioned::transport::{Connector, RustlsConnector};
use ureq::AsSendBody;
use url::Url;

/// How long a connect or a wait for the next bytes may take before the camera counts as gone.
pub(super) const TIMEOUT: Duration = Duration::from_secs(6);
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
pub(super) struct Login {
    user: String,
    password: String,
    /// Where they were typed for.
    server: Url,
    /// None until the server asked for Digest: Basic is sent.
    digest: Mutex<Option<Digest>>,
}

/// A server's Digest challenge (RFC 7616), with how often it was answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Digest {
    pub(super) realm: String,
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
    pub(super) fn asked(header: &str) -> Option<Digest> {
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
    pub(super) fn answer(&mut self, user: &str, password: &str, uri: &str, cnonce: &str) -> Option<String> {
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

pub(super) fn percent_decode(text: &str) -> String {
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
    pub(super) fn header(&self, url: &Url) -> Option<String> {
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

/// A camera with the camera API: every request of its client has its key, and nothing it says leads to another device.
struct OnlyCamera {
    origin: Url,
    key: Mutex<String>,
}

impl OnlyCamera {
    /// Any port of it, since a small board often has its video on another one. HTTPS doesn't go back to HTTP.
    fn has(&self, url: &Url) -> bool {
        stays_at(&self.origin, url)
    }
}

/// Whether an address is on the same host as another, on any port and not less secure.
fn stays_at(from: &Url, to: &Url) -> bool {
    from.host() == to.host() && (from.scheme() == to.scheme() || to.scheme() == "https")
}

/// What a camera answered on its API.
pub(super) struct CameraAnswer {
    pub status: u16,
    /// It asks for a user name and password, so it's a web page or a camera of another kind.
    pub wants_login: bool,
    pub body: Vec<u8>,
}

/// The connections and login of one stream.
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    pub(super) login: Arc<Option<Login>>,
    camera: Option<Arc<OnlyCamera>>,
    /// While a page's video is looked for: the only host asked, and how long it has to answer.
    looking: Option<(Url, Duration)>,
    /// The camera's controls, there for as long as its video is read.
    _controls: Option<Arc<Connection>>,
    stopped: Arc<AtomicBool>,
    /// What went wrong last, for the card: FFmpeg, which reads what comes through here, can't say.
    last_error: Arc<Mutex<Option<HttpError>>>,
}

impl Client {
    /// For an address as typed, which comes back without its login.
    pub fn new(url: &str) -> Result<(Client, Url), HttpError> {
        Client::with(url, Lookup::default())
    }

    pub(super) fn with(url: &str, lookup: Lookup) -> Result<(Client, Url), HttpError> {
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
        let agent = ureq::Agent::with_parts(config, Tcp.chain(RustlsConnector::default()), lookup);
        Ok((Client { agent, login: Arc::new(login), camera: None, looking: None, _controls: None, stopped: Arc::default(), last_error: Arc::default() }, url))
    }

    /// The same stream's client for the camera API at `origin`, on which a login typed for a stream isn't sent.
    pub(super) fn for_camera(&self, origin: &Url) -> Client {
        Client { login: Arc::default(), camera: Some(Arc::new(OnlyCamera { origin: origin.clone(), key: Mutex::default() })), ..self.clone() }
    }

    /// Whether requests to this address are allowed: any for a stream, only the camera's own for a camera.
    pub(super) fn reaches(&self, url: &Url) -> bool {
        self.camera.as_ref().is_none_or(|camera| camera.has(url)) && self.looking.as_ref().is_none_or(|(page, _)| stays_at(page, url))
    }

    /// The same client for looking around at `page`'s host. Another host is never asked, not by a redirect either, and an answer has `patience`.
    pub(super) fn looking_at(&self, page: &Url, patience: Duration) -> Client {
        Client { looking: Some((page.clone(), patience)), ..self.clone() }
    }

    /// The address with the login typed for its server, as it is saved.
    pub(super) fn with_login(&self, url: &Url, typed: &str) -> String {
        let login = self.login.as_ref().as_ref().filter(|login| same_server(&login.server, url)).and_then(|_| Url::parse(typed).ok());
        let mut url = url.clone();
        if let Some(typed) = login {
            let _ = url.set_username(typed.username());
            let _ = url.set_password(typed.password());
        }
        url.into()
    }

    /// The key the camera's requests have from now on, "" for none.
    pub(super) fn use_key(&self, key: &str) {
        if let Some(camera) = &self.camera {
            *camera.key.lock().unwrap_or_else(|e| e.into_inner()) = key.into();
        }
    }

    pub(super) fn holding(self, controls: Connection) -> Client {
        Client { _controls: Some(Arc::new(controls)), ..self }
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

    /// Sends one request. `within` is how long it may take up to the last byte of its answer.
    fn send(&self, request: request::Builder, url: &Url, body: impl AsSendBody, within: Option<Duration>) -> Result<Response<ureq::Body>, HttpError> {
        if self.stopped() {
            return Err(HttpError::Stopped);
        }
        let auth = match &self.camera {
            _ if !self.reaches(url) => return Err(HttpError::Unreachable("the camera leads to an address that isn't its own".into())),
            Some(camera) => Some(camera.key.lock().unwrap_or_else(|e| e.into_inner()).clone()).filter(|key| !key.is_empty()).map(|key| format!("Bearer {key}")),
            None => self.login.as_ref().as_ref().and_then(|login| login.header(url)),
        };
        let mut request = request.uri(url.as_str()).header(USER_AGENT, "Telescope");
        if let Some(auth) = auth {
            request = request.header(AUTHORIZATION, auth);
        }
        let request = request.body(body).map_err(|_| HttpError::Unreachable("the address makes no sense".into()))?;
        let patience = self.looking.as_ref().map_or(TIMEOUT, |(_, patience)| *patience);
        let request = self.agent.configure_request(request).timeout_global(within)
            .timeout_connect(Some(patience)).timeout_recv_response(Some(patience)).timeout_per_read(Some(patience)).build();
        self.agent.run(request).map_err(|e| {
            let text = match e {
                // Has the address in it, which may hold a token
                ureq::Error::BadUri(_) => "the address makes no sense".into(),
                ureq::Error::Other(why) => why.to_string(),
                e => e.to_string(),
            };
            if text.to_ascii_lowercase().contains("certificate") { HttpError::Certificate } else { HttpError::Unreachable(text) }
        })
    }

    /// Asks a camera how it is, or for `changes`. No more than `most` bytes of its answer are read.
    pub(super) fn ask_camera(&self, api: &Url, changes: Option<String>, within: Duration, most: u64) -> Result<CameraAnswer, HttpError> {
        let answer = match changes {
            None => self.send(Request::builder(), api, (), Some(within)),
            Some(changes) => self.send(Request::builder().method("POST").header(CONTENT_TYPE, "application/json"), api, changes, Some(within)),
        };
        // Not noted as the last error, which is the video's
        let ended = |e| if self.stopped() { HttpError::Stopped } else { e };
        let answer = answer.map_err(ended)?;
        let status = answer.status().as_u16();
        let mut asked = answer.headers().get_all(WWW_AUTHENTICATE).iter().filter_map(|v| v.to_str().ok()).map(str::to_ascii_lowercase);
        let wants_login = asked.any(|how| !how.contains("bearer") && (how.contains("basic") || how.contains("digest")));
        let mut body = Vec::new();
        answer.into_body().into_reader().take(most + 1).read_to_end(&mut body).map_err(|e| ended(HttpError::Unreachable(e.to_string())))?;
        // Cut short it's no JSON either
        body.truncate(most as usize);
        Ok(CameraAnswer { status, wants_login, body })
    }

    fn ask(&self, url: &Url, range: Option<(u64, u64)>) -> Result<Answer, HttpError> {
        let mut url = url.clone();
        let (mut redirects, mut challenged) = (0, false);
        loop {
            let mut request = Request::builder().header(ACCEPT, "multipart/x-mixed-replace, image/jpeg, */*");
            if let Some((from, length)) = range {
                request = request.header(RANGE, format!("bytes={from}-{}", from.saturating_add(length).saturating_sub(1)));
            }
            let answer = self.send(request, &url, (), None)?;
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

/// Ends the requests of a client, one the server holds included. Only a lookup goes on until its time limit.
pub struct Stop(Arc<AtomicBool>, ureq::Agent);

impl FeedStopper for Stop {
    fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
        self.1.clone().shutdown();
    }
}
