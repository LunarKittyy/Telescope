//! The Browser camera's server: any device with a browser streams its camera and
//! mic here, no app needed.
//!
//! The device opens https://<this computer>:<port>/#<token> and allows the camera. Browsers only allow that on HTTPS
//! (or localhost), so the server has the self-signed certificate core's Web shares, which the browser warns about
//! once. The page then opens a WebSocket here, which says the browser is there and carries the WebRTC offer and answer,
//! the settings and the page's stats; the camera and mic themselves go over WebRTC (rtc.rs).
//!
//! The token says which camera a browser is: each saved camera has its own, which the plugin hands over with
//! set_cameras. It goes in a header both times, never in the address, which browsers print in their consoles. A newer connection with a camera's token takes its feed over, so two devices with different links
//! never touch each other's camera. Wrong tokens are answered ever more slowly.

use super::feed::{BrowserFeed, BrowserHub, Device, Sent, DEFAULT_ID};
use super::rtc::{RtcMaker, RtcSession};
use super::ws::{self, Closed, WsConnection};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::i18n::tr;
use telescope_core::web::{Certificate, NamedCertificates, PageHandler, Reply, Request, Serve, ServerStats, Socket, Step, Upgrade, Web,
                         WebServer};

pub const BROWSER_PORT: u16 = 7481;
/// Browsers answer pings by themselves, so a page that's quiet but there isn't closed as idle.
const PING_EVERY: Duration = Duration::from_secs(3);
/// How often the connection looks for something to send while nothing arrives.
const TICK: Duration = Duration::from_millis(500);
/// Opened again on the same browser.
pub const CLOSE_REPLACED: u16 = 4000;
/// The server is stopping.
const CLOSE_GOING_AWAY: u16 = 1001;
/// Every camera is taken.
pub const CLOSE_FULL: u16 = 4001;
/// New link: this code doesn't work any more, so the page stops instead of retrying.
pub const CLOSE_NEW_LINK: u16 = 4002;

/// What the first wrong token costs; each one after doubles it up to MAX_PENALTY, until a quiet spell forgives them.
const PENALTY: Duration = Duration::from_millis(250);
const MAX_PENALTY: Duration = Duration::from_secs(4);
const FORGIVEN_AFTER: Duration = Duration::from_secs(60);

/// The socket's subprotocol. The page offers its link's secret as a second one.
pub const PROTOCOL: &str = "telescope";

const PAGE: &[u8] = include_bytes!("../../web/index.html");
const SCRIPT: &[u8] = include_bytes!("../../web/app.js");

/// A saved camera as the server knows it: the feed its browser goes into and the secret in its link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Camera {
    pub id: String,
    pub token: String,
}

/// A connection open now.
struct Connected {
    /// The token it came with, which ends it once no camera has it.
    token: String,
    /// The close code it is to end with, once it's asked to.
    kicked: Option<u16>,
}

/// What the server and each connection's thread share.
struct Shared {
    hub: Arc<BrowserHub>,
    cameras: Mutex<Vec<Camera>>,
    on_change: Box<dyn Fn() + Send + Sync>,
    rtc: RtcMaker,
    /// Connections open now, by an id of their own.
    open: Mutex<HashMap<u64, Connected>>,
    /// Wrong tokens since the last quiet spell, and when the last one came.
    wrong: Mutex<(u32, Instant)>,
    /// PENALTY, shorter in tests.
    penalty: Mutex<Duration>,
    next_id: AtomicU64,
    /// Set by stop(): a connection that was accepted before it and registers after is turned away.
    stopped: AtomicBool,
    /// (how often to ping, how long a quiet connection lasts): PING_EVERY and ws::IDLE_TIMEOUT, shorter in tests.
    timings: Mutex<(Duration, Duration)>,
}

/// The camera with this token. Every one is compared, each in constant time, so the answer's time says nothing.
fn camera_for<'a>(cameras: &'a [Camera], token: &str) -> Option<&'a Camera> {
    cameras.iter().fold(None, |found, camera| if token_matches(&camera.token, token) { Some(camera) } else { found })
}

impl Shared {
    fn token_ok(&self, token: &str) -> bool {
        camera_for(&self.cameras.lock().unwrap_or_else(|e| e.into_inner()), token).is_some()
    }

