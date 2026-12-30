//! One stream source for the standard protocols other camera apps and IP cameras speak: RTSP and HTTP (Telescope pulls from the phone
//! or camera), SRT and RTMP (the app sends to Telescope, which listens only while this source is in use). FFmpeg does the
//! reading (telescope-media) and this side holds what people add in Add a source, the texts and the status. What comes over HTTP is
//! downloaded here (`client`, `http`, `hls`, `playlist`), and MJPEG is read here too (`multipart`). A camera at an HTTP address may have the
//! camera API (docs/development/camera-api.md), which says where its video is and gives the Camera card its controls (`camera`, `camera_api`).

mod address;
mod camera;
mod camera_api;
mod client;
mod connection;
mod finder;
mod hls;
mod http;
mod lookup;
mod multipart;
mod naming;
mod playlist;

pub use address::{parse_http, parse_port, parse_rtsp};

/// The state the Camera card gets from a camera that answers with this, for pictures of the card.
pub fn camera_state(answer: &Value) -> Option<Value> {
    camera_api::Camera::read(answer.to_string().as_bytes()).ok().map(|camera| camera.to_state())
}

use self::camera::{Control, Trouble};
use self::client::{Client, HttpError};
use self::http::Opened;
use self::naming::Named;
use crate::added::Added;
use crate::mic::{self, Kind, Mics};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use telescope_core::audio::{MicOf, SoundSink, SourceAudio};
use telescope_core::event::{Event, KindChoice, KindSource, SourceKindOffer};
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::media::{pack_camera_fit, unpack_camera_fit, Codec, FeedStopper, Media, NetworkError, NetworkNotes, NetworkStream, OpenStop, VideoFeed};
use telescope_core::host::Poster;
use telescope_core::names::{clean_name, tag_for};
use telescope_core::plugin::ConfigRejected;
use telescope_core::source::{ControlClient, Mends, SourceAbout, StreamSource};
use telescope_core::web::Web;
use telescope_core::{Host, Plugin, PluginInfo};
use url::Url;

pub const PLUGIN_NAME: &str = "network_stream";
/// The kind in Add a source; its sources' ids start with "network:".
pub const KIND: &str = "network";
/// The dev launcher's source.
const DEV_SOURCE_ID: &str = "network:stream";
/// The picture's size while Setup's canvas is Auto, for picking a quality.
const AUTO_SIZE: (u32, u32) = (1920, 1080);
/// The lowest port to listen on: the ones under it need an administrator.
const FIRST_PORT: u16 = 1024;

/// Posted with a source's id once its first sound arrives.
const P_SOUND: &str = "sound";
/// Posted once a stream's first connection told what it's called.
const P_NAMED: &str = "named";
/// Posted once a camera with the camera API answered: its source's id and address, and what it calls itself.
const P_MET: &str = "met";
/// Posted once a web page's video was found: its source's id and address, and the address found.
const P_FOUND: &str = "found";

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
    /// What it's called while nobody has named it (Connection keeps the names people type).
    #[serde(default, skip_serializing_if = "Named::is_empty")]
    named: Named,
    /// It answered as a camera with the camera API, so it isn't taken for anything else.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    camera: bool,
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
    fn new(protocol: &str, address: String) -> Saved {
        Saved { id: crate::new_source_id(KIND), protocol: protocol.into(), address, named: Named::default(), camera: false, key: Key::default() }
    }

    fn stream(&self) -> Result<NetworkStream, String> {
        entered(&self.protocol, &self.address)
    }

    fn name(&self) -> String {
        self.stream().map_or_else(|_| tr("Network stream"), |stream| self.named.shown(&stream))
    }

    /// Sets it apart from others that have its name already.
    fn tell_apart(&mut self, others: &[String]) {
        let Ok(stream) = self.stream() else { return };
        self.named.tag = tag_for(&self.named.base(&stream), &naming::hints(&stream), |name| others.iter().any(|o| o == name));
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
    /// Setup's canvas (pack_camera_fit), 0 for Auto.
    canvas: Arc<AtomicU64>,
    /// The added streams as they were offered, by id.
    sources: BTreeMap<String, Arc<NetworkSource>>,
}

