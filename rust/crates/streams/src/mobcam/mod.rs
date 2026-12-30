//! Moblin's Mobcam stream as a source. The phone listens on a port, on its loopback address only, so it is reached over
//! the cable through usbmuxd.

mod feed;
mod protocol;
mod sound;

use crate::added::Added;
use crate::cable::{self, unused, Cabled, Cables};
use crate::mic::{self, Kind, Mics};
use telescope_core::socket::DeadlineSocket;
use crate::usbmux;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::audio::{MicOf, SourceAudio};
use telescope_core::event::{Event, KindSource, SourceKindOffer};
use telescope_core::host::Poster;
use telescope_core::i18n::{n_, tr};
use telescope_core::media::{Codec, Media, OpenStop, VideoFeed};
use telescope_core::names::clean_name;
use telescope_core::plugin::ConfigRejected;
use telescope_core::source::{ControlClient, Mends, SourceAbout, StreamSource, Trouble};
use telescope_core::{Host, Plugin, PluginInfo, Value};

/// Moblin's default; it listens on whichever port its `mobcam://localhost:PORT` stream URL names.
pub const PORT: u16 = 7790;
pub const PLUGIN_NAME: &str = "mobcam";
/// The kind in Add a source; its sources' and plugged-in phones' ids start with "mobcam:".
pub const KIND: &str = "mobcam";
/// The dev launcher's source.
const SOURCE_ID: &str = "mobcam:camera";
const APP_URL: &str = "https://github.com/eerimoq/moblin";
const P_USB: &str = "usb";
/// Posted with a source's id once its first sound arrives.
const P_SOUND: &str = "sound";
/// What Moblin sends as the stream's sound, which needn't be the phone's own microphone.
static SOUND: Kind = Kind { key: "mobcam://127.0.0.1/audio", mic_of: MicOf::Stream, once_heard: true, silent: |_| tr("No sound is coming from the stream") };
const CONNECT_TIME: Duration = Duration::from_secs(3);

/// A phone added as a source, as the settings file keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Saved {
    id: String,
    #[serde(default)]
    name: String,
    /// Which phone it is. Personal: never shown or logged.
    udid: String,
}

impl crate::added::Saved for Saved {
    fn id(&self) -> &str {
        &self.id
    }
}

pub struct MobcamPlugin {
    /// With the dev launcher's source, which takes the first phone that answers.
    added: Added<Saved, ()>,
    /// The phones on USB cables.
    cable: Cabled,
    watch_usb: bool,
    media: Arc<dyn Media>,
    /// Each source's sound.
    mics: Mics,
    poster: Option<Arc<dyn Poster>>,
}

impl MobcamPlugin {
    /// With the dev launcher's source when it asks for one.
    pub fn new(media: Arc<dyn Media>, dev: bool) -> Self {
        Self {
            added: Added::new("phones", KIND, SOURCE_ID, dev.then_some(())), cable: Cabled::new(KIND, Cables::default()), watch_usb: true, media,
            mics: Mics::default(), poster: None,
        }
    }

    /// The streams' sound, for the Microphone plugin.
    pub fn mics(&self) -> Arc<dyn SourceAudio> {
        Arc::new(self.mics.clone())
    }

    /// Without looking for cables (tests).
    pub fn without_discovery(mut self) -> Self {
        self.watch_usb = false;
        self
    }

    /// Sharing one watcher of the cables with the other plugins that follow them.
    pub fn with_cables(mut self, cables: Cables) -> Self {
        self.cable.cables = cables;
        self
    }

    fn source(&self, saved: Option<&Saved>) -> Arc<MobcamSource> {
        let mic = self.mics.of(saved.map_or(SOURCE_ID, |s| &s.id), &SOUND);
        Arc::new(MobcamSource { saved: saved.cloned(), mic, poster: self.poster.clone(), ..MobcamSource::new(self.cable.cables.daemon().clone(), self.media.clone()) })
    }