    fn close_all(&self, code: u16) {
        // Each connection's own thread notices within TICK and closes with the code: a socket isn't touched from here
        for open in self.open.lock().unwrap_or_else(|e| e.into_inner()).values_mut() {
            open.kicked.get_or_insert(code);
        }
    }

    fn kicked(&self, id: u64) -> Option<u16> {
        self.open.lock().unwrap_or_else(|e| e.into_inner()).get(&id).and_then(|c| c.kicked)
    }

    /// How long the answer to one more wrong token is held back.
    fn penalty(&self) -> Duration {
        let step = *self.penalty.lock().unwrap_or_else(|e| e.into_inner());
        let mut wrong = self.wrong.lock().unwrap_or_else(|e| e.into_inner());
        if wrong.1.elapsed() >= FORGIVEN_AFTER {
            wrong.0 = 0;
        }
        wrong.0 = wrong.0.saturating_add(1);
        wrong.1 = Instant::now();
        penalty_for(step, wrong.0)
    }

    /// One browser's connection, on its own thread, until it ends or a newer one takes over.
    fn serve_browser(self: &Arc<Self>, sock: Box<dyn Socket>, token: &str) {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        // The token is checked, the feed taken over and the connection counted under the cameras' lock: a new link waits for
        // it, so an old link's late handshake can't replace a feed that the new link's page has already taken over
        let joined = {
            let cameras = self.cameras.lock().unwrap_or_else(|e| e.into_inner());
            match camera_for(&cameras, token) {
                None => Err(CLOSE_NEW_LINK),
                Some(camera) => {
                    // stop() sets the flag before it closes what is open, so a connection is either seen by that or sees the flag
                    let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
                    if self.stopped.load(Ordering::SeqCst) {
                        Err(CLOSE_GOING_AWAY)
                    } else if let Some((feed, gen)) = self.hub.join_connect(&camera.id) {
                        open.insert(id, Connected { token: token.into(), kicked: None });
                        Ok((feed, gen))
                    } else {
                        Err(CLOSE_FULL)
                    }
                }
            }
        };
        let (feed, gen) = match joined {
            Ok(joined) => joined,
            Err(code) => {
                let mut ws = WsConnection::new(sock, |_| Ok(()));
                ws.send_quietly(&ws::close_frame(code, if code == CLOSE_FULL { "Every camera is in use" } else { "" }));
                return;
            }
        };
        let rtc: RefCell<Option<Box<dyn RtcSession>>> = RefCell::new(None);
        let (mut sent_seq, mut pinged) = (None, Instant::now());
        let (ping_every, idle) = *self.timings.lock().unwrap_or_else(|e| e.into_inner());
        let tick = |send: &mut dyn FnMut(&[u8]) -> Result<(), Closed>| -> Result<(), Closed> {
            // The feed is looked at first: whoever ends a link marks the connection before it moves the feed on
            let current = feed.current(gen);
            if self.kicked(id).is_some() {
                return Err(Closed("ended here".into()));
            }
            if !current {
                return Err(Closed("replaced".into()));
            }
            let (seq, mut cfg) = feed.page_config();
            if sent_seq != Some(seq) {
                sent_seq = Some(seq);
                cfg["type"] = json!("config");
                send(&ws::frame(ws::TEXT, cfg.to_string().as_bytes()))?;
            }
            if pinged.elapsed() >= ping_every {
                pinged = Instant::now();
                send(&ws::frame(ws::PING, b""))?;
            }
            if feed.take_keyframe_wish() {
                if let Some(session) = rtc.borrow().as_ref() {
                    session.want_keyframe();
                }
            }
            Ok(())
        };
        let mut ws = WsConnection::new(sock, tick);
        ws.set_read_timeout(Some(TICK.min(ping_every)));
        ws.set_idle(idle);
        (self.on_change)();
        let ended = (|| -> Result<(), Closed> {
            ws.tick()?;
            loop {
                let (opcode, payload) = ws.read_message()?;
                ws.tick()?;
                if opcode == ws::TEXT {
                    if let Some(reply) = self.on_text(&feed, gen, &rtc, &payload) {
                        ws.send(&ws::frame(ws::TEXT, reply.to_string().as_bytes()))?;
                    }
                }
            }
        })();
        if let Err(Closed(why)) = ended {
            match why.as_str() {
                "replaced" => ws.send_quietly(&ws::close_frame(CLOSE_REPLACED, "Opened somewhere else")),
                "ended here" => ws.send_quietly(&ws::close_frame(self.kicked(id).unwrap_or(1001), "")),
                _ => {}
            }
        }
        drop(ws);
        if let Some(mut session) = rtc.borrow_mut().take() {
            session.close();
        }
        self.open.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        feed.disconnect(gen);
        (self.on_change)();
    }