impl NetworkStreamPlugin {
    /// With the dev launcher's source when it asks for one.
    pub fn new(media: Arc<dyn Media>, dev: Option<NetworkStream>) -> Self {
        Self { media, added: Added::new("streams", KIND, DEV_SOURCE_ID, dev), web: None, mics: Mics::default(), poster: None, sources: BTreeMap::new(), canvas: Arc::default() }
    }

    pub fn with_web(self, web: Arc<dyn Web>) -> Self {
        Self { web: Some(web), ..self }
    }

    /// The streams' sound, for the Microphone plugin.
    pub fn mics(&self) -> Arc<dyn SourceAudio> {
        Arc::new(self.mics.clone())
    }

    fn source(&mut self, saved: &Saved) -> Option<Arc<NetworkSource>> {
        let source = NetworkSource { saved: Mutex::new(Some(saved.clone())), web: self.web.clone(), ..self.source_at(&saved.id, saved.stream().ok()?) };
        // Its camera's controls outlive a source offered again
        let control = self.sources.get(&saved.id).map(|there| there.control.clone()).unwrap_or_default();
        let source = NetworkSource { control, ..source };
        let source = Arc::new(source);
        self.sources.insert(saved.id.clone(), source.clone());
        Some(source)
    }

    /// The names of the added streams but one.
    fn names_but(&self, source_id: &str) -> Vec<String> {
        self.added.saved.iter().filter(|s| s.id != source_id).map(Saved::name).collect()
    }

    /// The first connection told what the stream is called: it gets that name, and keeps it from then on.
    fn name_found(&mut self, host: &mut dyn Host, source_id: &str, address: &str, found: &Value) {
        let (others, Ok(found)) = (self.names_but(source_id), Named::deserialize(found)) else { return };
        let Some(saved) = self.added.saved.iter_mut().find(|s| s.id == source_id && s.address == address && !s.named.settled) else { return };
        let before = saved.name();
        let tag = std::mem::take(&mut saved.named.tag);
        saved.named = Named { tag, settled: true, ..found };
        if saved.name() != before {
            saved.tell_apart(&others);
        }
        let saved = saved.clone();
        self.tell_source(host, saved, &before);
    }

    /// A camera with the camera API answered: it's kept as one, with its name and the key it took.
    fn met(&mut self, host: &mut dyn Host, source_id: &str, address: &str, name: &str) {
        let (others, Some(source)) = (self.names_but(source_id), self.sources.get(source_id)) else { return };
        let key = Key(source.control.key());
        let Some(saved) = self.added.saved.iter_mut().find(|s| s.id == source_id && s.address == address) else { return };
        let (was, before) = (saved.clone(), saved.name());
        (saved.camera, saved.key) = (true, key);
        if !saved.named.settled {
            saved.named = Named { title: clean_name(name), settled: true, ..Named::default() };
            saved.tell_apart(&others);
        }
        if *saved != was {
            let saved = saved.clone();
            self.tell_source(host, saved, &before);
        }
    }

    /// The address was a web page and its video plays from another one: that is its address from now on. The stream carries on.
    fn video_found(&mut self, host: &mut dyn Host, source_id: &str, address: &str, found: &str) {
        let taken = self.added.saved.iter().any(|s| s.id != source_id && s.address == found);
        let Some(saved) = self.added.saved.iter_mut().find(|s| s.id == source_id && s.address == address && !taken) else { return };
        saved.address = found.into();
        let saved = saved.clone();
        if let Some(source) = self.source(&saved) {
            host.add_stream_source(source);
        }
        host.save_now();
        self.announce(host);
    }

    /// What was found out about a stream goes to its source and the settings file. `before` is the name it had.
    fn tell_source(&mut self, host: &mut dyn Host, saved: Saved, before: &str) {
        if let Some(source) = self.sources.get(&saved.id).cloned() {
            let renamed = saved.name() != before;
            *source.saved() = Some(saved);
            if renamed {
                host.add_stream_source(source);
                self.hide_names();
            }
        }
        host.schedule_save();
    }

