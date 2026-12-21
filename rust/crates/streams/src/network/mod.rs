//! One stream source for the standard protocols other camera apps and IP cameras speak: RTSP (Telescope pulls from the phone
//! or camera), SRT and RTMP (the app sends to Telescope, which listens only while this source is in use). FFmpeg does the
//! reading (telescope-media) and this side holds what people add in Add a source, the texts and the status.

mod address;

pub use address::{parse_port, parse_rtsp};

use crate::added::Added;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use telescope_core::event::{Event, KindChoice, KindSource, SourceKindOffer};
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::media::{Codec, Media, NetworkError, NetworkNotes, NetworkStream, OpenStop, VideoFeed};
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

/// A stream added as a source, as the settings file keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Saved {
    id: String,
    /// "rtsp", "srt" or "rtmp".
    protocol: String,
    /// The camera's rtsp:// address (with its password), or the port listened on.
    address: String,
    /// The name carries the address or port, to tell it from the first of its protocol.
    #[serde(default)]
    numbered: bool,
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
        let name = match self.protocol.as_str() {
            "rtsp" => tr("RTSP camera"),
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
        NetworkStream::Rtsp { .. } => {
            let shown = address::shown(stream);
            let rest = shown.trim_start_matches("rtsp://");
            rest.split('/').next().unwrap_or(rest).to_string()
        }
        NetworkStream::SrtListen { port } | NetworkStream::RtmpListen { port } => port.to_string(),
    }
}

/// The line under a source's name in Sources.
fn detail(stream: &NetworkStream) -> String {
    match stream {
        NetworkStream::Rtsp { .. } => format!("RTSP \u{b7} {}", address::shown(stream)),
        NetworkStream::SrtListen { port } => tr("SRT \u{b7} port {port}").field("port", port),
        NetworkStream::RtmpListen { port } => tr("RTMP \u{b7} port {port}").field("port", port),
    }
}

/// What a stream is kept as in the settings file: the camera's address with its password, or the port.
fn address_of(stream: &NetworkStream) -> String {
    match stream {
        NetworkStream::Rtsp { url } => url.clone(),
        NetworkStream::SrtListen { port } | NetworkStream::RtmpListen { port } => port.to_string(),
    }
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
}

impl NetworkStreamPlugin {
    /// With the dev launcher's source when it asks for one.
    pub fn new(media: Arc<dyn Media>, dev: Option<NetworkStream>) -> Self {
        Self { media, added: Added::new("streams", KIND, DEV_SOURCE_ID, dev), web: None }
    }

    pub fn with_web(self, web: Arc<dyn Web>) -> Self {
        Self { web: Some(web), ..self }
    }

    fn source(&self, saved: &Saved) -> Option<Arc<NetworkSource>> {
        let stream = saved.stream().ok()?;
        let mut source = NetworkSource::new(self.media.clone(), stream);
        source.id = saved.id.clone();
        source.saved = Some(saved.clone());
        Some(Arc::new(source))
    }