    /// A text message from the page; what to send back as a text frame, if anything.
    fn on_text(&self, feed: &Arc<BrowserFeed>, gen: u64, rtc: &RefCell<Option<Box<dyn RtcSession>>>, payload: &[u8]) -> Option<Value> {
        let msg: Value = serde_json::from_slice(payload).ok()?;
        let msg = msg.as_object()?;
        match msg.get("type").and_then(Value::as_str) {
            Some("hello") => {
                let word = |key: &str| telescope_core::names::clean_name(&clean(msg.get(key), 40));
                let device = Device { browser: word("browser"), system: word("system"), model: word("model") };
                feed.note_hello(gen, device, &clean(msg.get("mic_error"), 160));
                if msg.get("tapped") == Some(&Value::Bool(true)) {
                    feed.note_tapped(gen);
                }
                (self.on_change)();
                None
            }
            Some("offer") => {
                let sdp = msg.get("sdp")?.as_str()?;
                feed.note_sent(gen, Sent::default()); // the numbers were the last connection's
                let reply = self.answer(feed, gen, rtc, sdp);
                (self.on_change)();
                Some(reply)
            }
            Some("stats") => {
                let sent = sent_of(msg);
                if sent != feed.sent() {
                    feed.note_sent(gen, sent);
                    (self.on_change)();
                }
                None
            }
            _ => None,
        }
    }

    /// Answers the page's offer with a new peer connection (ending the one before), as the message to send back.
    fn answer(&self, feed: &Arc<BrowserFeed>, gen: u64, rtc: &RefCell<Option<Box<dyn RtcSession>>>, offer: &str) -> Value {
        if let Some(mut old) = rtc.borrow_mut().take() {
            old.close();
        }
        let (video, audio) = (feed.clone(), feed.clone());
        let mut session = (self.rtc)(Box::new(move |codec, data, size, made| video.put_video(gen, codec, data, size, made)),
                                     Box::new(move |pcm| audio.put_audio(gen, &pcm)));
        let max_kbps = feed.max_kbps();
        let answered = session.answer(offer, max_kbps);
        let codec = session.codec();
        *rtc.borrow_mut() = Some(session);
        match answered {
            Ok(sdp) => {
                feed.note_rtc(gen, &codec, "");
                json!({"type": "answer", "sdp": sdp, "max_kbps": max_kbps})
            }
            Err(e) => {
                log::warn!("Browser camera: couldn't answer the browser's offer: {}", e.0);
                feed.note_rtc(gen, "", &tr("This computer couldn't set up the video connection."));
                json!({"type": "rtc_error", "message": "The computer couldn't set up the video connection."})
            }
        }
    }
}

fn token_matches(ours: &str, token: &str) -> bool {
    // hmac.compare_digest: as long whatever the first difference
    !token.is_empty() && token.len() == ours.len() && token.bytes().zip(ours.bytes()).fold(0u8, |d, (a, b)| d | (a ^ b)) == 0
}

/// step, then twice it, four times... up to MAX_PENALTY.
fn penalty_for(step: Duration, wrong: u32) -> Duration {
    step.saturating_mul(1 << wrong.saturating_sub(1).min(16)).min(MAX_PENALTY)
}

/// The page's stats, kept to numbers and a known limit.
fn sent_of(msg: &serde_json::Map<String, Value>) -> Sent {
    let number = |key: &str| {
        let v = msg.get(key).filter(|v| !v.is_boolean())?.as_f64()?;
        (0.0..100_000.0).contains(&v).then(|| telescope_core::actions::round_half_even(v) as u32)
    };
    let limit = msg.get("limit").and_then(Value::as_str).filter(|l| matches!(*l, "cpu" | "bandwidth")).unwrap_or("");
    Sent { width: number("width"), height: number("height"), fps: number("fps"), limit: limit.into() }
}

/// A string from the browser as plain display text.
fn clean(value: Option<&Value>, limit: usize) -> String {
    let Some(text) = value.and_then(Value::as_str) else { return String::new() };
    text.chars().filter(|c| !c.is_control() && !matches!(c, '<' | '>' | '\u{2028}' | '\u{2029}')).take(limit).collect()
}