    /// Titles and device names stay out of Copy diagnostics.
    fn hide_names(&self) {
        let names: Vec<String> = self.added.saved.iter().flat_map(|s| [s.named.title.clone(), s.named.device.clone()]).filter(|n| !n.is_empty()).collect();
        telescope_core::redact::set_hidden("stream", &names);
    }

    fn source_at(&self, id: &str, stream: NetworkStream) -> NetworkSource {
        NetworkSource { id: id.into(), mic: self.mics.of(id, &SOUND), poster: self.poster.clone(), canvas: self.canvas.clone(), ..NetworkSource::new(self.media.clone(), stream) }
    }

    /// Offers every source there is; one offered before carries on.
    fn register(&mut self, host: &mut dyn Host) {
        if let Some(stream) = &self.added.dev {
            host.add_stream_source(Arc::new(self.source_at(DEV_SOURCE_ID, stream.clone())));
        }
        for saved in self.added.saved.clone() {
            if let Some(source) = self.source(&saved) {
                host.add_stream_source(source);
            }
        }
    }

    fn offer(&self) -> SourceKindOffer {
        let srt = self.media.reads_srt();
        let mut sources: Vec<KindSource> = self.added.saved.iter()
            .filter_map(|s| Some(KindSource { id: s.id.clone(), sub: detail(&s.stream().ok()?) }))
            .collect();
        // Another port doesn't help a stream this computer can't read
        let addressable = self.added.saved.iter().filter(|s| srt || s.protocol != "srt").map(|s| s.id.clone()).collect();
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
        let mut choices = vec![
            choice("rtsp", "RTSP", tr("Start an H.264 or H.265 stream and enter its address."), tr("RTSP address"), "rtsp://192.168.1.20:8554/stream"),
            listen("srt", "SRT", tr("Send H.264 or H.265 as the caller, with no passphrase."), "9000", ""),
            // Any app path and stream key is taken; a full one suits the apps that want one
            listen("rtmp", "RTMP", tr("Send H.264 or H.265 from the app to this computer."), "1935", "/live/telescope"),
            choice("http", "HTTP", tr("Enter the address of an HLS, MPEG-TS, FLV, MP4 or MJPEG stream."), tr("HTTP address"), "http://192.168.1.20:8080/video"),
        ];
        choices.retain(|c| srt || c.id != "srt");
        SourceKindOffer {
            id: KIND.into(),
            title: tr("Network stream"),
            sub: if srt { tr("RTSP, SRT, RTMP or HTTP") } else { tr("RTSP, RTMP or HTTP") },
            systems: vec!["network".into()],
            icon: "stream".into(),
            card_hint: tr("Start streaming from the app or camera."),
            choices,
            sources,
            addressable,
            ..SourceKindOffer::default()
        }
    }

    fn read_canvas(&self, host: &dyn Host) {
        let (width, height) = host.canvas_size();
        self.canvas.store(width.zip(height).map_or(0, pack_camera_fit), Ordering::Relaxed);
    }

    fn announce(&self, host: &mut dyn Host) {
        host.emit(Event::SourceKindOffered { offer: self.offer() });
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
        let mut saved = Saved::new(protocol, address);
        saved.tell_apart(&self.names_but(""));
        let Some(source) = self.source(&saved) else { return };
        let source_id = saved.id.clone();
        self.added.add(host, saved, source);
        self.announce(host);
        host.emit(Event::SourceAdded { source_id });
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
        // Before the password is put back, which needs a whole address
        let text = if protocol == "http" { &address::with_scheme(text) } else { text };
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
            let others = self.names_but(source_id);
            let saved = &mut self.added.saved[at];
            // The old camera's key isn't the new address's to know
            if address::api_origin(&saved.address) != address::api_origin(&address) {
                (saved.camera, saved.key) = (false, Key::default());
            }
            let moved = saved.stream().ok().and_then(|s| naming::host_of(&s)) != naming::host_of(&stream);
            saved.address = address;
            if moved {
                // Its name was about the camera at the old address
                saved.named = Named::default();
                saved.tell_apart(&others);
            }
            let saved = saved.clone();
            // Another camera may have no sound
            self.mics.remove(source_id);
            if let Some(source) = self.source(&saved) {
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
            self.sources.remove(source_id);
            self.announce(host);
        }
    }
}