    fn offer(&self) -> SourceKindOffer {
        let cabled = |id: &str| KindSource { id: id.into(), sub: tr("iPhone with Moblin \u{b7} USB") };
        let mut sources: Vec<KindSource> = self.added.saved.iter().map(|s| cabled(&s.id)).collect();
        sources.extend(self.added.dev.map(|()| cabled(SOURCE_ID)));
        SourceKindOffer {
            id: KIND.into(),
            title: "Moblin".into(),
            sub: tr("Over USB"),
            systems: vec!["ios".into()],
            source: String::new(),
            icon: "video".into(),
            how_to: tr("Plug in the iPhone. In Moblin, create a Mobcam stream with the URL mobcam://localhost:7790 and press Go live."),
            card_hint: tr("Go live in Moblin with a Mobcam stream on port 7790 (mobcam://localhost:7790)."),
            link_text: tr("Get Moblin"),
            link_url: APP_URL.into(),
            // A cable is the only way to the phone, so there's no address to type
            field_label: String::new(),
            placeholder: String::new(),
            sources,
            choices: Vec::new(),
            ..SourceKindOffer::default()
        }
    }

    fn announce(&mut self, host: &mut dyn Host) {
        // The added phones' names and udids stay out of Copy diagnostics
        let mut names: Vec<String> = self.added.saved.iter().flat_map(|s| [s.name.clone(), s.udid.clone()]).collect();
        names.retain(|n| !n.is_empty() && n != "iPhone");
        telescope_core::redact::set_hidden("mobcam", &names);
        host.emit(Event::SourceKindOffered { offer: self.offer() });
        let plugged = self.cable.rows(&tr("iPhone with Moblin"), "video", |udid| self.added.saved.iter().any(|s| s.udid == udid));
        host.emit(Event::PluggedKindSources { kind: KIND.into(), sources: plugged, note: self.cable.note() });
        self.cable.report(host, self.added.saved.iter().map(|s| (s.id.as_str(), s.udid.as_str())));
    }

    /// Offers every source there is; one offered before carries on.
    fn register(&self, host: &mut dyn Host) {
        if self.added.dev.is_some() {
            host.add_stream_source(self.source(None));
        }
        for saved in &self.added.saved {
            host.add_stream_source(self.source(Some(saved)));
        }
    }

    fn add_found(&mut self, host: &mut dyn Host, row_id: &str) {
        let Some(phone) = self.cable.phone(row_id) else { return };
        if let Some(there) = self.added.saved.iter().find(|s| s.udid == phone.device.udid) {
            return host.emit(Event::SourceAdded { source_id: there.id.clone() });
        }
        let name = unused(phone.shown_name(), |name| self.added.saved.iter().any(|s| s.name == name));
        let saved = Saved { id: crate::new_source_id(KIND), name, udid: phone.device.udid };
        let (source, source_id) = (self.source(Some(&saved)), saved.id.clone());
        self.added.add(host, saved, source);
        self.announce(host);
        host.emit(Event::SourceAdded { source_id });
    }

    fn forget(&mut self, host: &mut dyn Host, source_id: &str) {
        if self.added.forget(host, source_id) {
            self.cable.forget(host, source_id);
            self.mics.remove(source_id);
            self.announce(host);
        }
    }
}

impl Plugin for MobcamPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("Moblin").into(),
            about: n_("Stream from the Moblin app on your iPhone over a USB cable.").into(),
            category: "sources".into(),
            icon: "video".into(),
            lab: true,
            ..PluginInfo::default()
        }
    }

    fn get_config(&self) -> Value {
        self.added.config()
    }

    fn set_config(&mut self, config: &Value) -> Result<(), ConfigRejected> {
        self.added.load(config);
        self.added.saved.retain(|phone| !phone.udid.is_empty());
        for phone in &mut self.added.saved {
            phone.name = clean_name(&phone.name);
        }
        Ok(())
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.poster = host.poster();
        self.register(host);
        self.announce(host);
        if self.watch_usb {
            self.cable.follow(host, P_USB);
        }
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        // The saved phones: setup() runs before the settings are loaded
        self.register(host);
        self.announce(host);
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        match event {
            Event::Posted { owner, token, .. } if owner == PLUGIN_NAME && token == P_USB => self.announce(host),
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_SOUND => {
                if let Some(source_id) = data.as_str() {
                    host.emit(Event::SourceSoundFound { source_id: source_id.into() });
                }
            }
            Event::FoundSourceAdded { source_id } => self.add_found(host, source_id),
            Event::ForgetSourceRequested { source_id } => self.forget(host, source_id),
            _ => {}
        }
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        self.cable.stop(host);
        self.added.withdraw(host);
        host.emit(Event::SourceKindRemoved { kind: KIND.into() });
    }
}

