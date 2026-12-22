//! A client stands in for the browser over TLS and a WebSocket, and FakeRtc
//! for its WebRTC side (rtc_tests.rs runs the real one).

use super::feed::{BrowserAudio, BrowserFeed, BrowserHub, BrowserVideo, Frame, Sent};
use super::rtc::{max_kbps_for, AudioSink, RtcError, RtcMaker, RtcSession, VideoSink};
use super::server::*;
use super::ws;
use crate::web::{ensure_certificate, SystemWeb};
use rustls::pki_types::{CertificateDer, ServerName};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;

#[test]
fn the_browser_camera_port_is_in_the_new_block() {
    assert_eq!(BROWSER_PORT, 7481);
}
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use telescope_core::audio::AudioFeed;
use telescope_core::media::{Codec, VideoFeed};
use telescope_core::testing::{scratch_dir, FakeWeb};
use telescope_core::web::{Certificate, Request, Socket, Step};

fn cert() -> Certificate {
    static CERT: OnceLock<Certificate> = OnceLock::new();
    CERT.get_or_init(|| ensure_certificate(&scratch_dir("browser-cert"), &["127.0.0.1".into()], now()).unwrap()).clone()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

/// What a FakeRtc was made with and has been through; the test hands frames and audio in through it.
#[derive(Default)]
struct Made {
    sinks: Mutex<Option<(VideoSink, AudioSink)>>,
    max_kbps: Mutex<u32>,
    closed: AtomicBool,
}

impl Made {
    fn video(&self, data: &[u8], size: u64) {
        if let Some((video, _)) = self.sinks.lock().unwrap().as_mut().filter(|_| !self.closed.load(Ordering::SeqCst)) {
            video(Codec::H264, data.to_vec(), size, 0);
        }
    }

    fn audio(&self, pcm: &[u8]) {
        if let Some((_, audio)) = self.sinks.lock().unwrap().as_mut().filter(|_| !self.closed.load(Ordering::SeqCst)) {
            audio(pcm.to_vec());
        }
    }

    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

/// Stands in for StrSession: answers any offer (or none, failing).
struct FakeRtc {
    made: Arc<Made>,
    fails: bool,
    codec: String,
}

impl RtcSession for FakeRtc {
    fn answer(&mut self, offer: &str, max_kbps: u32) -> Result<String, RtcError> {
        if self.fails {
            return Err(RtcError("no codec in common".into()));
        }
        self.codec = "H264".into();
        *self.made.max_kbps.lock().unwrap() = max_kbps;
        Ok(format!("answer to {offer}"))
    }

    fn codec(&self) -> String {
        self.codec.clone()
    }

    fn close(&mut self) {
        self.made.closed.store(true, Ordering::SeqCst);
    }
}

fn fake_rtc(fails: bool) -> (RtcMaker, Arc<Mutex<Vec<Arc<Made>>>>) {
    let made: Arc<Mutex<Vec<Arc<Made>>>> = Arc::default();
    let all = made.clone();
    let maker: RtcMaker = Arc::new(move |video, audio| {
        let m = Arc::new(Made { sinks: Mutex::new(Some((video, audio))), ..Made::default() });
        all.lock().unwrap().push(m.clone());
        Box::new(FakeRtc { made: m, fails, codec: String::new() }) as Box<dyn RtcSession>
    });
    (maker, made)
}

struct Run {
    server: BrowserServer,
    made: Arc<Mutex<Vec<Arc<Made>>>>,
    changes: Arc<AtomicUsize>,
}

impl Run {
    fn last(&self) -> Arc<Made> {
        self.made.lock().unwrap().last().unwrap().clone()
    }

    fn feed(&self) -> Arc<BrowserFeed> {
        self.server.feed().unwrap()
    }

    /// A device that opened this camera's link; "" is the first camera's.
    fn browser(&self, camera: &str) -> Browser {
        Browser::connect(self.server.port(), &link(if camera.is_empty() { CAMERA } else { camera }))
    }

    /// The first camera gets a new link, and any others keep theirs.
    fn new_link(&self) -> String {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let token = link(&format!("new-{}", MADE.fetch_add(1, Ordering::SeqCst)));
        self.server.set_cameras(vec![Camera { id: CAMERA.into(), token: token.clone() }]);
        token
    }
}

const CAMERA: &str = "browser";
const PHONE: &str = "browser:aaaaaaaaaaaa";
const LAPTOP: &str = "browser:bbbbbbbbbbbb";

/// The secret in a camera's link, as long as a real one.
fn link(camera: &str) -> String {
    format!("{camera:_<32}")
}

fn cameras(ids: &[&str]) -> Vec<Camera> {
    ids.iter().map(|id| Camera { id: id.to_string(), token: link(id) }).collect()
}

fn serve(hub: Arc<BrowserHub>, fails: bool) -> Run {
    let (maker, made) = fake_rtc(fails);
    let changes = Arc::new(AtomicUsize::new(0));
    let counted = changes.clone();
    let server = BrowserServer::new(hub, Arc::new(SystemWeb), cert(), move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }, 0, "127.0.0.1", maker);
    server.set_cameras(cameras(&[CAMERA]));
    server.start().unwrap();
    Run { server, made, changes }
}

fn server() -> Run {
    serve(Arc::new(BrowserHub::single(Arc::new(BrowserFeed::new()))), false)
}

/// The logger is process-wide, so a test that reads it reruns itself alone: true once that passed, false inside that rerun.
fn on_its_own(test: &str) -> bool {
    const ALONE: &str = "TELESCOPE_TEST_ALONE";
    if std::env::var_os(ALONE).is_some() {
        return false;
    }
    let name = format!("browser::server_tests::{test}");
    let out = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", &name, "--nocapture"]).env(ALONE, "1").output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && said.contains("1 passed"), "{said}\n{}", String::from_utf8_lossy(&out.stderr));
    true
}

struct Lines(Arc<Mutex<Vec<String>>>);

impl log::Log for Lines {
    fn enabled(&self, _meta: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        if record.target().starts_with("telescope") {
            self.0.lock().unwrap().push(record.args().to_string());
        }
    }
    fn flush(&self) {}
}

/// Everything logged from here on.
fn log_lines() -> Arc<Mutex<Vec<String>>> {
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    log::set_boxed_logger(Box::new(Lines(lines.clone()))).unwrap();
    log::set_max_level(log::LevelFilter::Info);
    lines
}

/// Just enough of a browser's WebSocket: masked frames out, unmasked in.
struct Browser {
    tls: rustls::StreamOwned<rustls::ClientConnection, TcpStream>,
    status: u16,
    head: String,
    accept: String,
    buf: Vec<u8>,
}

#[derive(Debug)]
struct NoCheck;

impl rustls::client::danger::ServerCertVerifier for NoCheck {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8],
                          _: rustls::pki_types::UnixTime) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &rustls::DigitallySignedStruct)
                              -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &rustls::DigitallySignedStruct)
                              -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider().signature_verification_algorithms.supported_schemes()
    }
}