impl Plugin for NetworkStreamPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("Network stream").into(),
            about: if self.media.reads_srt() { n_("Take video from an app or camera over RTSP, SRT, RTMP or HTTP.") } else { n_("Take video from an app or camera over RTSP, RTMP or HTTP.") }.into(),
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
        let mut names: Vec<String> = Vec::new();
        for saved in &mut self.added.saved {
            saved.named = std::mem::take(&mut saved.named).cleaned();
            // Streams from before names were told apart
            if names.contains(&saved.name()) {
                saved.tell_apart(&names);
            }
            names.push(saved.name());
        }
        self.hide_names();
        Ok(())
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.poster = host.poster();
        self.read_canvas(host);
        self.register(host);
        self.announce(host);
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        // The saved streams and the canvas: setup() runs before the settings are loaded
        self.read_canvas(host);
        self.register(host);
        self.announce(host);
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        match event {
            Event::StreamStartBegan | Event::VcamOpened { .. } => self.read_canvas(host),
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_SOUND => {
                if let Some(source_id) = data.as_str() {
                    host.emit(Event::SourceSoundFound { source_id: source_id.into() });
                }
            }
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_NAMED => {
                if let (Some(id), Some(address)) = (data["id"].as_str(), data["address"].as_str()) {
                    self.name_found(host, id, address, &data["named"]);
                }
            }
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_MET => {
                let text = |key: &str| data[key].as_str().unwrap_or("");
                self.met(host, text("id"), text("address"), text("name"));
            }
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_FOUND => {
                let text = |key: &str| data[key].as_str().unwrap_or("");
                self.video_found(host, text("id"), text("address"), text("found"));
            }
            Event::SourceAddressEntered { kind, address, choice } if kind == KIND => self.add(host, choice, address),
            Event::SourceKindStepOpened { kind } if kind == KIND => self.announce(host),
            Event::SourceAddressRequested { source_id } => self.offer_address(host, source_id),
            Event::SourceAddressChanged { source_id, address } => self.change_address(host, source_id, address),
            Event::ForgetSourceRequested { source_id } => self.forget(host, source_id),
            _ => {}
        }
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        self.added.withdraw(host);
        host.emit(Event::SourceKindRemoved { kind: KIND.into() });
    }
}

struct NetworkSource {
    id: String,
    /// The added stream; None for the dev launcher's.
    saved: Mutex<Option<Saved>>,
    /// Asks a device for its name.
    web: Option<Arc<dyn Web>>,
    /// Finding out what the stream is called has begun.
    naming: AtomicBool,
    media: Arc<dyn Media>,
    stream: NetworkStream,
    /// Why the last open failed, and what that takes. None when nothing answered.
    problem: Mutex<(String, Option<Mends>)>,
    /// What looking for a web page's video came to, once this start did.
    looked: Mutex<Option<Trouble>>,
    /// A picture the stream refused for its size, at the open or later while it ran.
    notes: NetworkNotes,
    /// The sender's rate as the last feed found it.
    rate: crate::feed::LastRate,
    mic: Arc<mic::Mic>,
    poster: Option<Arc<dyn Poster>>,
    canvas: Arc<AtomicU64>,
    /// The controls of a camera with the camera API.
    control: Arc<Control>,
}

/// Hands one connection's sound to the source's mic.
struct Sound {
    mic: mic::Connection,
    source_id: String,
    poster: Option<Arc<dyn Poster>>,
}

impl SoundSink for Sound {
    fn wanted(&mut self) -> bool {
        self.heard(None);
        self.mic.listened()
    }

    fn push(&mut self, pcm: &[u8]) {
        self.mic.push_mono(pcm);
    }

