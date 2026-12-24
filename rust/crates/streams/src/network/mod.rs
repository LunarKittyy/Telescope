//! One stream source for the standard protocols other camera apps and IP cameras speak: RTSP and HTTP (Telescope pulls from the phone
//! or camera), SRT and RTMP (the app sends to Telescope, which listens only while this source is in use). FFmpeg does the
//! reading of the first three kinds but HTTP (telescope-media) and this side holds what people add in Add a source, the texts and the status.
//! HTTP carries MJPEG and is read here (`http`, `multipart`).

mod address;
mod http;
mod multipart;
mod naming;

pub use address::{parse_http, parse_port, parse_rtsp};

use self::http::HttpError;
use self::naming::Named;
use crate::added::Added;
use crate::mic::{self, Kind, Mics};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use telescope_core::audio::{MicOf, SoundSink, SourceAudio};
use telescope_core::event::{Event, KindChoice, KindSource, SourceKindOffer};
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::media::{Codec, Media, NetworkError, NetworkNotes, NetworkStream, OpenStop, VideoFeed};
use telescope_core::host::Poster;
use telescope_core::names::tag_for;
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
/// Posted once a stream's first connection told what it's called.
const P_NAMED: &str = "named";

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
        return parse_http(text).map_err(|_| tr("Enter the camera's address, like http://192.168.1.20:8080/video."));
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
    /// The added streams as they were offered, by id.
    sources: BTreeMap<String, Arc<NetworkSource>>,
}