/// TLS that takes any certificate, as a browser does once told to go ahead.
fn tls(port: u16) -> rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap()
        .dangerous().with_custom_certificate_verifier(Arc::new(NoCheck)).with_no_client_auth();
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let conn = rustls::ClientConnection::new(Arc::new(config), ServerName::try_from("127.0.0.1").unwrap()).unwrap();
    rustls::StreamOwned::new(conn, tcp)
}

/// (status, content type, body) of a GET.
fn get(port: u16, path: &str) -> (u16, String, Vec<u8>) {
    get_with(port, path, "")
}

/// What the page's plain request to the socket gets with this link.
fn ask(port: u16, token: &str) -> u16 {
    get_with(port, "/ws", &format!("Authorization: Bearer {token}\r\n")).0
}

fn get_with(port: u16, path: &str, header: &str) -> (u16, String, Vec<u8>) {
    let mut s = tls(port);
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{header}Connection: close\r\n\r\n").as_bytes()).unwrap();
    let mut all = Vec::new();
    let _ = s.read_to_end(&mut all);
    let split = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&all[..split]).into_owned();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    let ctype = head.lines().find_map(|l| l.strip_prefix("Content-Type: ")).unwrap_or("").to_string();
    (status, ctype, all[split + 4..].to_vec())
}

/// The header a socket offers its link in.
fn offers(token: &str) -> (String, String) {
    ("Sec-WebSocket-Protocol".into(), format!("{PROTOCOL}, {token}"))
}

impl Browser {
    fn connect(port: u16, token: &str) -> Browser {
        let mut tls = tls(port);
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        tls.write_all(format!("GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                               Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: {PROTOCOL}, {token}\r\n\r\n").as_bytes()).unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            match tls.read(&mut byte) {
                Ok(1) => head.push(byte[0]),
                _ => break,
            }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        Browser { tls, status, head, accept: ws::accept_key(key), buf: Vec::new() }
    }

