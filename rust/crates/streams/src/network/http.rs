//! MJPEG over HTTP: the video of IP Webcam style apps, ESP32 camera boards, OctoPrint and older IP cameras. The camera answers a GET
//! with a multipart/x-mixed-replace stream of JPEGs, or with one JPEG per request (a snapshot address), which is polled.
//! Reconnecting with a growing pause is the stream worker's job when a feed ends.

use super::multipart::{boundary_of, Multipart, PartError, MAX_PART};
use base64::Engine;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use telescope_core::frame_rate::{FrameRate, SharedRate};
use telescope_core::media::{FeedEnd, FeedStopper, OpenStop, Packet, VideoFeed};
use ureq::http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT, WWW_AUTHENTICATE};
use ureq::http::Uri;
use ureq::ResponseExt;

/// How long a connect or a wait for the next bytes may take before the camera counts as gone.
const TIMEOUT: Duration = Duration::from_secs(6);
/// A snapshot address is asked again this often (5 pictures a second).
const SNAPSHOT_EVERY: Duration = Duration::from_millis(200);
/// Failed snapshot requests in a row that end the feed.
const SNAPSHOT_FAILS: u32 = 3;
/// Parts in a row that aren't JPEG before the stream counts as not MJPEG at all.
const MAX_NOT_JPEG: u32 = 20;
const MAX_REDIRECTS: u32 = 3;
/// The most one picture may take to arrive.
const PICTURE_TIME: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 20 });

/// Why an HTTP address didn't give video.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpError {
    Stopped,
    /// 401 or 403: the user name or password is wrong or missing.
    Unauthorized,
    /// 401 from a camera that only takes Digest logins, which aren't sent.
    DigestOnly,
    /// 404 or 410: nothing at that path.
    NotFound,
    /// Another status.
    Status(u16),
    /// A 2xx answer that isn't MJPEG; its Content-Type.
    NotMjpeg(String),
    /// A 2xx answer said to be a JPEG that isn't one.
    NotJpeg,
    /// A 2xx answer with no Content-Type.
    NoType,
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
            HttpError::DigestOnly => write!(f, "HTTP 401, the camera only takes a Digest login"),
            HttpError::NotFound => write!(f, "HTTP 404, nothing at that path"),
            HttpError::Status(code) => write!(f, "HTTP {code}"),
            HttpError::NotMjpeg(kind) => write!(f, "the answer is {kind}, not MJPEG"),
            HttpError::NotJpeg => write!(f, "the picture isn't a JPEG"),
            HttpError::NoType => write!(f, "the answer has no type, not MJPEG"),
            HttpError::Certificate => write!(f, "the certificate isn't trusted"),
            HttpError::Unreachable(why) => write!(f, "{why}"),
        }
    }
}

/// The address with no user name or password in it, plus the Authorization header they make (Basic).
pub fn split_credentials(url: &str) -> (String, Option<String>) {
    let Some((scheme, rest)) = url.split_once("://") else { return (url.to_string(), None) };
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let Some((userinfo, host)) = rest[..end].rsplit_once('@') else { return (url.to_string(), None) };
    let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
    let login = format!("{}:{}", percent_decode(user), percent_decode(password));
    let header = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(login));
    (format!("{scheme}://{host}{}", &rest[end..]), Some(header))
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

/// A Content-Type as the log and the card may show it: its type alone, short and plain.
fn shown_type(content_type: &str) -> String {
    content_type.split(';').next().unwrap_or("").trim().chars().filter(|c| c.is_ascii_graphic()).take(40).collect()
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .proxy(None)
        .max_redirects(MAX_REDIRECTS)
        .timeout_resolve(Some(TIMEOUT))
        .timeout_connect(Some(TIMEOUT))
        .timeout_send_request(Some(TIMEOUT))
        .timeout_recv_response(Some(TIMEOUT))
        .timeout_per_read(Some(TIMEOUT))
        .build()
        .into()
}

/// An answer's body, no longer read after a Stop or once a picture is overdue. TIMEOUT sees neither while bytes trickle in.
struct Watched<R> {
    body: R,
    stop: Arc<AtomicBool>,
    /// When the picture being read is overdue.
    by: Instant,
}

impl<R: Read> Watched<R> {
    fn new(body: R, stop: Arc<AtomicBool>) -> Self {
        Watched { body, stop, by: Instant::now() + PICTURE_TIME }
    }
}

impl<R: Read> Read for Watched<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("stopped"));
        }
        if Instant::now() > self.by {
            return Err(std::io::Error::other("a picture took too long to arrive"));
        }
        self.body.read(buf)
    }
}