impl NetworkStreamPlugin {
    /// With the dev launcher's source when it asks for one.
    pub fn new(media: Arc<dyn Media>, dev: Option<NetworkStream>) -> Self {
        Self { media, added: Added::new("streams", KIND, DEV_SOURCE_ID, dev), web: None, mics: Mics::default(), poster: None, sources: BTreeMap::new() }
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
        if let Some(source) = self.sources.get(source_id).cloned() {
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
        NetworkSource { id: id.into(), mic: self.mics.of(id, &SOUND), poster: self.poster.clone(), ..NetworkSource::new(self.media.clone(), stream) }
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
                choice("rtsp", "RTSP", tr("Start an H.264 or H.265 stream and enter its address."), tr("RTSP address"), "rtsp://192.168.1.20:8554/stream"),
                listen("srt", "SRT", tr("Send H.264 or H.265 as the caller, with no passphrase."), "9000", ""),
                // Any app path and stream key is taken; a full one suits the apps that want one
                listen("rtmp", "RTMP", tr("Send H.264 or H.265 from the app to this computer."), "1935", "/live/telescope"),
                choice("http", "HTTP", tr("Take an MJPEG stream and enter its address."), tr("HTTP address"), "http://192.168.1.20:8080/video"),
            ],
            sources,
            addressable,
            ..SourceKindOffer::default()
        }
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
        let mut saved = Saved { id: crate::new_source_id(KIND), protocol: protocol.into(), address, named: Named::default() };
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
        self.register(host);
        self.announce(host);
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
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_NAMED => {
                if let (Some(id), Some(address)) = (data["id"].as_str(), data["address"].as_str()) {
                    self.name_found(host, id, address, &data["named"]);
                }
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
    /// Why the last open failed, when the sender itself has to change something.
    problem: Mutex<String>,
    /// A picture the stream refused for its size, at the open or later while it ran.
    notes: NetworkNotes,
    /// The sender's rate as the last feed found it.
    rate: crate::feed::LastRate,
    mic: Arc<mic::Mic>,
    poster: Option<Arc<dyn Poster>>,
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
            id: DEV_SOURCE_ID.into(), saved: Mutex::new(None), web: None, naming: AtomicBool::new(false), media, stream, problem: Mutex::new(String::new()), notes: NetworkNotes::default(), rate: Default::default(),
            mic: Arc::new(mic::Mic::new(&SOUND)), poster: None,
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

    /// What to tell the person once an open has failed and Telescope waits to try again.
    fn not_started(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } | NetworkStream::Http { .. } => tr("Can't reach the camera. Check that the app is still streaming."),
            _ => tr("Couldn't start reading the app's stream. Check its settings."),
        }
    }

    /// MJPEG over HTTP, read here: the pictures are JPEGs for the decoder as they come.
    fn open_http(&self, url: &str, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let (url, auth) = http::split_credentials(url);
        let opened = http::open(&url, auth, open);
        let problem = match &opened {
            Err(HttpError::Unauthorized) => tr("The camera turned down the user name or password. Check them in the stream address."),
            Err(HttpError::DigestOnly) => tr("The camera only takes a Digest login, which Telescope can't send. Switch the camera to Basic login, if it has that setting."),
            Err(HttpError::NotFound) => tr("The camera has nothing at that address. Check the path at the end of it."),
            Err(HttpError::NotMjpeg(kind)) => tr("That address sends {kind}, not MJPEG video. Telescope reads MJPEG over HTTP here.").field("kind", kind),
            Err(HttpError::NotJpeg) => tr("The picture from that address is broken or isn't a JPEG."),
            Err(HttpError::NoType) => tr("That address doesn't name the kind of file it's sending. Telescope reads MJPEG video over HTTP here."),
            Err(HttpError::Status(code)) => tr("The camera answered with an error ({code}).").field("code", code),
            Err(HttpError::Certificate) => tr("The camera's certificate isn't trusted. Use an http:// address if it has one."),
            Err(HttpError::Unreachable(_)) => self.not_started(),
            Err(HttpError::Stopped) | Ok(_) => String::new(),
        };
        *self.problem.lock().unwrap_or_else(|e| e.into_inner()) = problem;
        match opened {
            Ok(feed) => {
                self.rate.remember(feed.as_ref());
                self.find_name();
                Ok((Codec::Mjpeg, feed))
            }
            Err(HttpError::Stopped) => Err("Network stream: stopped".into()),
            Err(HttpError::Unauthorized) => Err("Network stream: the camera refused the user name or password".into()),
            Err(e) => Err(format!("Network stream: {e}")),
        }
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
        SourceAbout::found("stream", tr("Network stream"))
    }

    fn url(&self) -> String {
        address::shown(&self.stream)
    }

    fn prepare(&self, _interactive: bool) -> bool {
        true
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        open.report_waiting(&self.waiting_for());
        if let NetworkStream::Http { url } = &self.stream {
            return self.open_http(url, open);
        }
        let opened = self.media.open_network_stream(&self.stream, open, &self.notes);
        let problem = match &opened {
            Err(NetworkError::Unsupported(codec)) => tr("Telescope reads 8-bit H.264 and H.265 here. The app is sending {codec}. Switch it to one of those in its settings.").field("codec", codec),
            Err(NetworkError::WrongLogin) => tr("The camera turned down the user name or password. Check them in the stream address."),
            Err(NetworkError::PortInUse(port)) => tr("Port {port} is already used by another program. Close it or pick another port.").field("port", port),
            Err(NetworkError::Failed(_)) => self.not_started(),
            _ => String::new(),
        };
        *self.problem.lock().unwrap_or_else(|e| e.into_inner()) = problem;
        match opened {
            Ok((codec, mut feed)) => {
                self.rate.remember(feed.as_ref());
                self.find_name();
                feed.send_sound_to(Box::new(Sound { mic: self.mic.connection(), source_id: self.id.clone(), poster: self.poster.clone() }));
                Ok((codec, feed))
            }
            Err(NetworkError::Stopped) => Err("Network stream: stopped".into()),
            Err(NetworkError::Unsupported(codec)) => Err(format!("Network stream: unsupported video ({codec})")),
            Err(NetworkError::WrongLogin) => Err("Network stream: the camera refused the user name or password".into()),
            Err(NetworkError::PortInUse(port)) => Err(format!("Network stream: port {port} is already in use")),
            Err(NetworkError::Failed(why)) => Err(format!("Network stream: {why}")),
        }
    }

    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        None
    }

    fn fps(&self) -> u32 {
        self.rate.fps()
    }

    fn waiting_text(&self) -> String {
        if let Some((width, height)) = self.notes.refused_size() {
            return tr("The app is sending a picture of {width} by {height}, which is larger than Telescope takes. Lower the resolution in its settings.").field("width", width).field("height", height);
        }
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn lost_hint(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } | NetworkStream::Http { .. } => tr("Check that the app or camera is still streaming and on the same network"),
            _ => tr("Start streaming from the app"),
        }
    }
}

#[cfg(test)]
mod http_tests;
#[cfg(test)]
mod multipart_tests;
#[cfg(test)]
mod plugin_tests;
#[cfg(test)]
mod tests;