    fn cannot_play(&mut self, codec: &str) {
        self.heard(Some(codec));
    }
}

impl Sound {
    /// Sound arrives, in a format that can't be played when one is named.
    fn heard(&self, unplayable: Option<&str>) {
        if self.mic.heard(unplayable.map(format_name)) {
            if let Some(poster) = &self.poster {
                poster.post(P_SOUND, Value::from(self.source_id.as_str()));
            }
        }
    }
}

/// A codec by the name people know it by, from FFmpeg's.
fn format_name(codec: &str) -> String {
    match codec {
        "hevc" => "H.265".into(),
        "mpeg2video" => "MPEG-2".into(),
        "mpeg4" => "MPEG-4".into(),
        "ac3" => "AC-3".into(),
        "eac3" => "E-AC-3".into(),
        // One that is refused for more than its codec already comes in words
        other if other.contains(' ') => other.into(),
        other => other.to_uppercase(),
    }
}

/// What an http(s) address that didn't open takes, None when nothing answered.
fn mends(trouble: &Trouble) -> Option<Mends> {
    Some(match trouble {
        Trouble::Http(HttpError::Unreachable(_) | HttpError::Stopped) => return None,
        Trouble::Http(HttpError::Status(500..)) | Trouble::Said(_) => Mends::Waiting,
        Trouble::Http(HttpError::Codec(_) | HttpError::Encrypted | HttpError::NoVideo) | Trouble::TooNew | Trouble::NoVideo | Trouble::Key => Mends::Person,
        Trouble::Http(_) | Trouble::NotACamera => Mends::Address,
    })
}

impl NetworkSource {
    fn new(media: Arc<dyn Media>, stream: NetworkStream) -> Self {
        Self {
            id: DEV_SOURCE_ID.into(), saved: Mutex::new(None), web: None, naming: AtomicBool::new(false), media, stream, problem: Mutex::default(), looked: Mutex::default(), notes: NetworkNotes::default(), rate: Default::default(),
            mic: Arc::new(mic::Mic::new(&SOUND)), poster: None, canvas: Arc::default(), control: Arc::default(),
        }
    }

    fn saved(&self) -> MutexGuard<'_, Option<Saved>> {
        self.saved.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The first connection got through: tells the plugin what the stream and its device call themselves, from a thread as a device takes a moment to answer.
    fn find_name(&self) {
        let (Some(saved), Some(poster)) = (self.saved().clone().filter(|s| !s.named.settled), self.poster.clone()) else { return };
        if self.naming.swap(true, Ordering::SeqCst) {
            return;
        }
        let (stream, web, origin) = (self.stream.clone(), self.web.clone(), self.notes.origin());
        let named = Named {
            title: naming::title_of(&stream, &origin.title).unwrap_or_default(), app: naming::app_of(&origin.encoder).into(),
            sender: origin.sender, settled: true, ..Named::default()
        };
        let work = move || {
            let at: Option<IpAddr> = named.sender.or_else(|| naming::host_of(&stream)?.parse().ok()).filter(|_| named.title.is_empty());
            let device = at.zip(web).and_then(|(at, web)| web.device_name(at)).unwrap_or_default();
            poster.post(P_NAMED, json!({"id": saved.id, "address": saved.address, "named": Named { device, ..named }}));
        };
        // Without a thread the name it has now stays
        let _ = std::thread::Builder::new().name("stream-name".into()).spawn(work);
    }

    /// The http(s) address, "" for a stream of another kind.
    fn http_url(&self) -> &str {
        if let NetworkStream::Http { url } = &self.stream { url } else { "" }
    }

