//! One stream source for the standard protocols other camera apps and IP cameras speak: RTSP and HTTP (Telescope pulls from the phone
//! or camera), SRT and RTMP (the app sends to Telescope, which listens only while this source is in use). FFmpeg does the
//! reading of the first three kinds but HTTP (telescope-media) and this side holds what people add in Add a source, the texts and the status.
//! HTTP carries MJPEG and is read here (`http`, `multipart`). A camera at an HTTP address may also have Telescope's camera API, which says
//! where its video is and gives it controls on the Camera card (`camera`, `camera_api`).

mod address;
mod camera;
mod camera_api;
mod http;
mod multipart;

/// The state the Camera card gets from a camera that answers with this, for pictures of the card.
pub fn camera_state(answer: &Value) -> Option<Value> {
    camera_api::Camera::read(answer.to_string().as_bytes()).ok().map(|camera| camera.to_state())
}

pub use address::{parse_http, parse_port, parse_rtsp};

use self::http::HttpError;
use self::camera::{Control, Trouble};
use crate::added::Added;
use crate::discovery::{self, Found};
use crate::mic::{self, Kind, Mics};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use telescope_core::audio::{MicOf, SoundSink, SourceAudio};
use telescope_core::event::{Event, FoundSource, KindChoice, KindSource, SourceKindOffer};
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::media::{Codec, Media, NetworkError, NetworkNotes, NetworkStream, OpenStop, VideoFeed};
use telescope_core::host::Poster;
use telescope_core::names::clean_name;
use telescope_core::plugin::ConfigRejected;
use telescope_core::source::{ControlClient, SourceAbout, StreamSource};
use telescope_core::web::Web;
use telescope_core::{Host, Plugin, PluginInfo};

pub const PLUGIN_NAME: &str = "network_stream";
/// The kind in Add a source; its sources' ids start with "network:".
pub const KIND: &str = "network";
/// The dev launcher's source.
const DEV_SOURCE_ID: &str = "network:stream";
/// The lowest port to listen on: the ones under it need an administrator.
const FIRST_PORT: u16 = 1024;

/// Posted with a source's id once its first sound arrives.
const P_SOUND: &str = "sound";
/// Posted with the cameras that announce themselves now.
const P_FOUND: &str = "found";
/// Posted once a camera with the API answered: its source's id, name and address.
const P_MET: &str = "met";

/// A stream's own sound. Whether there's any shows once some arrived.
static SOUND: Kind = Kind { key: "network://wifi/audio", mic_of: MicOf::Stream, once_heard: true, silent: |_| tr("No sound is coming from the stream") };

/// A stream added as a source, as the settings file keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Saved {
    id: String,
    /// "rtsp", "srt", "rtmp" or "http".
    protocol: String,
    /// The camera's rtsp:// or http(s):// address (with its password), or the port listened on.
    address: String,
    /// The name carries the address or port, to tell it from the first of its protocol.
    #[serde(default)]
    numbered: bool,
    /// What a camera with the API calls itself, "" for any other source.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    camera: String,
    /// The name it announces itself by, so a new address is followed; "" when the address was typed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    announced: String,
    /// The key it asked for. It only ever goes to `address`.
    #[serde(default, skip_serializing_if = "Key::is_empty")]
    key: Key,
}

/// A camera's key, which no log or error text can show.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Key(String);

impl Key {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.is_empty() { "no key" } else { "<key>" })
    }
}

impl crate::added::Saved for Saved {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Saved {
    fn stream(&self) -> Result<NetworkStream, String> {
        entered(&self.protocol, &self.address)
    }

    fn new(protocol: &str, address: String, numbered: bool) -> Saved {
        Saved { id: crate::new_source_id(KIND), protocol: protocol.into(), address, numbered, camera: String::new(), announced: String::new(), key: Key::default() }
    }