const EXPIRED: &str = "This link doesn't work any more. Get the new one from Telescope on the computer.";

struct Handler(Arc<Shared>);

impl PageHandler for Handler {
    fn handle(&self, request: &Request, stats: &ServerStats) -> Reply {
        match request.path() {
            "/ws" => {
                let token = offered_token(request);
                let wrong = token.is_none_or(|token| !self.0.token_ok(token));
                let mut reply = if websocket_request(request) {
                    stats.note(Step::Refused);
                    Reply::text(403, EXPIRED)
                } else if wrong && token.is_some() {
                    // The page asks this way why its socket fails: an old link is told apart from one that works
                    Reply::text(403, EXPIRED)
                } else {
                    Reply::text(400, "WebSocket only")
                };
                if wrong {
                    reply.hold = self.0.penalty();
                }
                reply
            }
            "/" => {
                stats.note(Step::Pages);
                Reply::new(200, PAGE, "text/html; charset=utf-8")
            }
            "/app.js" => Reply::new(200, SCRIPT, "text/javascript; charset=utf-8"),
            _ => Reply::text(404, "Not found"),
        }
    }

    fn upgrade(&self, request: &Request, stats: &ServerStats) -> Option<Upgrade> {
        let token = offered_token(request).unwrap_or("");
        if request.path() != "/ws" || !websocket_request(request) || !self.0.token_ok(token) {
            return None;
        }
        let key = request.header("Sec-WebSocket-Key")?;
        stats.note(Step::Browsers);
        let (shared, token) = (self.0.clone(), token.to_string());
        Some(Upgrade {
            headers: vec![("Upgrade".into(), "websocket".into()), ("Connection".into(), "Upgrade".into()),
                          ("Sec-WebSocket-Accept".into(), ws::accept_key(key)), ("Sec-WebSocket-Protocol".into(), PROTOCOL.into())],
            run: Box::new(move |sock| shared.serve_browser(sock, &token)),
        })
    }
}

/// The link's secret: a socket offers it as a subprotocol, the page's plain request as a bearer token.
fn offered_token(request: &Request) -> Option<&str> {
    if websocket_request(request) {
        request.header("Sec-WebSocket-Protocol")?.split(',').map(str::trim).find(|p| *p != PROTOCOL)
    } else {
        request.header("Authorization")?.strip_prefix("Bearer ")
    }
}