struct Stop(Arc<AtomicBool>);

impl FeedStopper for Stop {
    fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Whether the login typed for `from` may go to `to`: the same scheme, host and port, or the same host moving up to https.
pub(super) fn same_server(from: &Uri, to: &Uri) -> bool {
    let port = |uri: &Uri| uri.port_u16().unwrap_or(if uri.scheme_str() == Some("https") { 443 } else { 80 });
    from.host().zip(to.host()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        && match (from.scheme_str(), to.scheme_str()) {
            (Some("http"), Some("https")) => true,
            (a, b) => a == b && port(from) == port(to),
        }
}

fn request(agent: &ureq::Agent, url: &str, auth: Option<&str>) -> Result<ureq::http::Response<ureq::Body>, HttpError> {
    let mut request = agent.get(url).header(USER_AGENT, "Telescope").header(ACCEPT, "multipart/x-mixed-replace, image/jpeg, */*");
    if let Some(auth) = auth {
        request = request.header(AUTHORIZATION, auth);
    }
    request.call().map_err(|e| {
        let text = e.to_string();
        if text.to_ascii_lowercase().contains("certificate") { HttpError::Certificate } else { HttpError::Unreachable(text) }
    })
}

/// Whether the camera asks for a Digest login and offers no Basic one.
fn only_digest(answer: &ureq::http::Response<ureq::Body>) -> bool {
    let offers = |scheme: &str| {
        let asked = answer.headers().get_all(WWW_AUTHENTICATE).iter().filter_map(|v| v.to_str().ok());
        asked.flat_map(|v| v.split(',')).any(|part| part.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case(scheme)))
    };
    offers("Digest") && !offers("Basic")
}

fn get(agent: &ureq::Agent, url: &str, auth: Option<&str>) -> Result<ureq::http::Response<ureq::Body>, HttpError> {
    let mut answer = request(agent, url, auth)?;
    // ureq leaves the login behind at a redirect. It's sent again here, and only to the same server
    if let (Some(auth), Ok(mut asked)) = (auth, url.parse::<Uri>()) {
        for _ in 0..MAX_REDIRECTS {
            let moved = answer.get_uri().clone();
            if answer.status().as_u16() != 401 || moved == asked || !same_server(&asked, &moved) {
                break;
            }
            answer = request(agent, &moved.to_string(), Some(auth))?;
            asked = moved;
        }
    }
    match answer.status().as_u16() {
        200..=299 => Ok(answer),
        401 if only_digest(&answer) => Err(HttpError::DigestOnly),
        401 | 403 => Err(HttpError::Unauthorized),
        404 | 410 => Err(HttpError::NotFound),
        code => Err(HttpError::Status(code)),
    }
}

fn content_type(answer: &ureq::http::Response<ureq::Body>) -> String {
    answer.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

fn is_jpeg(data: &[u8]) -> bool {
    data.starts_with(&[0xff, 0xd8])
}

fn packet(data: Vec<u8>) -> Packet {
    Packet { data, time_ns: telescope_core::time::monotonic_ns() }
}

/// Opens the address and answers with the feed its Content-Type calls for. `url` has no user name or password (see split_credentials).
pub fn open(url: &str, auth: Option<String>, open: &OpenStop) -> Result<Box<dyn VideoFeed>, HttpError> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    open.watch(move || flag.store(true, Ordering::SeqCst));
    let agent = agent();
    let answer = get(&agent, url, auth.as_deref());
    if open.stopped() || stop.load(Ordering::SeqCst) {
        return Err(HttpError::Stopped);
    }
    let answer = answer?;
    let kind = content_type(&answer);
    match boundary_of(&kind) {
        Ok(boundary) => {
            let body = Watched::new(answer.into_body().into_reader(), stop.clone());
            Ok(Box::new(StreamFeed { parts: Multipart::new(body, boundary), stop, not_jpeg: 0, rate: FrameRate::default() }))
        }
        Err(()) if kind.trim_start().to_ascii_lowercase().starts_with("image/jp") => {
            let first = read_picture(Watched::new(answer.into_body().into_reader(), stop.clone()));
            let first = first.map_err(|e| if stop.load(Ordering::SeqCst) { HttpError::Stopped } else { e })?;
            let mut rate = FrameRate::default();
            // Asked at this rate, so the stream needn't wait to measure it
            rate.stated(1.0 / SNAPSHOT_EVERY.as_secs_f64());
            Ok(Box::new(SnapshotFeed { agent, url: url.to_string(), auth, first: Some(first), last: Instant::now(), stop, fails: 0, rate }))
        }
        Err(()) => Err(Some(shown_type(&kind)).filter(|shown| !shown.is_empty()).map_or(HttpError::NoType, HttpError::NotMjpeg)),
    }
}

/// One whole JPEG off a snapshot answer, refused past the size cap.
fn read_picture(body: impl Read) -> Result<Vec<u8>, HttpError> {
    let mut data = Vec::new();
    body.take(MAX_PART as u64 + 1).read_to_end(&mut data).map_err(|e| HttpError::Unreachable(e.to_string()))?;
    if data.len() > MAX_PART {
        return Err(HttpError::Unreachable("a picture is larger than Telescope takes".into()));
    }
    if !is_jpeg(&data) {
        return Err(HttpError::NotJpeg);
    }
    Ok(data)
}

struct StreamFeed<R> {
    parts: Multipart<Watched<R>>,
    stop: Arc<AtomicBool>,
    /// Parts in a row that didn't start like a JPEG.
    not_jpeg: u32,
    /// The camera states no rate, so it's what the pictures' times show.
    rate: FrameRate,
}

impl<R: Read + Send> VideoFeed for StreamFeed<R> {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        loop {
            let ended = |stop: &AtomicBool, otherwise: FeedEnd| if stop.load(Ordering::SeqCst) { FeedEnd::Stopped } else { otherwise };
            self.parts.source_mut().by = Instant::now() + PICTURE_TIME;
            match self.parts.next_part() {
                Ok(Some(part)) if is_jpeg(&part) => {
                    self.not_jpeg = 0;
                    let packet = packet(part);
                    self.rate.frame(packet.time_ns);
                    return Ok(packet);
                }
                Ok(Some(_)) => {
                    self.not_jpeg += 1;
                    if self.not_jpeg >= MAX_NOT_JPEG {
                        return Err(FeedEnd::Error("the stream's parts aren't JPEG".into()));
                    }
                }
                Ok(None) => return Err(ended(&self.stop, FeedEnd::Closed)),
                Err(PartError::Io(e)) => return Err(ended(&self.stop, FeedEnd::Error(e.to_string()))),
                Err(PartError::Bad(why)) => return Err(ended(&self.stop, FeedEnd::Error(why.into()))),
            }
            if self.stop.load(Ordering::SeqCst) {
                return Err(FeedEnd::Stopped);
            }
        }
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stop(self.stop.clone()))
    }

    fn frame_rate(&self) -> Option<SharedRate> {
        Some(self.rate.shared())
    }

    // Every JPEG stands alone
    fn is_keyframe(&self, _data: &[u8]) -> bool {
        true
    }
}