    fn name(&self) -> String {
        if !self.camera.is_empty() {
            return self.camera.clone();
        }
        let name = match self.protocol.as_str() {
            "rtsp" => tr("RTSP camera"),
            "http" => tr("HTTP camera"),
            "srt" => tr("SRT stream"),
            _ => tr("RTMP stream"),
        };
        match self.stream() {
            Ok(stream) if self.numbered => format!("{name} ({})", told_apart(&stream)),
            _ => name,
        }
    }
}

/// The part of the address that tells two sources of one protocol apart.
fn told_apart(stream: &NetworkStream) -> String {
    match stream {
        NetworkStream::Rtsp { .. } | NetworkStream::Http { .. } => {
            let shown = address::shown(stream);
            let rest = shown.split_once("://").map_or(shown.as_str(), |(_, rest)| rest);
            rest.split('/').next().unwrap_or(rest).to_string()
        }
        NetworkStream::SrtListen { port } | NetworkStream::RtmpListen { port } => port.to_string(),
    }
}

/// The line under a source's name in Sources.
fn detail(stream: &NetworkStream) -> String {
    match stream {
        NetworkStream::Rtsp { .. } => format!("RTSP \u{b7} {}", address::shown(stream)),
        NetworkStream::Http { .. } => format!("HTTP \u{b7} {}", address::shown(stream).split_once("://").map_or("", |(_, rest)| rest)),
        NetworkStream::SrtListen { port } => tr("SRT \u{b7} port {port}").field("port", port),
        NetworkStream::RtmpListen { port } => tr("RTMP \u{b7} port {port}").field("port", port),
    }
}

/// What a stream is kept as in the settings file: the camera's address with its password, or the port.
fn address_of(stream: &NetworkStream) -> String {
    match stream {
        NetworkStream::Rtsp { url } | NetworkStream::Http { url } => url.clone(),
        NetworkStream::SrtListen { port } | NetworkStream::RtmpListen { port } => port.to_string(),
    }
}

/// Whether the protocol's address can carry a password.
fn takes_login(protocol: &str) -> bool {
    matches!(protocol, "rtsp" | "http")
}

/// What someone entered on the kind's step, if it can be used, or why not in their language.
fn entered(protocol: &str, text: &str) -> Result<NetworkStream, String> {
    if protocol == "rtsp" {
        return parse_rtsp(text).map_err(|_| {
            if text.trim_start().to_ascii_lowercase().starts_with("rtsps:") {
                tr("Encrypted RTSP (rtsps://) isn't supported. Use an address that starts with rtsp://.")
            } else {
                tr("Enter the camera's address, like rtsp://192.168.1.20:8554/stream.")
            }
        });
    }
    if protocol == "http" {
        return parse_http(&address::with_scheme(text)).map_err(|_| tr("Enter the camera's address, like http://192.168.1.20:8080/video."));
    }
    let port = parse_port(text).ok().filter(|p| *p >= FIRST_PORT).ok_or_else(|| tr("Enter a port number from 1024 to 65535."))?;
    match protocol {
        "srt" => Ok(NetworkStream::SrtListen { port }),
        "rtmp" => Ok(NetworkStream::RtmpListen { port }),
        _ => Err(tr("Enter a port number from 1024 to 65535.")),
    }
}

pub struct NetworkStreamPlugin {
    media: Arc<dyn Media>,
    added: Added<Saved, NetworkStream>,
    /// This computer's addresses, for where an SRT or RTMP app sends to; none shown without it.
    web: Option<Arc<dyn Web>>,
    /// Each source's sound.
    mics: Mics,
    /// Reaches this plugin from the streams' threads, once it's set up.
    poster: Option<Arc<dyn Poster>>,
    /// Each source's camera controls, which outlive a source offered again.
    controls: Mutex<BTreeMap<String, Arc<Control>>>,
    /// The cameras announcing themselves now, shared with the sources.
    seen: Seen,
    discover: bool,
    /// Stops the thread watching for announcements.
    watching: Option<discovery::Watcher>,
}

type Seen = Arc<Mutex<Vec<Found>>>;

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The address of a camera that announced itself.
fn origin_of(found: &Found) -> String {
    format!("http://{}", std::net::SocketAddr::new(found.address, found.port))
}

impl NetworkStreamPlugin {
    /// With the dev launcher's source when it asks for one.
    pub fn new(media: Arc<dyn Media>, dev: Option<NetworkStream>) -> Self {
        Self {
            media, added: Added::new("streams", KIND, DEV_SOURCE_ID, dev), web: None, mics: Mics::default(), poster: None, controls: Mutex::default(), seen: Seen::default(),
            discover: false, watching: None,
        }
    }