    fn send(&mut self, opcode: u8, payload: &[u8], fin: bool) {
        let mask = [1u8, 2, 3, 4];
        let n = payload.len();
        let mut out = vec![if fin { 0x80 } else { 0 } | opcode];
        if n < 126 {
            out.push(0x80 | n as u8);
        } else if n < 1 << 16 {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        } else {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
        out.extend_from_slice(&mask);
        out.extend_from_slice(&ws::unmask(payload, mask));
        self.tls.write_all(&out).unwrap();
    }

    fn text(&mut self, msg: Value) {
        self.send(ws::TEXT, msg.to_string().as_bytes(), true);
    }

    fn take(&mut self, n: usize) -> Vec<u8> {
        let mut chunk = [0u8; 65536];
        while self.buf.len() < n {
            let got = self.tls.read(&mut chunk).expect("more from the server");
            assert!(got > 0, "the server hung up");
            self.buf.extend_from_slice(&chunk[..got]);
        }
        self.buf.drain(..n).collect()
    }

    fn recv(&mut self) -> (u8, Vec<u8>) {
        let head = self.take(2);
        let mut n = (head[1] & 0x7F) as usize;
        if n == 126 {
            n = u16::from_be_bytes(self.take(2).try_into().unwrap()) as usize;
        } else if n == 127 {
            n = u64::from_be_bytes(self.take(8).try_into().unwrap()) as usize;
        }
        (head[0] & 0x0F, self.take(n))
    }

    fn recv_json(&mut self) -> Value {
        let (op, payload) = self.recv();
        assert_eq!(op, ws::TEXT);
        serde_json::from_slice(&payload).unwrap()
    }

    /// Skips what the server sends until its close frame, and gives its code.
    fn next_close(&mut self) -> u16 {
        loop {
            let (op, payload) = self.recv();
            if op == ws::CLOSE {
                return u16::from_be_bytes([payload[0], payload[1]]);
            }
        }
    }

    fn offer(&mut self, sdp: &str) -> Value {
        self.text(json!({"type": "offer", "sdp": sdp}));
        self.recv_json()
    }
}

fn wait(cond: impl Fn() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

const FIVE: Duration = Duration::from_secs(5);

// ── Framing ──────────────────────────────────────────────────────────────────

#[test]
fn accept_key_matches_the_rfc_example() {
    assert_eq!(ws::accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
}

#[test]
fn unmask_is_its_own_inverse_at_any_length() {
    let mask = [1, 2, 3, 4];
    for n in [0usize, 1, 3, 4, 5, 200, 70000] {
        let data: Vec<u8> = (0..n).map(|i| (i * 7 % 251) as u8).collect();
        assert_eq!(ws::unmask(&ws::unmask(&data, mask), mask), data);
    }
}

#[test]
fn server_frames_use_the_right_length_encoding() {
    assert_eq!(ws::frame(0x1, b"hi")[..2], [0x81, 0x02]);
    assert_eq!(ws::frame(0x2, &[0; 300])[..4], [0x82, 0x7e, 0x01, 0x2c]);
    assert_eq!(ws::frame(0x2, &vec![0; 70000])[..2], [0x82, 0x7f]);
}

// ── Server ───────────────────────────────────────────────────────────────────

#[test]
fn serves_the_page_and_its_script() {
    let run = server();
    let port = run.server.port();
    let (status, ctype, body) = get(port, "/");
    assert!(status == 200 && ctype.starts_with("text/html") && String::from_utf8_lossy(&body).contains("/app.js"));
    assert_eq!(get(port, "/app.js").0, 200);
    assert_eq!(get(port, "/mic-worklet.js").0, 404); // the mic goes over WebRTC now
    assert_eq!(get(port, "/../browser_server.py").0, 404);
}

#[test]
fn wrong_token_is_refused() {
    let run = server();
    let b = Browser::connect(run.server.port(), "nope");
    assert_eq!(b.status, 403);
    drop(b);
    assert!(!run.feed().connected());
    assert_eq!(run.server.stats().unwrap().count(Step::Refused), 1);
}

#[test]
fn stats_count_each_step_a_browser_gets_to() {
    if on_its_own("stats_count_each_step_a_browser_gets_to") {
        return;
    }
    let lines = log_lines();
    let run = server();
    let port = run.server.port();
    let stats = run.server.stats().unwrap();
    assert!(stats.nothing_arrived() && stats.port == port);
    get(port, "/");
    let mut raw = TcpStream::connect(("127.0.0.1", port)).unwrap();
    raw.write_all(b"not a TLS handshake").unwrap(); // what a browser that won't trust the certificate amounts to here
    drop(raw);
    let mut b = run.browser("");
    b.recv_json();
    drop(b);
    assert!(wait(|| stats.count(Step::TlsFailed) == 1, FIVE));
    assert_eq!((stats.count(Step::Connections), stats.count(Step::Pages), stats.count(Step::Browsers)), (3, 1, 1));
    let logged = lines.lock().unwrap();
    // only the first time
    assert_eq!(logged.iter().filter(|l| *l == "Browser camera: a device reached this computer").count(), 1, "{logged:?}");
    let token = link(CAMERA);
    assert!(!logged.iter().any(|l| l.contains("127.0.0.1") || l.contains(&token)), "{logged:?}");
}

#[test]
fn a_taken_port_is_logged_and_shown() {
    if on_its_own("a_taken_port_is_logged_and_shown") {
        return;
    }
    let lines = log_lines();
    let first = server();
    let (maker, _) = fake_rtc(false);
    let second = BrowserServer::new(Arc::new(BrowserHub::single(Arc::new(BrowserFeed::new()))), Arc::new(SystemWeb), cert(), || {}, first.server.port(), "127.0.0.1", maker);
    second.start().unwrap();
    assert_ne!(second.port(), first.server.port());
    let stats = second.stats().unwrap();
    assert!(stats.fell_back && stats.port == second.port());
    assert!(!first.server.stats().unwrap().fell_back);
    assert!(lines.lock().unwrap().iter().any(|l| l.contains("was taken")), "{:?}", lines.lock().unwrap());
    second.stop();
}

#[test]
fn an_offer_is_answered_and_the_browsers_video_and_mic_come_out() {
    let run = server();
    let feed = run.feed();
    let mut b = run.browser("");
    assert_eq!(b.status, 101);
    assert!(b.head.contains(&format!("Sec-WebSocket-Accept: {}", b.accept)), "{}", b.head);
    let config = b.recv_json();
    assert_eq!(config, json!({"type": "config", "width": 1280, "height": 720, "fps": 30, "audio": false,
                              "max_kbps": max_kbps_for(1280, 720, 30)}));

    b.text(json!({"type": "hello", "device": "Safari on <iPhone>", "mic_error": ""}));
    assert!(wait(|| feed.device() == "Safari on iPhone", FIVE));

    assert_eq!(b.offer("offer-sdp"), json!({"type": "answer", "sdp": "answer to offer-sdp", "max_kbps": max_kbps_for(1280, 720, 30)}));
    let rtc = run.last();
    assert_eq!(json!(*rtc.max_kbps.lock().unwrap()), config["max_kbps"]);
    assert_eq!(feed.codec(), "H264");

    let (codec, mut reader) = BrowserVideo::open(feed.clone()).unwrap();
    assert_eq!(codec, Codec::H264);
    rtc.video(&[0, 0, 0, 1, 0x65, 7], 2345);
    assert_eq!(reader.read().unwrap().data, [0, 0, 0, 1, 0x65, 7]);
    assert_eq!(feed.frame_bytes(), 2345);

    // The mic asks for audio: the page hears it should send some, and it comes out of the stream
    let mic = feed.open_audio().unwrap();
    assert_eq!(b.recv_json()["audio"], true);
    let pcm: Vec<u8> = [1i16, -2, 300, -32768].iter().flat_map(|s| s.to_le_bytes()).collect();
    rtc.audio(&pcm);
    assert_eq!(mic.read_some(4096), pcm);
    drop(mic);
    assert_eq!(b.recv_json()["audio"], false);

    drop(b);
    assert!(wait(|| !feed.connected(), FIVE));
    assert!(wait(|| rtc.closed(), FIVE)); // the browser left, so its WebRTC side ends too
    assert!(reader.read().is_err());
}

#[test]
fn a_new_offer_replaces_the_connection_before_it() {
    let run = server();
    let mut b = run.browser("");
    b.recv_json();
    b.offer("first");
    let first = run.last();
    assert_eq!(b.offer("second")["sdp"], "answer to second");
    assert!(first.closed() && !run.last().closed());
}

#[test]
fn an_offer_that_cant_be_answered_tells_the_page_and_the_card() {
    let run = serve(Arc::new(BrowserHub::single(Arc::new(BrowserFeed::new()))), true);
    let mut b = run.browser("");
    b.recv_json();
    let reply = b.offer("offer-sdp");
    assert!(reply["type"] == "rtc_error" && reply["message"].as_str().is_some_and(|m| !m.is_empty()));
    assert!(!run.feed().rtc_error().is_empty() && run.feed().codec().is_empty());
}

#[test]
fn the_pages_stats_reach_the_card_cleaned_up() {
    let run = server();
    let feed = run.feed();
    let mut b = run.browser("");
    b.recv_json();
    let before = run.changes.load(Ordering::SeqCst);
    b.text(json!({"type": "stats", "width": 1280, "height": 720, "fps": 29.6, "limit": "cpu"}));
    let full = Sent { width: Some(1280), height: Some(720), fps: Some(30), limit: "cpu".into() };
    assert!(wait(|| feed.sent() == full, FIVE));
    assert!(wait(|| run.changes.load(Ordering::SeqCst) > before, FIVE));
    b.text(json!({"type": "stats", "width": "<b>", "fps": -5, "limit": "everything"}));
    assert!(wait(|| feed.sent() == Sent::default(), FIVE));
}

#[test]
fn a_new_video_connection_forgets_what_the_last_one_sent() {
    let run = server();
    let feed = run.feed();
    let mut b = run.browser("");
    b.recv_json();
    b.text(json!({"type": "stats", "width": 1280, "height": 720, "fps": 30}));
    assert!(wait(|| feed.sent().fps == Some(30), FIVE));
    b.text(json!({"type": "offer", "sdp": "v=0"}));
    assert!(wait(|| feed.sent() == Sent::default(), FIVE));
}

#[test]
fn fragmented_messages_and_pings_are_handled() {
    let run = server();
    let feed = run.feed();
    let mut b = run.browser("");
    b.recv_json();
    b.send(ws::PING, b"hey", true);
    assert_eq!(b.recv(), (ws::PONG, b"hey".to_vec()));
    let data = json!({"type": "hello", "device": "Firefox on Android", "mic_error": ""}).to_string();
    b.send(ws::TEXT, &data.as_bytes()[..10], false);
    b.send(0x0, &data.as_bytes()[10..], true);
    assert!(wait(|| feed.device() == "Firefox on Android", FIVE));
    b.send(ws::BINARY, b"\x01old page media", true); // a page from before WebRTC: ignored, not an error
    b.text(json!({"type": "hello", "device": "still here", "mic_error": ""}));
    assert!(wait(|| feed.device() == "still here", FIVE));
}

#[test]
fn a_quiet_page_that_answers_pings_stays_and_one_that_doesnt_goes() {
    let run = server();
    run.server.set_timings(Duration::from_millis(100), Duration::from_millis(600));
    let feed = run.feed();
    let mut b = run.browser("");
    b.recv_json();
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut pings = 0;
    while Instant::now() < deadline {
        let (op, payload) = b.recv();
        if op == ws::PING {
            pings += 1;
            b.send(ws::PONG, &payload, true); // what a browser does by itself
        }
    }
    assert!(pings >= 3 && feed.connected(), "{pings} pings");
    assert!(wait(|| !feed.connected(), Duration::from_secs(3))); // nothing answers now
}

#[test]
fn a_newer_browser_takes_over_and_the_older_is_told() {
    let run = server();
    let mut first = run.browser("");
    first.recv_json();
    let mut second = run.browser("");
    second.recv_json();
    assert_eq!(first.next_close(), CLOSE_REPLACED);
    assert!(run.feed().connected());
}

fn hub_server() -> (Run, Arc<BrowserHub>) {
    let joined = Arc::new(AtomicUsize::new(0));
    let hub = Arc::new(BrowserHub::new(move |_| joined.fetch_add(1, Ordering::SeqCst) < 2));
    let run = serve(hub.clone(), false);
    run.server.set_cameras(cameras(&[CAMERA, PHONE, LAPTOP]));
    (run, hub)
}

fn ids(hub: &BrowserHub) -> Vec<String> {
    let mut ids: Vec<String> = hub.feeds().into_iter().map(|(id, _)| id).collect();
    ids.sort();
    ids
}

#[test]
fn each_link_leads_to_its_own_camera() {
    let (run, hub) = hub_server();
    let mut a = run.browser(PHONE);
    a.recv_json();
    let mut b = run.browser(LAPTOP);
    b.recv_json();
    assert_eq!(ids(&hub), [PHONE, LAPTOP]);
    assert!(hub.feeds().iter().all(|(_, f)| f.connected()));
    a.offer("offer-sdp");
    run.last().video(&[0, 0, 0, 1, 0x65], 10);
    let (phone, laptop) = (hub.feed(PHONE).unwrap(), hub.feed(LAPTOP).unwrap());
    let took = |feed: &BrowserFeed| feed.next_frame(feed.generation(), Duration::from_millis(50)).map(|f: Frame| f.data);
    assert!(wait(|| took(&phone).is_some(), FIVE));
    assert!(took(&laptop).is_none());

    let mut again = run.browser(PHONE); // a reload, or a second device with the same link
    again.recv_json();
    assert_eq!(a.next_close(), CLOSE_REPLACED);
    assert_eq!(hub.feeds().len(), 2);
    b.offer("offer-sdp"); // the other camera's device never noticed
}

#[test]
fn a_browser_with_no_room_is_told_every_camera_is_taken() {
    let (run, hub) = hub_server();
    let mut kept = [run.browser(CAMERA), run.browser(PHONE)];
    for k in &mut kept {
        k.recv_json();
    }
    let mut late = run.browser(LAPTOP);
    assert_eq!(late.next_close(), CLOSE_FULL);
    assert!(!ids(&hub).contains(&LAPTOP.to_string()));
}

#[test]
fn the_page_hears_which_camera_it_streams_to() {
    let (run, hub) = hub_server();
    let mut b = run.browser(PHONE);
    assert!(b.recv_json().get("camera").is_none());
    hub.feed(PHONE).unwrap().set_camera("Telescope #2");
    assert_eq!(b.recv_json()["camera"], "Telescope #2");
    drop(b);
    assert!(wait(|| !hub.feed(PHONE).unwrap().connected(), FIVE));
    hub.drop_feed(PHONE);
    assert!(hub.feeds().is_empty());
}

#[test]
fn a_new_or_removed_link_ends_only_its_own_camera() {
    let (run, hub) = hub_server();
    let mut a = run.browser(PHONE);
    a.recv_json();
    let mut b = run.browser(LAPTOP);
    b.recv_json();
    let mut renewed = cameras(&[CAMERA, PHONE, LAPTOP]);
    renewed[1].token = link("renewed");
    run.server.set_cameras(renewed);
    assert_eq!(a.next_close(), CLOSE_NEW_LINK);
    assert!(hub.feed(LAPTOP).unwrap().connected());
    b.offer("offer-sdp");
    run.server.set_cameras(cameras(&[CAMERA])); // the laptop's camera is removed
    assert_eq!(b.next_close(), CLOSE_NEW_LINK);
    assert_eq!(Browser::connect(run.server.port(), &link(LAPTOP)).status, 403);
}

#[test]
fn a_new_link_drops_the_browser_and_the_old_token() {
    let run = server();
    let feed = run.feed();
    let mut b = run.browser("");
    b.recv_json();
    run.new_link();
    assert!(wait(|| !feed.connected(), FIVE));
    assert_eq!(b.next_close(), CLOSE_NEW_LINK); // ended by its own thread, with the code that tells the page to stop
    assert_eq!(Browser::connect(run.server.port(), &link(CAMERA)).status, 403);
}

#[test]
fn a_plain_request_to_the_socket_tells_an_old_code_from_a_good_one() {
    let run = server();
    let port = run.server.port();
    let old = link(CAMERA);
    assert_eq!(ask(port, &old), 400);
    let new = run.new_link();
    assert_eq!(ask(port, &old), 403);
    assert_eq!(ask(port, &new), 400);
    assert_eq!(get(port, "/ws").0, 400);
}

#[test]
fn guesses_being_held_back_give_their_place_to_a_good_link() {
    let run = server();
    run.server.set_penalty(Duration::from_secs(4));
    let port = run.server.port();
    // As many as one address may hold, each waiting for its answer
    let guesses: Vec<_> = (0..6).map(|_| std::thread::spawn(move || Browser::connect(port, &link("guess")).status)).collect();
    std::thread::sleep(Duration::from_millis(500));
    let started = Instant::now();
    assert_eq!(run.browser("").status, 101);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    let answers: Vec<u16> = guesses.into_iter().map(|g| g.join().unwrap()).collect();
    assert_eq!(answers.iter().filter(|a| **a == 0).count(), 1, "the one that made room got no answer: {answers:?}");
}

#[test]
fn a_new_address_is_in_the_certificate_without_a_restart() {
    let folder = scratch_dir("browser-new-address");
    let (maker, _) = fake_rtc(false);
    let certificate = ensure_certificate(&folder, &["127.0.0.1".into()], now()).unwrap();
    let server = BrowserServer::new(Arc::new(BrowserHub::single(Arc::new(BrowserFeed::new()))), Arc::new(SystemWeb), certificate, || {}, 0, "127.0.0.1", maker)
        .certificates_in(folder);
    server.start().unwrap();
    let names = |cert: &[u8], ip: [u8; 4]| cert.windows(6).any(|w| w[..2] == [0x87, 4] && w[2..] == ip);
    assert!(!names(&shown(server.port(), "127.0.0.1"), [192, 0, 2, 9]));
    server.set_addresses(&["127.0.0.1".into(), "192.0.2.9".into()]);
    assert!(names(&shown(server.port(), "127.0.0.1"), [192, 0, 2, 9]));
}

#[test]
fn wrong_links_are_answered_ever_more_slowly() {
    let run = server();
    run.server.set_penalty(Duration::from_millis(100));
    let started = Instant::now();
    for _ in 0..3 {
        assert_eq!(Browser::connect(run.server.port(), &link("guess")).status, 403);
    }
    assert!(started.elapsed() >= Duration::from_millis(700), "{:?}", started.elapsed()); // 100 + 200 + 400
}

#[test]
fn a_server_that_lost_its_port_moves_back_once_its_free() {
    let first = server();
    let want = first.server.port();
    let (maker, _) = fake_rtc(false);
    let second = BrowserServer::new(Arc::new(BrowserHub::single(Arc::new(BrowserFeed::new()))), Arc::new(SystemWeb), cert(), || {}, want, "127.0.0.1", maker);
    second.start().unwrap();
    let other = second.port();
    assert!(!second.reclaim_port(), "still taken");
    assert_eq!(second.port(), other, "and it stays where it was");
    first.server.stop();
    assert!(wait(|| second.reclaim_port(), FIVE));
    assert_eq!(second.port(), want);
    assert!(!second.reclaim_port(), "nothing left to move");
}

/// The certificate the server shows a browser that asked for this name.
fn shown(port: u16, name: &str) -> Vec<u8> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap()
        .dangerous().with_custom_certificate_verifier(Arc::new(NoCheck)).with_no_client_auth();
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(FIVE)).unwrap();
    let mut conn = rustls::ClientConnection::new(Arc::new(config), ServerName::try_from(name.to_string()).unwrap()).unwrap();
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp).unwrap();
    }
    conn.peer_certificates().unwrap()[0].to_vec()
}