fn websocket_request(request: &Request) -> bool {
    request.header("Upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
        && request.header("Sec-WebSocket-Key").is_some_and(|k| !k.is_empty())
        && request.header("Sec-WebSocket-Version") == Some("13")
}

/// Serves the page and takes each browser's camera into its feed in the hub. start() binds, stop() ends everything.
pub struct BrowserServer {
    shared: Arc<Shared>,
    web: Arc<dyn Web>,
    certificate: Certificate,
    named: Arc<NamedCertificates>,
    /// Where the certificates for names are made; none are without it.
    certificates: Option<PathBuf>,
    want_port: u16,
    host: String,
    /// The addresses the certificate was last looked at for.
    addresses: Mutex<Vec<String>>,
    server: Mutex<Option<Box<dyn WebServer>>>,
}

impl BrowserServer {
    /// `rtc` makes a browser's WebRTC side for each offer (rtc::StrSession; tests stand one in).
    pub fn new(hub: Arc<BrowserHub>, web: Arc<dyn Web>, certificate: Certificate, on_change: impl Fn() + Send + Sync + 'static,
               port: u16, host: &str, rtc: RtcMaker) -> BrowserServer {
        let shared = Arc::new(Shared {
            hub, cameras: Mutex::default(), on_change: Box::new(on_change), rtc, open: Mutex::default(),
            wrong: Mutex::new((0, Instant::now())), penalty: Mutex::new(PENALTY),
            next_id: AtomicU64::new(1), stopped: AtomicBool::new(false), timings: Mutex::new((PING_EVERY, ws::IDLE_TIMEOUT)),
        });
        BrowserServer { shared, web, certificate, named: Arc::default(), certificates: None, want_port: port, host: host.into(),
                        addresses: Mutex::default(), server: Mutex::new(None) }
    }

    pub fn hub(&self) -> &Arc<BrowserHub> {
        &self.shared.hub
    }

    /// The feed of a browser that sent no id of its own (and, given one feed, every browser's).
    pub fn feed(&self) -> Option<Arc<BrowserFeed>> {
        self.shared.hub.feed(DEFAULT_ID)
    }

    pub fn port(&self) -> u16 {
        self.server.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |s| s.port())
    }

    pub fn stats(&self) -> Option<Arc<ServerStats>> {
        self.server.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|s| s.stats())
    }

    /// The cameras whose links work from now on. A connection whose link is gone from them is ended at once.
    pub fn set_cameras(&self, cameras: Vec<Camera>) {
        let mut ours = self.shared.cameras.lock().unwrap_or_else(|e| e.into_inner());
        for open in self.shared.open.lock().unwrap_or_else(|e| e.into_inner()).values_mut() {
            if camera_for(&cameras, &open.token).is_none() {
                open.kicked.get_or_insert(CLOSE_NEW_LINK);
            }
        }
        *ours = cameras;
    }

    /// Makes the certificates for names in this folder.
    pub fn certificates_in(mut self, folder: PathBuf) -> Self {
        self.certificates = Some(folder);
        self
    }

    /// The DNS names the server is reached by, each given a certificate of its own.
    pub fn set_names(&self, names: &[String]) {
        let Some(folder) = &self.certificates else { return };
        for name in names.iter().filter(|name| self.named.get(name).is_none()) {
            match self.web.named_certificate(folder, name) {
                Ok(certificate) => self.named.insert(name, certificate),
                Err(e) => log::warn!("Browser camera: no certificate for a name of this computer: {e}"),
            }
        }
    }

    /// This computer's addresses now. A new one gets the certificate made again, for connections from here on.
    pub fn set_addresses(&self, hosts: &[String]) {
        let Some(folder) = &self.certificates else { return };
        let mut looked = self.addresses.lock().unwrap_or_else(|e| e.into_inner());
        if *looked == hosts {
            return;
        }
        match self.web.certificate(folder, hosts) {
            Ok(certificate) => {
                self.named.insert("", certificate);
                *looked = hosts.to_vec();
            }
            Err(e) => log::warn!("Browser camera: no certificate for this computer's new address: {e}"),
        }
    }

    pub fn token_ok(&self, token: &str) -> bool {
        self.shared.token_ok(token)
    }

    /// What the first wrong token costs from now on.
    pub fn set_penalty(&self, step: Duration) {
        *self.shared.penalty.lock().unwrap_or_else(|e| e.into_inner()) = step;
    }

    /// A server that had to take another port moves back to its own once that's free and nothing is connected: saved
    /// links name the port. True if it moved.
    pub fn reclaim_port(&self) -> bool {
        let fell_back = self.stats().is_some_and(|s| s.fell_back);
        let busy = !self.shared.open.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
        let host = if self.host.is_empty() { "0.0.0.0" } else { self.host.as_str() };
        // Looked at before stopping, so a port that's still taken doesn't move this one to yet another
        if !fell_back || busy || TcpListener::bind((host, self.want_port)).is_err() {
            return false;
        }
        self.stop();
        self.start().is_ok()
    }

    /// How often a page is pinged and how long one that's quiet lasts, for connections from now on.
    pub fn set_timings(&self, ping_every: Duration, idle: Duration) {
        *self.shared.timings.lock().unwrap_or_else(|e| e.into_inner()) = (ping_every, idle);
    }

    pub fn start(&self) -> Result<(), String> {
        let serve = Serve { port: self.want_port, host: self.host.clone(), label: "Browser camera".into() };
        self.shared.stopped.store(false, Ordering::SeqCst);
        let server = self.web.serve_named(&self.certificate, self.named.clone(), &serve, Arc::new(Handler(self.shared.clone())))?;
        *self.server.lock().unwrap_or_else(|e| e.into_inner()) = Some(server);
        Ok(())
    }

    pub fn stop(&self) {
        if let Some(server) = self.server.lock().unwrap_or_else(|e| e.into_inner()).take() {
            server.stop();
        }
        self.shared.stopped.store(true, Ordering::SeqCst);
        self.shared.close_all(CLOSE_GOING_AWAY);
    }
}

impl Drop for BrowserServer {
    fn drop(&mut self) {
        self.stop();
    }
}