    /// Looking for cameras that announce themselves on the network.
    pub fn with_discovery(self) -> Self {
        Self { discover: true, ..self }
    }

    pub fn with_web(self, web: Arc<dyn Web>) -> Self {
        Self { web: Some(web), ..self }
    }

    /// The streams' sound, for the Microphone plugin.
    pub fn mics(&self) -> Arc<dyn SourceAudio> {
        Arc::new(self.mics.clone())
    }

    fn source(&self, saved: &Saved) -> Option<Arc<NetworkSource>> {
        let source = NetworkSource { saved: Some(saved.clone()), ..self.source_at(&saved.id, saved.stream().ok()?) };
        Some(Arc::new(source))
    }

    fn source_at(&self, id: &str, stream: NetworkStream) -> NetworkSource {
        NetworkSource { id: id.into(), mic: self.mics.of(id, &SOUND), poster: self.poster.clone(), seen: self.seen.clone(),
                        control: locked(&self.controls).entry(id.into()).or_default().clone(), ..NetworkSource::new(self.media.clone(), stream) }
    }

    /// Offers every source there is; one offered before carries on.
    fn register(&self, host: &mut dyn Host) {
        if let Some(stream) = &self.added.dev {
            host.add_stream_source(Arc::new(self.source_at(DEV_SOURCE_ID, stream.clone())));
        }
        for source in self.added.saved.iter().filter_map(|s| self.source(s)) {
            host.add_stream_source(source);
        }
    }

    fn offer(&self) -> SourceKindOffer {
        let mut sources: Vec<KindSource> = self.added.saved.iter()
            .filter_map(|s| Some(KindSource { id: s.id.clone(), sub: detail(&s.stream().ok()?) }))
            .collect();
        let addressable = self.added.saved.iter().map(|s| s.id.clone()).collect();
        sources.extend(self.added.dev.as_ref().map(|stream| KindSource { id: DEV_SOURCE_ID.into(), sub: detail(stream) }));
        // The best of this computer's addresses, looked up each time the step opens
        let ip = self.web.as_ref().and_then(|w| w.addresses().into_iter().next());
        let choice = |id: &str, title: &str, how_to: String, field_label: String, placeholder: &str| KindChoice {
            id: id.into(), title: title.into(), how_to, field_label, placeholder: placeholder.into(), ..KindChoice::default()
        };
        // A port starts at the usual one, with the address the app sends to under it
        let listen = |id: &str, title: &str, how_to: String, port: &str, path: &str| KindChoice {
            value: port.into(),
            send_to: ip.as_ref().map_or_else(String::new, |ip| format!("{id}://{ip}:{{entered}}{path}")),
            ..choice(id, title, how_to, tr("Port to listen on"), port)
        };
        SourceKindOffer {
            id: KIND.into(),
            title: tr("Network stream"),
            sub: tr("RTSP, SRT, RTMP or HTTP"),
            systems: vec!["network".into()],
            icon: "stream".into(),
            card_hint: tr("Start streaming from the app or camera."),
            choices: vec![
                choice("rtsp", "RTSP", tr("Start an H.264 stream and enter its address."), tr("RTSP address"), "rtsp://192.168.1.20:8554/stream"),
                listen("srt", "SRT", tr("Send H.264 as the caller, with no passphrase."), "9000", ""),
                // Any app path and stream key is taken; a full one suits the apps that want one
                listen("rtmp", "RTMP", tr("Send H.264 from the app to this computer."), "1935", "/live/telescope"),
                choice("http", "HTTP", tr("Take an MJPEG stream and enter its address."), tr("HTTP address"), "http://192.168.1.20:8080/video"),
            ],
            sources,
            addressable,
            ..SourceKindOffer::default()
        }
    }