#[test]
fn each_name_gets_a_certificate_that_stays_the_same() {
    let folder = scratch_dir("browser-names");
    let start = || {
        let (maker, _) = fake_rtc(false);
        let server = BrowserServer::new(Arc::new(BrowserHub::single(Arc::new(BrowserFeed::new()))), Arc::new(SystemWeb), cert(), || {}, 0, "127.0.0.1", maker)
            .certificates_in(folder.clone());
        server.set_names(&["desk.local".into()]);
        server.start().unwrap();
        server
    };
    let has = |cert: &[u8], name: &str| cert.windows(name.len()).any(|w| w == name.as_bytes());
    let first = start();
    let named = shown(first.port(), "desk.local");
    assert!(has(&named, "desk.local"));
    assert!(!has(&shown(first.port(), "127.0.0.1"), "desk.local"), "the address keeps its own");
    first.set_names(&["desk.local".into(), "desk.example.ts.net".into()]); // one added while running
    assert!(has(&shown(first.port(), "desk.example.ts.net"), "desk.example.ts.net"));
    first.stop();
    assert_eq!(shown(start().port(), "desk.local"), named, "no new warning after a restart");
}

/// A connection the server writes to and never hears from, that hangs up after a second.
struct Mute {
    wrote: Arc<Mutex<Vec<u8>>>,
    born: Instant,
    wait: Option<Duration>,
}