    /// What to tell the person once an open has failed and Telescope waits to try again.
    fn not_started(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } | NetworkStream::Http { .. } => tr("Can't reach the camera. Check that the app is still streaming."),
            _ => tr("Couldn't start reading the app's stream. Check its settings."),
        }
    }

    /// Opens an http(s) address, whatever it holds.
    fn open_http(&self, url: &str, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let opened = Client::new(url).map_err(Trouble::Http).and_then(|(client, url)| {
            let stop = client.stopper();
            open.watch(move || stop.stop());
            let Some(origin) = address::api_origin(self.http_url()) else {
                return self.read(&client, &url, open).or_else(|e| self.find_video(open, e.into()));
            };
            if url.path() == camera_api::PATH || self.saved().as_ref().is_some_and(|s| s.camera) {
                return self.open_camera(&client, &origin, open);
            }
            let read = match self.read(&client, &url, open) {
                Ok(opened) => Ok(opened),
                Err(e @ (HttpError::Stopped | HttpError::Unreachable(_) | HttpError::Certificate)) => Err(e.into()),
                // Something is there but no video, so it may be a camera's address without a path
                Err(e) => self.open_camera(&client, &origin, open).map_err(|trouble| if trouble == Trouble::NotACamera { e.into() } else { trouble }),
            };
            read.or_else(|trouble| self.find_video(open, trouble))
        });
        self.set_problem(opened.as_ref().map_or_else(|trouble| (self.problem_of(trouble), mends(trouble)), |_| Default::default()));
        if let Ok((_, feed)) = &opened {
            self.rate.remember(feed.as_ref());
        }
        opened.map_err(|e| format!("Network stream: {e}"))
    }

    /// Looks for the video of an address that turned out a web page, once per start, and keeps where it was. Anything else stays the trouble it was.
    fn find_video(&self, open: &OpenStop, trouble: Trouble) -> Result<(Codec, Box<dyn VideoFeed>), Trouble> {
        if trouble != Trouble::Http(HttpError::WebPage) {
            return Err(trouble);
        }
        let looked = || self.looked.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(before) = looked().clone() {
            return Err(before);
        }
        // Asking for the camera API ended the connections of the client before
        let (client, page) = Client::new(self.http_url())?;
        let stop = client.stopper();
        open.watch(move || stop.stop());
        let found = finder::find(&client, &page, unpack_camera_fit(self.canvas.load(Ordering::Relaxed)).unwrap_or(AUTO_SIZE));
        *looked() = found.as_ref().err().filter(|_| !client.stopped()).cloned();
        let (url, opened) = found?;
        let opened = self.play(&client, opened, open)?;
        let address = client.with_login(&url, self.http_url());
        let was = self.saved().as_mut().map(|saved| (saved.id.clone(), std::mem::replace(&mut saved.address, address.clone())));
        if let (Some((id, was)), Some(poster)) = (was, &self.poster) {
            poster.post(P_FOUND, json!({"id": id, "address": was, "found": address}));
        }
        self.find_name();
        Ok(opened)
    }

    fn set_problem(&self, problem: (String, Option<Mends>)) {
        *self.problem.lock().unwrap_or_else(|e| e.into_inner()) = problem;
    }

    /// What to tell the person about an http(s) address that didn't open.
    fn problem_of(&self, trouble: &Trouble) -> String {
        let error = match trouble {
            Trouble::Http(error) => error,
            Trouble::TooNew => return tr("This camera needs a newer version of Telescope."),
            Trouble::Said(text) => return tr("The camera's message: {text}").field("text", text),
            Trouble::NoVideo => return tr("The camera gives no video address Telescope can use. It has to be on the camera itself."),
            Trouble::NotACamera | Trouble::Key => return tr("Telescope can't read the camera's answer."),
        };
        match error {
            HttpError::Unauthorized => tr("The camera turned down the user name or password. Check them in the stream address."),
            HttpError::NotFound => tr("The camera has nothing at that address. Check the path at the end of it."),
            HttpError::Codec(codec) => tr("That stream is in {codec}, which Telescope can't read. Switch it to H.264 where it's sent from.").field("codec", codec),
            HttpError::Unread(format) => tr("That address sends {format}, which Telescope can't read. Use an HLS (.m3u8) address if there is one.").field("format", format),
            HttpError::WebPage => tr("That address is a web page. Enter the address of the video itself, which often ends in /video."),
            HttpError::Recording => tr("That address is a recording, or a live stream that has ended. Telescope only plays live streams."),
            HttpError::Encrypted => tr("Telescope can't read encrypted streams."),
            HttpError::NoVideo => tr("That stream has no video."),
            HttpError::NotVideo(kind) if kind.is_empty() => tr("That address doesn't send video that Telescope can read."),
            HttpError::NotVideo(kind) => tr("That address doesn't send video that Telescope can read ({kind}).").field("kind", kind),
            HttpError::Status(code) => tr("The camera answered with an error ({code}).").field("code", code),
            HttpError::Certificate => tr("The camera's certificate isn't trusted. Use an http:// address if it has one."),
            HttpError::Unreachable(_) => self.not_started(),
            HttpError::Stopped => String::new(),
        }
    }

    /// Reads the video at an address.
    fn read(&self, client: &Client, url: &Url, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), HttpError> {
        let wanted = unpack_camera_fit(self.canvas.load(Ordering::Relaxed)).unwrap_or(AUTO_SIZE);
        let opened = self.play(client, http::open(client, url, wanted)?, open)?;
        self.find_name();
        Ok(opened)
    }

    fn play(&self, client: &Client, opened: Opened, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), HttpError> {
        let stream = match opened {
            Opened::Pictures(feed) | Opened::Still(feed) => return Ok((Codec::Mjpeg, feed)),
            Opened::Video(stream) => stream,
        };
        match self.media.open_byte_stream(stream, open, &self.notes) {
            Ok((codec, mut feed)) => {
                self.listen_to(feed.as_mut());
                Ok((codec, feed))
            }
            Err(NetworkError::Stopped) => Err(HttpError::Stopped),
            Err(NetworkError::Unsupported(codec)) => Err(HttpError::Codec(format_name(&codec))),
            Err(NetworkError::NoVideo) => Err(HttpError::NoVideo),
            Err(NetworkError::NotFound) => Err(HttpError::NotFound),
            // A part of the stream the server wouldn't give says more than what FFmpeg made of it
            Err(NetworkError::Failed(why)) => Err(client.last_error().unwrap_or(HttpError::Unreachable(why))),
            Err(_) => Err(HttpError::Unreachable("the stream didn't open".into())),
        }
    }

    /// The video of the camera with the camera API at `origin`. The connection to its controls lasts as long as the video.
    fn open_camera(&self, client: &Client, origin: &Url, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), Trouble> {
        let (saved, poster) = (self.saved().clone(), self.poster.clone());
        let key = saved.as_ref().map(|s| s.key.0.clone()).unwrap_or_default();
        let met = Box::new(move |camera: &camera_api::Camera| {
            if let (Some(saved), Some(poster)) = (&saved, &poster) {
                poster.post(P_MET, json!({"id": saved.id, "address": saved.address, "name": camera.name}));
            }
        });
        let client = client.for_camera(origin);
        let (connection, camera) = self.control.connect(&client, origin, key, || {
            let text = tr("Enter the camera's key on the Camera card");
            self.set_problem((text.clone(), Some(Mends::Person)));
            open.report_needed(&text);
        }, met)?;
        self.set_problem(Default::default());
        open.report_waiting(&self.waiting_for());
        let video = camera.video_at(origin).filter(|url| client.reaches(url)).ok_or(Trouble::NoVideo)?;
        Ok(self.read(&client.holding(connection), &video, open)?)
    }

    /// Sends the stream's sound to the source's mic.
    fn listen_to(&self, feed: &mut dyn VideoFeed) {
        feed.send_sound_to(Box::new(Sound { mic: self.mic.connection(), source_id: self.id.clone(), poster: self.poster.clone() }));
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
        self.saved().as_ref().map_or_else(|| tr("Network stream"), Saved::name)
    }

    fn about(&self) -> SourceAbout {
        SourceAbout::found("stream", tr("Network stream")).from_system("network")
    }

    fn url(&self) -> String {
        address::shown(&self.stream)
    }

    fn prepare(&self, _interactive: bool) -> bool {
        self.control.begin();
        *self.looked.lock().unwrap_or_else(|e| e.into_inner()) = None;
        true
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        if matches!(self.stream, NetworkStream::SrtListen { .. }) && !self.media.reads_srt() {
            self.set_problem((tr("This computer's version of Telescope can't receive SRT. Add an RTMP stream instead."), Some(Mends::Person)));
            return Err("Network stream: this FFmpeg has no SRT".into());
        }
        open.report_waiting(&self.waiting_for());
        if let NetworkStream::Http { url } = &self.stream {
            return self.open_http(url, open);
        }
        let opened = self.media.open_network_stream(&self.stream, open, &self.notes);
        let problem = match &opened {
            Err(NetworkError::Unsupported(codec)) => (tr("Telescope reads 8-bit H.264 and H.265 here. The app is sending {codec}. Switch it to one of those in its settings.").field("codec", format_name(codec)), Some(Mends::Person)),
            Err(NetworkError::NoVideo) => (tr("That stream has no video."), Some(Mends::Person)),
            Err(NetworkError::WrongLogin) => (self.problem_of(&HttpError::Unauthorized.into()), Some(Mends::Address)),
            Err(NetworkError::NotFound) => (self.problem_of(&HttpError::NotFound.into()), Some(Mends::Address)),
            Err(NetworkError::PortInUse(port)) => (tr("Port {port} is already used by another program. Close it or pick another port.").field("port", port), Some(Mends::Address)),
            // An app that sends did get through, a camera that is asked didn't
            Err(NetworkError::Failed(_)) => (self.not_started(), (!matches!(self.stream, NetworkStream::Rtsp { .. })).then_some(Mends::Waiting)),
            _ => Default::default(),
        };
        self.set_problem(problem);
        match opened {
            Ok((codec, mut feed)) => {
                self.rate.remember(feed.as_ref());
                self.find_name();
                self.listen_to(feed.as_mut());
                Ok((codec, feed))
            }
            Err(NetworkError::Stopped) => Err("Network stream: stopped".into()),
            Err(NetworkError::Unsupported(codec)) => Err(format!("Network stream: unsupported video ({codec})")),
            Err(NetworkError::NoVideo) => Err("Network stream: the stream has no video".into()),
            Err(NetworkError::WrongLogin) => Err("Network stream: the camera refused the user name or password".into()),
            Err(NetworkError::NotFound) => Err("Network stream: nothing at that path".into()),
            Err(NetworkError::PortInUse(port)) => Err(format!("Network stream: port {port} is already in use")),
            Err(NetworkError::Failed(why)) => Err(format!("Network stream: {why}")),
        }
    }

    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        address::api_origin(self.http_url()).map(|_| Box::new(camera::Card(self.control.clone())) as Box<dyn ControlClient>)
    }

    fn fps(&self) -> u32 {
        self.rate.fps()
    }

    fn waiting_text(&self) -> String {
        if let Some((width, height)) = self.notes.refused_size() {
            return tr("The app is sending a picture of {width} by {height}, which is larger than Telescope takes. Lower the resolution in its settings.").field("width", width).field("height", height);
        }
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).0.clone()
    }

    fn trouble(&self) -> Option<telescope_core::source::Trouble> {
        let mends = if self.notes.refused_size().is_some() { Mends::Person } else { self.problem.lock().unwrap_or_else(|e| e.into_inner()).1? };
        Some(telescope_core::source::Trouble { text: self.waiting_text(), mends })
    }

    fn lost_hint(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } | NetworkStream::Http { .. } => tr("Check that the app or camera is still streaming and on the same network"),
            _ => tr("Start streaming from the app"),
        }
    }
}

#[cfg(test)]
mod camera_tests;
#[cfg(test)]
mod client_tests;
#[cfg(test)]
mod finder_tests;
#[cfg(test)]
mod hls_tests;
#[cfg(test)]
mod http_tests;
#[cfg(test)]
mod multipart_tests;
#[cfg(test)]
mod plugin_tests;
#[cfg(test)]
mod tests;