    fn announce(&self, host: &mut dyn Host) {
        // Cameras are named after rooms and people, which stay out of Copy diagnostics
        let names: Vec<String> = self.added.saved.iter().flat_map(|s| [s.camera.clone(), s.announced.clone()]).chain(locked(&self.seen).iter().map(|f| f.name.clone()))
            .filter(|n| !n.is_empty()).collect();
        telescope_core::redact::set_hidden(KIND, &names);
        host.emit(Event::SourceKindOffered { offer: self.offer() });
        host.emit(Event::FoundKindSources { kind: KIND.into(), sources: self.found() });
    }

    /// The cameras announcing themselves that aren't added yet.
    fn found(&self) -> Vec<FoundSource> {
        locked(&self.seen).iter()
            .filter(|f| !self.added.saved.iter().any(|s| s.announced == f.name || address::api_origin(&s.address) == Some(origin_of(f).as_str())))
            .map(|f| FoundSource { id: format!("{KIND}:{}", f.name), name: f.name.clone(), kind: tr("Network camera"), address: f.address.to_string(), icon: "video".into() })
            .collect()
    }

    fn add_found(&mut self, host: &mut dyn Host, source_id: &str) {
        let found = source_id.strip_prefix("network:").and_then(|name| locked(&self.seen).iter().find(|f| f.name == name).cloned());
        let Some(found) = found.filter(|f| parse_http(&origin_of(f)).is_ok()) else { return };
        let saved = Saved { camera: found.name.clone(), announced: found.name.clone(), ..Saved::new("http", origin_of(&found), false) };
        self.keep(host, saved);
    }

    /// Saves a new source, offers it and says it's there.
    fn keep(&mut self, host: &mut dyn Host, saved: Saved) {
        let Some(source) = self.source(&saved) else { return };
        let source_id = saved.id.clone();
        self.added.add(host, saved, source);
        self.announce(host);
        host.emit(Event::SourceAdded { source_id });
    }

    /// A camera with the API answered: its name, the address it's at now and the key it took are what to start from next time.
    fn met(&mut self, host: &mut dyn Host, source_id: &str, name: &str, origin: &str) {
        let key = locked(&self.controls).get(source_id).map(|c| Key(c.key())).unwrap_or_default();
        let Some(at) = self.added.saved.iter().position(|s| s.id == source_id) else { return };
        let saved = &self.added.saved[at];
        // An answer from before Change address says nothing about the new one
        let followed = locked(&self.seen).iter().any(|f| !saved.announced.is_empty() && f.name == saved.announced && origin_of(f) == origin);
        if address::api_origin(&saved.address) != Some(origin) && !followed {
            return;
        }
        let camera = if name.is_empty() { saved.camera.clone() } else { clean_name(name) };
        let now = Saved { camera, address: origin.into(), key, ..saved.clone() };
        if now == *saved {
            return;
        }
        self.added.saved[at] = now;
        if let Some(source) = self.source(&self.added.saved[at]) {
            host.add_stream_source(source);
        }
        host.save_now();
        self.announce(host);
    }