impl Read for Mute {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        std::thread::sleep(self.wait.unwrap_or(Duration::from_millis(50)).min(Duration::from_millis(50)));
        if self.born.elapsed() > Duration::from_secs(1) { Ok(0) } else { Err(std::io::ErrorKind::TimedOut.into()) }
    }
}

impl Write for Mute {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.wrote.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Socket for Mute {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.wait = timeout;
        Ok(())
    }
}

#[test]
fn a_new_link_that_lands_while_a_browser_is_still_joining_cuts_it_off_too() {
    let web = Arc::new(FakeWeb::default());
    let (maker, _) = fake_rtc(false);
    let server = BrowserServer::new(Arc::new(BrowserHub::single(Arc::new(BrowserFeed::new()))), web.clone(), cert(), || {}, 0, "127.0.0.1", maker);
    server.set_timings(Duration::from_millis(50), Duration::from_secs(5));
    server.set_cameras(cameras(&[CAMERA]));
    server.start().unwrap();
    let (handler, stats) = {
        let served = web.served.lock().unwrap();
        (served[0].handler.clone(), served[0].stats.clone())
    };
    let request = Request {
        method: "GET".into(),
        target: "/ws".into(),
        headers: vec![("Upgrade".into(), "websocket".into()), ("Sec-WebSocket-Key".into(), "dGhlIHNhbXBsZSBub25jZQ==".into()),
                      ("Sec-WebSocket-Version".into(), "13".into()), offers(&link(CAMERA))],
    };
    // The token passed, and the link is renewed before the connection is registered
    let upgrade = handler.upgrade(&request, &stats).expect("the token was good");
    server.set_cameras(cameras(&[PHONE]));
    let wrote: Arc<Mutex<Vec<u8>>> = Arc::default();
    let sock = Mute { wrote: wrote.clone(), born: Instant::now(), wait: None };
    let run = upgrade.run;
    std::thread::spawn(move || run(Box::new(sock)));
    let said = ws::close_frame(CLOSE_NEW_LINK, "");
    assert!(wait(|| wrote.lock().unwrap().windows(said.len()).any(|w| w == said.as_slice()), Duration::from_millis(900)),
            "the old link's browser was told to stop");
}