    /// Offers every source there is; one offered before carries on.
    fn register(&self, host: &mut dyn Host) {
        if let Some(stream) = &self.added.dev {
            host.add_stream_source(Arc::new(NetworkSource::new(self.media.clone(), stream.clone())));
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
            sub: tr("RTSP, SRT or RTMP"),
            systems: vec!["network".into()],
            icon: "stream".into(),
            card_hint: tr("Start streaming from the app or camera."),
            choices: vec![
                choice("rtsp", "RTSP", tr("Start an H.264 stream and enter its address."), tr("RTSP address"), "rtsp://192.168.1.20:8554/stream"),
                listen("srt", "SRT", tr("Send H.264 as the caller, with no passphrase."), "9000", ""),
                // Any app path and stream key is taken; a full one suits the apps that want one
                listen("rtmp", "RTMP", tr("Send H.264 from the app to this computer."), "1935", "/live/telescope"),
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
        let numbered = self.added.saved.iter().any(|s| s.protocol == protocol);
        let saved = Saved { id: crate::new_source_id(KIND), protocol: protocol.into(), address, numbered };
        let Some(source) = self.source(&saved) else { return };
        let source_id = saved.id.clone();
        self.added.add(host, saved, source);
        self.announce(host);
        host.emit(Event::SourceAdded { source_id });
    }

    /// Change address was pressed: the step opens on what the stream has now, with its password hidden.
    fn offer_address(&self, host: &mut dyn Host, source_id: &str) {
        let Some(saved) = self.added.saved.iter().find(|s| s.id == source_id) else { return };
        let address = if saved.protocol == "rtsp" { address::with_password_hidden(&saved.address) } else { saved.address.clone() };
        host.emit(Event::SourceAddressOffered { source_id: source_id.into(), kind: KIND.into(), choice: saved.protocol.clone(), address });
    }

    /// Save on Change address: the stream keeps its id, name and settings and runs on the new address, restarting if it was running.
    fn change_address(&mut self, host: &mut dyn Host, source_id: &str, text: &str) {
        let Some(at) = self.added.saved.iter().position(|s| s.id == source_id) else { return };
        let protocol = self.added.saved[at].protocol.clone();
        let typed = if protocol == "rtsp" { address::with_password_back(text, &self.added.saved[at].address) } else { text.to_string() };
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
            self.added.saved[at].address = address;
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
            self.announce(host);
        }
    }
}

impl Plugin for NetworkStreamPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("Network stream").into(),
            about: n_("Take H.264 video from an app or camera over RTSP, SRT or RTMP.").into(),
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
    saved: Option<Saved>,
    media: Arc<dyn Media>,
    stream: NetworkStream,
    /// Why the last open failed, when the sender itself has to change something.
    problem: Mutex<String>,
    /// A picture the stream refused for its size, at the open or later while it ran.
    notes: NetworkNotes,
}

impl NetworkSource {
    fn new(media: Arc<dyn Media>, stream: NetworkStream) -> Self {
        Self { id: DEV_SOURCE_ID.into(), saved: None, media, stream, problem: Mutex::new(String::new()), notes: NetworkNotes::default() }
    }

    /// What to tell the person once an open has failed and Telescope waits to try again.
    fn not_started(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } => tr("Can't reach the camera. Check that the app is still streaming."),
            _ => tr("Couldn't start reading the app's stream. Check its settings."),
        }
    }

    fn waiting_for(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } => tr("Connecting to the camera"),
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
        true
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        open.report_waiting(&self.waiting_for());
        let opened = self.media.open_network_stream(&self.stream, open, &self.notes);
        let problem = match &opened {
            Err(NetworkError::Unsupported(codec)) => tr("Telescope reads H.264 here, 8-bit. The app is sending {codec}. Switch it to H.264 in its settings.").field("codec", codec),
            Err(NetworkError::Failed(_)) => self.not_started(),
            _ => String::new(),
        };
        *self.problem.lock().unwrap_or_else(|e| e.into_inner()) = problem;
        match opened {
            Ok(feed) => Ok((Codec::H264, feed)),
            Err(NetworkError::Stopped) => Err("Network stream: stopped".into()),
            Err(NetworkError::Unsupported(codec)) => Err(format!("Network stream: unsupported video ({codec})")),
            Err(NetworkError::Failed(why)) => Err(format!("Network stream: {why}")),
        }
    }

    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        None
    }

    fn fps(&self) -> u32 {
        30
    }

    fn waiting_text(&self) -> String {
        if let Some((width, height)) = self.notes.refused_size() {
            return tr("The app is sending a picture of {width} by {height}, which is larger than Telescope takes. Lower the resolution in its settings.").field("width", width).field("height", height);
        }
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn lost_hint(&self) -> String {
        match &self.stream {
            NetworkStream::Rtsp { .. } => tr("Check that the app or camera is still streaming and on the same network"),
            _ => tr("Start streaming from the app"),
        }
    }
}

#[cfg(test)]
mod plugin_tests;
#[cfg(test)]
mod tests;