    fn add(&mut self, host: &mut dyn Host, protocol: &str, text: &str) {
        let stream = match entered(protocol, text) {
            Ok(stream) => stream,
            Err(text) => return host.emit(Event::SourceRefused { kind: KIND.into(), text }),
        };
        if let Some(there) = self.added.saved.iter().find(|s| s.stream().as_ref() == Ok(&stream)) {
            return host.emit(Event::SourceAdded { source_id: there.id.clone() });
        }
        let address = address_of(&stream);
        let numbered = self.added.saved.iter().any(|s| s.protocol == protocol);
        self.keep(host, Saved::new(protocol, address, numbered));
    }

    /// Change address was pressed: the step opens on what the stream has now, with its password hidden.
    fn offer_address(&self, host: &mut dyn Host, source_id: &str) {
        let Some(saved) = self.added.saved.iter().find(|s| s.id == source_id) else { return };
        let address = if takes_login(&saved.protocol) { address::with_password_hidden(&saved.address) } else { saved.address.clone() };
        host.emit(Event::SourceAddressOffered { source_id: source_id.into(), kind: KIND.into(), choice: saved.protocol.clone(), address });
    }

    /// Save on Change address: the stream keeps its id, name and settings and runs on the new address, restarting if it was running.
    fn change_address(&mut self, host: &mut dyn Host, source_id: &str, text: &str) {
        let Some(at) = self.added.saved.iter().position(|s| s.id == source_id) else { return };
        let protocol = self.added.saved[at].protocol.clone();
        let typed = if takes_login(&protocol) { address::with_password_back(text, &self.added.saved[at].address) } else { text.to_string() };
        let refuse = |host: &mut dyn Host, text: String| host.emit(Event::SourceRefused { kind: KIND.into(), text });
        let stream = match entered(&protocol, &typed) {
            Ok(stream) => stream,
            Err(text) => return refuse(host, text),
        };
        if self.added.saved.iter().any(|s| s.id != source_id && s.stream().as_ref() == Ok(&stream)) {
            return refuse(host, tr("Another network stream already uses this address."));
        }
        let address = address_of(&stream);
        if self.added.saved[at].address != address {
            let saved = &mut self.added.saved[at];
            // The old camera's key isn't the new address's to know
            if address::api_origin(&saved.address) != address::api_origin(&address) {
                (saved.key, saved.camera, saved.announced) = (Key::default(), String::new(), String::new());
            }
            saved.address = address;
            // Another camera may have no sound
            self.mics.remove(source_id);
            if let Some(source) = self.source(&self.added.saved[at]) {
                host.add_stream_source(source);
            }
            host.save_now();
            if host.is_streaming_from(Some(source_id)) {
                host.reconnect_source(source_id);
            }
            self.announce(host);
        }
        host.emit(Event::SourceEdited { source_id: source_id.into() });
    }

    fn forget(&mut self, host: &mut dyn Host, source_id: &str) {
        if self.added.forget(host, source_id) {
            self.mics.remove(source_id);
            locked(&self.controls).remove(source_id);
            self.announce(host);
        }
    }
}

impl Plugin for NetworkStreamPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("Network stream").into(),
            about: n_("Take video from an app or camera over RTSP, SRT, RTMP or HTTP.").into(),
            when_off: n_("Network streams are removed from Add a source and the source picker.").into(),
            category: "sources".into(),
            icon: "stream".into(),
            lab: true,
            ..PluginInfo::default()
        }
    }

    fn get_config(&self) -> Value {
        self.added.config()
    }

    fn set_config(&mut self, config: &Value) -> Result<(), ConfigRejected> {
        self.added.load(config);
        self.added.saved.retain(|s| s.stream().is_ok());
        Ok(())
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.poster = host.poster();
        self.register(host);
        self.announce(host);
        if let Some(poster) = self.poster.clone().filter(|_| self.discover) {
            self.watching = discovery::watch(discovery::CAMERAS, move |found| poster.post(P_FOUND, json!(found)));
        }
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        // The saved streams: setup() runs before the settings are loaded
        self.register(host);
        self.announce(host);
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        match event {
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_SOUND => {
                if let Some(source_id) = data.as_str() {
                    host.emit(Event::SourceSoundFound { source_id: source_id.into() });
                }
            }
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_FOUND => {
                if let Ok(found) = serde_json::from_value(data.clone()) {
                    *locked(&self.seen) = found;
                    self.announce(host);
                }
            }
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_MET => {
                let text = |key: &str| data[key].as_str().unwrap_or("");
                self.met(host, text("id"), text("name"), text("origin"));
            }
            Event::FoundSourceAdded { source_id } => self.add_found(host, source_id),
            Event::SourceAddressEntered { kind, address, choice } if kind == KIND => self.add(host, choice, address),
            Event::SourceKindStepOpened { kind } if kind == KIND => self.announce(host),
            Event::SourceAddressRequested { source_id } => self.offer_address(host, source_id),
            Event::SourceAddressChanged { source_id, address } => self.change_address(host, source_id, address),
            Event::ForgetSourceRequested { source_id } => self.forget(host, source_id),
            _ => {}
        }
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        self.watching = None;
        self.added.withdraw(host);
        host.emit(Event::SourceKindRemoved { kind: KIND.into() });
    }
}