#[test]
fn a_browser_that_finishes_connecting_after_stop_is_turned_away() {
    let web = Arc::new(FakeWeb::default());
    let (maker, _) = fake_rtc(false);
    let server = BrowserServer::new(Arc::new(BrowserHub::single(Arc::new(BrowserFeed::new()))), web.clone(), cert(), || {}, 0, "127.0.0.1", maker);
    server.set_timings(Duration::from_millis(50), Duration::from_secs(5));
    server.set_cameras(cameras(&[CAMERA]));
    server.start().unwrap();
    let (handler, stats) = {
        let served = web.served.lock().unwrap();
        (served[0].handler.clone(), served[0].stats.clone())
    };
    let request = Request {
        method: "GET".into(),
        target: "/ws".into(),
        headers: vec![("Upgrade".into(), "websocket".into()), ("Sec-WebSocket-Key".into(), "dGhlIHNhbXBsZSBub25jZQ==".into()),
                      ("Sec-WebSocket-Version".into(), "13".into()), offers(&link(CAMERA))],
    };
    // The handshake passed, and the server is stopped before the connection registers
    let upgrade = handler.upgrade(&request, &stats).expect("the token was good");
    server.stop();
    let wrote: Arc<Mutex<Vec<u8>>> = Arc::default();
    let sock = Mute { wrote: wrote.clone(), born: Instant::now(), wait: None };
    let run = upgrade.run;
    std::thread::spawn(move || run(Box::new(sock)));
    let said = ws::close_frame(1001, "");
    assert!(wait(|| wrote.lock().unwrap().windows(said.len()).any(|w| w == said.as_slice()), Duration::from_millis(900)), "it was turned away");
    assert!(!server.feed().unwrap().connected(), "and never took the feed");
}