struct MobcamSource {
    /// The added phone; None for the dev launcher's.
    saved: Option<Saved>,
    /// What reaches the phone over its cable.
    usb: usbmux::Daemon,
    /// Why the last open failed, when the phone itself has to change something.
    problem: Mutex<String>,
    /// The sender's rate as the last feed found it.
    rate: crate::feed::LastRate,
    limits: crate::feed::Limits,
    media: Arc<dyn Media>,
    mic: Arc<mic::Mic>,
    poster: Option<Arc<dyn Poster>>,
}

impl MobcamSource {
    fn new(usb: usbmux::Daemon, media: Arc<dyn Media>) -> Self {
        Self { saved: None, usb, problem: Mutex::new(String::new()), rate: Default::default(), limits: Default::default(), media, mic: Arc::new(mic::Mic::new(&SOUND)), poster: None }
    }

    /// Where a new connection's sound goes.
    fn sound(&self) -> sound::Sound {
        let (poster, source_id) = (self.poster.clone(), self.id());
        let found = move || {
            if let Some(poster) = &poster {
                poster.post(P_SOUND, Value::from(source_id.as_str()));
            }
        };
        sound::Sound::new(self.media.clone(), self.mic.connection(), Box::new(found))
    }

    fn udid(&self) -> Option<&str> {
        self.saved.as_ref().map(|s| s.udid.as_str())
    }

    /// A connection to the phone's port over its cable. One that doesn't get through sets `problem`.
    fn connect(&self, open: &OpenStop, problem: &mut String) -> Result<DeadlineSocket, String> {
        usbmux::connect_phone(&self.usb, self.udid(), PORT, Instant::now() + CONNECT_TIME, open).map_err(|error| {
            if open.stopped() {
                return "Mobcam: stopped".into();
            }
            *problem = cable::problem(&self.usb, self.udid(), &error, "Moblin", tr("Go live in Moblin with a Mobcam stream on port 7790 (mobcam://localhost:7790)"), open);
            format!("Mobcam: {error}")
        })
    }
}

fn wrong_codec() -> String {
    tr("The phone needs to send 8-bit H.264 or H.265. Set the video codec to H.264/AVC in Moblin.")
}

impl StreamSource for MobcamSource {
    fn id(&self) -> String {
        self.saved.as_ref().map_or_else(|| SOURCE_ID.into(), |s| s.id.clone())
    }

    fn name(&self) -> String {
        self.saved.as_ref().filter(|s| !s.name.is_empty()).map_or_else(|| "Moblin".into(), |s| cable::phone_name(&s.name, "Moblin"))
    }

    fn about(&self) -> SourceAbout {
        SourceAbout::found("video", tr("iPhone with Moblin")).from_system("ios")
    }

    fn url(&self) -> String {
        "mobcam://usb".into()
    }

    fn prepare(&self, _interactive: bool) -> bool {
        true
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let mut problem = String::new();
        let opened = self.connect(open, &mut problem).and_then(|socket| feed::MobcamFeed::open(socket, open, self.sound(), self.limits));
        if matches!(&opened, Err(error) if error.contains(feed::UNSUPPORTED)) {
            problem = wrong_codec();
        }
        *self.problem.lock().unwrap_or_else(|e| e.into_inner()) = problem;
        let (codec, feed) = opened?;
        self.rate.remember(&feed);
        Ok((codec, Box::new(feed)))
    }

    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        None
    }

    fn fps(&self) -> u32 {
        self.rate.fps()
    }

    fn waiting_text(&self) -> String {
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn trouble(&self) -> Option<Trouble> {
        // A cable, the app or the phone may be back in a moment
        let person = |text: &str| text == wrong_codec() || text == cable::untrusted("Moblin");
        Some(self.waiting_text()).filter(|text| !text.is_empty()).map(|text| Trouble { mends: if person(&text) { Mends::Person } else { Mends::Waiting }, text })
    }

    fn lost_hint(&self) -> String {
        tr("Check the cable and go live in Moblin")
    }
}

#[cfg(test)]
mod cable_tests;
#[cfg(test)]
mod fake_phone;
#[cfg(test)]
mod sound_tests;
#[cfg(test)]
mod tests;