struct NetworkSource {
    id: String,
    /// The added stream; None for the dev launcher's.
    saved: Option<Saved>,
    media: Arc<dyn Media>,
    stream: NetworkStream,
    /// Why the last open failed, when the sender itself has to change something.
    problem: Mutex<String>,
    /// A picture the stream refused for its size, at the open or later while it ran.
    notes: NetworkNotes,
    /// The sender's rate as the last feed found it.
    rate: crate::feed::LastRate,
    mic: Arc<mic::Mic>,
    poster: Option<Arc<dyn Poster>>,
    control: Arc<Control>,
    seen: Seen,
}

/// Hands one connection's sound to the source's mic.
struct Sound {
    mic: mic::Connection,
    source_id: String,
    poster: Option<Arc<dyn Poster>>,
}

impl SoundSink for Sound {
    fn wanted(&mut self) -> bool {
        if self.mic.heard() {
            if let Some(poster) = &self.poster {
                poster.post(P_SOUND, Value::from(self.source_id.as_str()));
            }
        }
        self.mic.listened()
    }

    fn push(&mut self, pcm: &[u8]) {
        self.mic.push_mono(pcm);
    }
}

impl NetworkSource {
    fn new(media: Arc<dyn Media>, stream: NetworkStream) -> Self {
        Self {
            id: DEV_SOURCE_ID.into(), saved: None, media, stream, problem: Mutex::new(String::new()), notes: NetworkNotes::default(), rate: Default::default(),
            mic: Arc::new(mic::Mic::new(&SOUND)), poster: None, control: Arc::default(), seen: Seen::default(),
        }
    }