#[test]
fn an_old_links_late_handshake_leaves_the_new_links_browser_alone() {
    let web = Arc::new(FakeWeb::default());
    let (maker, _) = fake_rtc(false);
    let server = BrowserServer::new(Arc::new(BrowserHub::single(Arc::new(BrowserFeed::new()))), web.clone(), cert(), || {}, 0, "127.0.0.1", maker);
    server.set_timings(Duration::from_millis(50), Duration::from_secs(5));
    server.set_cameras(cameras(&[CAMERA]));
    server.start().unwrap();
    let (handler, stats) = {
        let served = web.served.lock().unwrap();
        (served[0].handler.clone(), served[0].stats.clone())
    };
    let request = |token: String| Request {
        method: "GET".into(),
        target: "/ws".into(),
        headers: vec![("Upgrade".into(), "websocket".into()), ("Sec-WebSocket-Key".into(), "dGhlIHNhbXBsZSBub25jZQ==".into()),
                      ("Sec-WebSocket-Version".into(), "13".into()), offers(&token)],
    };
    let start = |upgrade: telescope_core::web::Upgrade| {
        let wrote: Arc<Mutex<Vec<u8>>> = Arc::default();
        let sock = Mute { wrote: wrote.clone(), born: Instant::now(), wait: None };
        let run = upgrade.run;
        std::thread::spawn(move || run(Box::new(sock)));
        wrote
    };
    let told = |wrote: &Arc<Mutex<Vec<u8>>>, code: u16| {
        let said = ws::close_frame(code, "");
        wait(|| wrote.lock().unwrap().windows(said.len()).any(|w| w == said.as_slice()), Duration::from_millis(400))
    };
    // A tab's handshake passed with the old link, then the link was renewed and a tab on the new one got in first
    let old = handler.upgrade(&request(link(CAMERA)), &stats).expect("the old token was good");
    server.set_cameras(vec![Camera { id: CAMERA.into(), token: link("renewed") }]);
    let new = handler.upgrade(&request(link("renewed")), &stats).expect("the new token is good");
    let feed = server.feed().unwrap();
    let valid = start(new);
    assert!(wait(|| feed.connected(), FIVE));
    let gen = feed.generation();
    // the old handshake only resumes now
    let late = start(old);
    assert!(told(&late, CLOSE_NEW_LINK), "the old link's tab was told to stop");
    assert!(feed.connected() && feed.current(gen), "the new link's tab still has the feed");
    assert!(!told(&valid, CLOSE_REPLACED), "and wasn't told it was opened somewhere else");
}