/// A snapshot address polled for a picture at a time.
struct SnapshotFeed {
    agent: ureq::Agent,
    url: String,
    auth: Option<String>,
    /// The picture the first answer already held.
    first: Option<Vec<u8>>,
    last: Instant,
    stop: Arc<AtomicBool>,
    fails: u32,
    rate: FrameRate,
}

impl SnapshotFeed {
    fn wait_turn(&self) -> bool {
        while self.last.elapsed() < SNAPSHOT_EVERY {
            if self.stop.load(Ordering::SeqCst) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        !self.stop.load(Ordering::SeqCst)
    }

    fn fetch(&self) -> Result<Vec<u8>, HttpError> {
        let answer = get(&self.agent, &self.url, self.auth.as_deref())?;
        read_picture(Watched::new(answer.into_body().into_reader(), self.stop.clone()))
    }
}

impl VideoFeed for SnapshotFeed {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        if let Some(first) = self.first.take() {
            return Ok(packet(first));
        }
        loop {
            if !self.wait_turn() {
                return Err(FeedEnd::Stopped);
            }
            self.last = Instant::now();
            match self.fetch() {
                Ok(data) => {
                    self.fails = 0;
                    let packet = packet(data);
                    self.rate.frame(packet.time_ns);
                    return Ok(packet);
                }
                Err(_) if self.stop.load(Ordering::SeqCst) => return Err(FeedEnd::Stopped),
                Err(e) => {
                    self.fails += 1;
                    if self.fails >= SNAPSHOT_FAILS {
                        return Err(FeedEnd::Error(e.to_string()));
                    }
                }
            }
        }
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stop(self.stop.clone()))
    }

    fn frame_rate(&self) -> Option<SharedRate> {
        Some(self.rate.shared())
    }

    fn is_keyframe(&self, _data: &[u8]) -> bool {
        true
    }
}