    /// What to tell the person once an open has failed and Telescope waits to try again.
    fn not_started(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } | NetworkStream::Http { .. } => tr("Can't reach the camera. Check that the app is still streaming."),
            _ => tr("Couldn't start reading the app's stream. Check its settings."),
        }
    }

    /// MJPEG over HTTP, read here: the pictures are JPEGs for the decoder as they come.
    fn open_http(&self, url: &str, with: http::Request, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let (url, login) = http::split_credentials(url);
        let opened = http::open(&url, http::Request { auth: with.auth.clone().or(login), ..with }, open);
        let problem = match &opened {
            Err(HttpError::Unauthorized) => tr("The camera turned down the user name or password. Check them in the stream address."),
            Err(HttpError::NotFound) => tr("The camera has nothing at that address. Check the path at the end of it."),
            Err(HttpError::NotMjpeg(kind)) => tr("That address sends {kind}, not MJPEG video. Telescope reads MJPEG over HTTP here.").field("kind", kind),
            Err(HttpError::Status(code)) => tr("The camera answered with an error ({code}).").field("code", code),
            Err(HttpError::Certificate) => tr("The camera's certificate isn't trusted. Use an http:// address if it has one."),
            Err(HttpError::Unreachable(_)) => self.not_started(),
            Err(HttpError::Stopped) | Ok(_) => String::new(),
        };
        *locked(&self.problem) = problem;
        match opened {
            Ok(feed) => {
                self.rate.remember(feed.as_ref());
                Ok((Codec::Mjpeg, feed))
            }
            Err(HttpError::Stopped) => Err("Network stream: stopped".into()),
            Err(HttpError::Unauthorized) => Err("Network stream: the camera refused the user name or password".into()),
            Err(e) => Err(format!("Network stream: {e}")),
        }
    }

    /// Where the camera is now, with the key if that's where it was entered for. A camera that moved asks again: anything can take its name.
    fn camera_at(&self, typed: &str) -> (String, String) {
        let Some(saved) = &self.saved else { return (typed.into(), String::new()) };
        let now = locked(&self.seen).iter().find(|f| !saved.announced.is_empty() && f.name == saved.announced).map_or_else(|| typed.to_string(), origin_of);
        let key = if now == typed { saved.key.0.clone() } else { String::new() };
        (now, key)
    }

    /// A camera with Telescope's camera API at `typed`; None when there's something else, which is then opened as the MJPEG it may be.
    fn open_camera(&self, typed: &str, explicit: bool, open: &OpenStop) -> Option<Result<(Codec, Box<dyn VideoFeed>), String>> {
        let (origin, key) = self.camera_at(typed);
        let (id, poster, at) = (self.id.clone(), self.poster.clone(), origin.clone());
        let met = Box::new(move |camera: &camera_api::Camera| {
            if let Some(poster) = &poster {
                poster.post(P_MET, json!({"id": id, "name": camera.name, "origin": at}));
            }
        });
        let asks_key = || open.report_waiting(&tr("Enter the camera's key on the Camera card"));
        let refused = |text: String, why: &str| {
            *locked(&self.problem) = text;
            Some(Err(format!("Network stream: {why}")))
        };
        let (connection, camera, place) = match self.control.connect(&origin, key, open, asks_key, met) {
            Ok(connected) => connected,
            Err(Trouble::NotACamera) if !explicit => return None,
            Err(Trouble::Stopped) => return refused(String::new(), "stopped"),
            Err(Trouble::Unreachable(why)) => return refused(self.not_started(), &why),
            Err(Trouble::Certificate) => return refused(tr("The camera's certificate isn't trusted. Use an http:// address if it has one."), "the certificate isn't trusted"),
            Err(Trouble::TooNew) => return refused(tr("This camera needs a newer version of Telescope."), "the camera API is a later version"),
            Err(Trouble::Said(text)) => return refused(tr("The camera says: {text}").field("text", text), "the camera answered with an error"),
            Err(Trouble::NotACamera | Trouble::Key) => return refused(tr("Telescope can't read what the camera says about itself."), "the answer isn't the camera API's"),
        };
        open.report_waiting(&self.waiting_for());
        let opened = match camera.video_at(&place.origin) {
            Some(NetworkStream::Http { url }) => {
                let (url, host) = place.pinned(&url);
                self.open_http(&url, http::Request { auth: camera::bearer(&self.control.key()), host, stay: true }, open)
            }
            Some(NetworkStream::Rtsp { url }) => self.open_media(&NetworkStream::Rtsp { url: place.pinned(&url).0 }, open),
            _ => return refused(tr("The camera gives no video address Telescope can use. It has to be on the camera itself, over HTTP or RTSP."), "no usable video address"),
        };
        Some(opened.map(|(codec, feed)| (codec, Box::new(camera::WithControls { feed, _connection: connection }) as Box<dyn VideoFeed>)))
    }

    fn waiting_for(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } | NetworkStream::Http { .. } => tr("Connecting to the camera"),
            NetworkStream::SrtListen { port } => tr("Waiting for the app to send SRT to port {port}").field("port", port),
            NetworkStream::RtmpListen { port } => tr("Waiting for the app to send RTMP to port {port}").field("port", port),
        }
    }
}