#[test]
fn a_browser_that_never_stops_ponging_is_still_cut_off_by_a_new_link() {
    let run = server();
    let feed = run.feed();
    let mut b = run.browser("");
    b.recv_json();
    run.new_link();
    // A pong every few ms means the server's read never times out
    let deadline = Instant::now() + FIVE;
    while feed.connected() && Instant::now() < deadline {
        b.send(ws::PONG, b"", true);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!feed.connected());
}

#[test]
fn capture_changes_reach_a_connected_page() {
    let run = server();
    let mut b = run.browser("");
    b.recv_json();
    run.feed().set_capture(1920, 1080, 24);
    assert_eq!(b.recv_json(), json!({"type": "config", "width": 1920, "height": 1080, "fps": 24, "audio": false,
                                     "max_kbps": max_kbps_for(1920, 1080, 24)}));
}

#[test]
fn mic_is_refused_with_the_browsers_reason() {
    let run = server();
    let feed = run.feed();
    let mut b = run.browser("");
    b.recv_json();
    b.text(json!({"type": "hello", "device": "x", "mic_error": "The browser didn't allow the microphone."}));
    assert!(wait(|| !feed.mic_error().is_empty(), FIVE));
    assert_eq!(feed.open_audio().err().as_deref(), Some("The browser didn't allow the microphone."));
}

#[test]
fn stop_ends_a_connected_browser() {
    let run = server();
    let feed = run.feed();
    let mut b = run.browser("");
    b.recv_json();
    b.offer("offer-sdp");
    let rtc = run.last();
    run.server.stop();
    assert!(wait(|| !feed.connected(), FIVE));
    assert_eq!(b.next_close(), 1001);
    assert!(wait(|| rtc.closed(), FIVE));
}

// ── Into the pipeline ────────────────────────────────────────────────────────

#[test]
fn the_feed_hands_a_stream_every_frame_in_order() {
    let run = server();
    let mut b = run.browser("");
    b.recv_json();
    b.offer("offer-sdp");
    let rtc = run.last();
    let (codec, mut video) = BrowserVideo::open(run.feed()).unwrap();
    assert_eq!(codec, Codec::H264);
    for n in 0..5u8 {
        rtc.video(&[0, 0, 0, 1, 0x41, n], 1000);
    }
    let got: Vec<u8> = (0..5).map(|_| video.read().unwrap().data[5]).collect();
    assert_eq!(got, [0, 1, 2, 3, 4]);
    let stopper = video.stopper();
    stopper.stop();
    assert!(video.read().is_err());
}

#[test]
fn the_browsers_mic_comes_out_as_it_went_in() {
    let run = server();
    let mut b = run.browser("");
    b.recv_json();
    b.offer("offer-sdp");
    let rtc = run.last();
    let mut mic: BrowserAudio = run.feed().open_audio().unwrap();
    assert_eq!(b.recv_json()["audio"], true);
    let tone: Vec<u8> = (0..4800).flat_map(|i| (((i as f64 / 10.0).sin() * 10000.0) as i16).to_le_bytes()).collect();
    for chunk in tone.chunks(1920) {
        rtc.audio(chunk);
    }
    let mut heard = Vec::new();
    while heard.len() < tone.len() {
        heard.extend(mic.read().unwrap().data);
    }
    assert_eq!(heard, tone);
}

#[test]
fn reader_waits_for_a_browser_and_says_what_its_waiting_for() {
    let feed = Arc::new(BrowserFeed::new());
    let started = Instant::now();
    assert!(BrowserVideo::open(feed).is_none());
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(super::plugin::waiting_text().contains("Browser camera"));
}

#[test]
fn a_reader_that_falls_behind_starts_again_at_a_keyframe() {
    // Frames are still encoded here, so none can be skipped on its own: a reader that falls far behind starts again
    // at the next keyframe, and the browser is asked for one
    let feed = Arc::new(BrowserFeed::new());
    let gen = feed.connect();
    feed.note_rtc(gen, "H264", "");
    let (_, mut reader) = BrowserVideo::open(feed.clone()).unwrap();
    // A frame every 10 ms for two seconds, with nothing reading them
    for n in 0..200u32 {
        feed.put_video_at(gen, Codec::H264, vec![0, 0, 0, 1, 0x41, n as u8], 0, 0, n as u64 * 10_000_000);
    }
    assert!(feed.take_keyframe_wish());
    feed.put_video_at(gen, Codec::H264, vec![0, 0, 0, 1, 0x65, 9], 0, 0, 2_000_000_000);
    let first = reader.read().unwrap().data;
    assert_eq!(first, [0, 0, 0, 1, 0x65, 9], "the old frames went and the keyframe is next");
    assert!(feed.next_frame(gen, Duration::from_millis(50)).is_none()); // nothing newer
}