impl StreamSource for NetworkSource {
    fn id(&self) -> String {
        self.id.clone()
    }

    fn name(&self) -> String {
        self.saved.as_ref().map_or_else(|| tr("Network stream"), Saved::name)
    }

    fn about(&self) -> SourceAbout {
        SourceAbout::found("stream", tr("Network stream"))
    }

    fn url(&self) -> String {
        address::shown(&self.stream)
    }

    fn prepare(&self, _interactive: bool) -> bool {
        self.control.begin();
        true
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        open.report_waiting(&self.waiting_for());
        let NetworkStream::Http { url } = &self.stream else { return self.open_media(&self.stream, open) };
        if let Some(origin) = address::api_origin(url) {
            // One that has answered as a camera before, or was typed with the API's path, isn't taken for anything else
            let explicit = url.contains(camera_api::PATH) || self.saved.as_ref().is_some_and(|s| !s.camera.is_empty());
            if let Some(opened) = self.open_camera(origin, explicit, open) {
                return opened;
            }
        }
        self.open_http(url, http::Request::default(), open)
    }

    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        let NetworkStream::Http { url } = &self.stream else { return None };
        address::api_origin(url).map(|_| Box::new(camera::Client(self.control.clone())) as Box<dyn ControlClient>)
    }

    fn fps(&self) -> u32 {
        self.rate.fps()
    }

    fn waiting_text(&self) -> String {
        if let Some((width, height)) = self.notes.refused_size() {
            return tr("The app is sending a picture of {width} by {height}, which is larger than Telescope takes. Lower the resolution in its settings.").field("width", width).field("height", height);
        }
        locked(&self.problem).clone()
    }

    fn lost_hint(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } | NetworkStream::Http { .. } => tr("Check that the app or camera is still streaming and on the same network"),
            _ => tr("Start streaming from the app"),
        }
    }
}

impl NetworkSource {
    /// RTSP, SRT and RTMP, which FFmpeg reads.
    fn open_media(&self, stream: &NetworkStream, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let opened = self.media.open_network_stream(stream, open, &self.notes);
        let problem = match &opened {
            Err(NetworkError::Unsupported(codec)) => tr("Telescope reads H.264 here, 8-bit. The app is sending {codec}. Switch it to H.264 in its settings.").field("codec", codec),
            Err(NetworkError::WrongLogin) => tr("The camera turned down the user name or password. Check them in the stream address."),
            Err(NetworkError::PortInUse(port)) => tr("Port {port} is already used by another program. Close it or pick another port.").field("port", port),
            Err(NetworkError::Failed(_)) => self.not_started(),
            _ => String::new(),
        };
        *locked(&self.problem) = problem;
        match opened {
            Ok(mut feed) => {
                self.rate.remember(feed.as_ref());
                feed.send_sound_to(Box::new(Sound { mic: self.mic.connection(), source_id: self.id.clone(), poster: self.poster.clone() }));
                Ok((Codec::H264, feed))
            }
            Err(NetworkError::Stopped) => Err("Network stream: stopped".into()),
            Err(NetworkError::Unsupported(codec)) => Err(format!("Network stream: unsupported video ({codec})")),
            Err(NetworkError::WrongLogin) => Err("Network stream: the camera refused the user name or password".into()),
            Err(NetworkError::PortInUse(port)) => Err(format!("Network stream: port {port} is already in use")),
            Err(NetworkError::Failed(why)) => Err(format!("Network stream: {why}")),
        }
    }
}

#[cfg(test)]
mod camera_tests;
#[cfg(test)]
mod http_tests;
#[cfg(test)]
mod multipart_tests;
#[cfg(test)]
mod plugin_tests;
#[cfg(test)]
mod tests;
