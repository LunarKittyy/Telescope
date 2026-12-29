//! Everything on the event bus: one variant per EventBus signal.

use crate::host::{Pick, RequestId, View};
use crate::source::SourceAbout;
use crate::stats::Snapshot;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The picks camera_pick_held can keep for a camera.
pub const PICK_SIZE: &str = "size";
pub const PICK_BITRATE: &str = "bitrate";

/// A longer lens's view in the frame as shown: (label, x0, y0, x1, y1), 0..1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LensBox {
    pub label: String,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// How one stream is doing (StreamStates).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StreamState {
    pub source_id: String,
    /// "ok" while its pictures come, "warn" while something is wrong, "dim" otherwise.
    pub kind: String,
    /// That in a word or two: "Live", "Reconnecting".
    pub word: String,
    /// Why it gives no picture, "" when that isn't known.
    pub text: String,
}

/// A StreamSource as the phone picker lists it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceName {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: SourceAbout,
}

/// Something found on the network that Sources offers with an Add button: a plugin that finds it puts it on the bus (FoundKindSources) and
/// hears FoundSourceAdded when the person presses Add.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FoundSource {
    pub id: String,
    pub name: String,
    /// What it is, in the person's language ("Phone with Telescope", "iPhone with LensLink").
    pub kind: String,
    /// Where it is on the network, "" when there's no address to show.
    #[serde(default)]
    pub address: String,
    /// An icon's name (Icons.named); "" for a phone's.
    #[serde(default)]
    pub icon: String,
}

/// A kind of source a plugin offers in Add a source (SourceKindOffered), whose own step asks for an address unless it names a source. Every
/// text is in the person's language already. The ids of its sources, and of what it finds on the network (FoundKindSources), start with "<id>:".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceKindOffer {
    pub id: String,
    /// "LensLink", and a few words under it in the list of kinds.
    pub title: String,
    pub sub: String,
    /// What it's a way to add, for Add a source's first screen: any of "android", "ios", "browser", "network" and "program". With none of them it has
    /// a row of its own there.
    #[serde(default)]
    pub systems: Vec<String>,
    /// A source its plugin offers already, picked as soon as this kind is; "" for a kind with a step.
    #[serde(default)]
    pub source: String,
    /// Picked with no source named, its plugin makes one and announces it (it hears SourceKindStepOpened): there's no step to show.
    #[serde(default)]
    pub instant: bool,
    /// An icon's name (Icons.named).
    pub icon: String,
    /// One short line on getting the other end ready, on the kind's step.
    pub how_to: String,
    /// The same for the Connection card while one of its sources waits.
    #[serde(default)]
    pub card_hint: String,
    /// A link under how_to; both "" for none.
    #[serde(default)]
    pub link_text: String,
    #[serde(default)]
    pub link_url: String,
    /// The address field's label and what it shows while empty.
    pub field_label: String,
    #[serde(default)]
    pub placeholder: String,
    /// A second field under the address, for a code. The label and what it shows while empty; "" for none. Its Add button says action_label
    /// ("" for Add) and the step sends "<address> <code>" as the address.
    #[serde(default)]
    pub code_label: String,
    #[serde(default)]
    pub code_placeholder: String,
    #[serde(default)]
    pub action_label: String,
    /// Its sources now, each with the dim line under its name in Sources.
    #[serde(default)]
    pub sources: Vec<KindSource>,
    /// Ways to reach a source, picked on the step (RTSP, SRT, RTMP). Each brings its own how_to, field_label and placeholder in place
    /// of the ones above.
    #[serde(default)]
    pub choices: Vec<KindChoice>,
    /// The ids of its sources whose address can be changed in place (SourceAddressRequested); their rows in Sources get a button for it.
    #[serde(default)]
    pub addressable: Vec<String>,
}

/// One choice on a SourceKindOffer's step.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KindChoice {
    pub id: String,
    pub title: String,
    pub how_to: String,
    pub field_label: String,
    #[serde(default)]
    pub placeholder: String,
    /// What the field starts with, like a default port.
    #[serde(default)]
    pub value: String,
    /// Where the app or camera sends to, shown under the field with a copy button, with {entered} for what's in the field; "" for none.
    #[serde(default)]
    pub send_to: String,
}

/// One source of a SourceKindOffer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KindSource {
    pub id: String,
    pub sub: String,
}

/// A source a plugin remembers settings for (browsers), as the phones list shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RememberedSource {
    pub id: String,
    pub name: String,
    pub detail: String,
}

/// The custom event Presets emits (data {"old", "new"}) when a preset is renamed, so a shortcut for it follows the new name.
pub const PRESET_RENAMED: &str = "presets.renamed";

/// The same from One picture for a renamed layout.
pub const LAYOUT_RENAMED: &str = "composite.layout_renamed";

/// Event::Custom name for a phone that has a new source id ({"old", "new"}), so what names it by id follows.
pub const SOURCE_MOVED: &str = "connection.source_moved";

/// Event::Custom name for when a plugin's actions are others than before ({"plugin"}), like the lenses of a phone that just connected.
pub const ACTIONS_CHANGED: &str = "actions.changed";

macro_rules! events {
    ($( $(#[doc = $doc:literal])* $name:literal => $variant:ident $({ $($field:ident : $ty:ty),* $(,)? })? ),* $(,)?) => {
        /// One event. Serialised as {"event": "<signal name>", ...fields}, which is what a Lua or WASM plugin sees.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "event")]
        #[non_exhaustive]
        pub enum Event {
            $( $(#[doc = $doc])* #[serde(rename = $name)] $variant $({ $($field: $ty),* })? ),*
        }

        impl Event {
            /// The signal's name, which is also its "event" field.
            pub fn name(&self) -> &'static str {
                match self { $( Event::$variant { .. } => $name ),* }
            }

            /// Every event with its fields, as (name, type) in the order they're declared. The plugin API freezes these.
            pub const FIELDS: &'static [(&'static str, &'static [(&'static str, &'static str)])] =
                &[$(($name, &[$($((stringify!($field), stringify!($ty))),*)?])),*];

            /// Every event name, in declaration order.
            pub const NAMES: &'static [&'static str] = &[$($name),*];
        }
    };
}

events! {
    /// A stream started (its URL); only the first of several.
    "stream_started" => StreamStarted { url: String },
    /// The last stream stopped.
    "stream_stopped" => StreamStopped,
    /// A Start ended without a stream (the phone couldn't be reached or woken); no stream_started follows.
    "stream_start_failed" => StreamStartFailed,
    /// How every stream is doing, sent whenever that changes. One that isn't in it doesn't stream.
    "stream_states" => StreamStates { states: Vec<StreamState> },
    /// A Start began, before the phone is woken or the camera is ready; stream_started or stream_start_failed ends it.
    "stream_start_began" => StreamStartBegan,
    /// The phone of the Start under way is opening its camera, after stream_start_began.
    "stream_camera_opening" => StreamCameraOpening,
    /// The shown stream's settings changed which video transport it can use; Connection re-evaluates its route.
    "stream_transport_changed" => StreamTransportChanged,
    /// A stream's frames are coming in (its source id; "" for no phone picked), the first time or back after a drop.
    "stream_connected" => StreamConnected { source_id: String },
    /// A stream's frames stopped mid-stream (its source id); the host is looking for a route back.
    "stream_lost" => StreamLost { source_id: String },
    /// The phone's /v1/state, as it last answered.
    "phone_state_updated" => PhoneStateUpdated { state: Value },
    /// The picked phone or source changed (its id, "" for none).
    "device_changed" => DeviceChanged { source_id: String },
    /// Number of paired phones, emitted whenever the list changes.
    "phones_changed" => PhonesChanged { count: u32 },
    "add_phone_requested" => AddPhoneRequested,
    /// Open Add a source on the iPhone and iPad list.
    "add_iphone_requested" => AddIphoneRequested,
    /// A paired phone whose app can do the direct USB link is plugged in and adb sees it (true), or no longer is.
    "usb_link_phone" => UsbLinkPhone { plugged: bool },
    /// Open the first-run checklist again, phone steps included, or close it if that's how it opened.
    "setup_guide_requested" => SetupGuideRequested,
    /// First-run checklist is showing (true) or done/hidden (false); the video stage makes room for it.
    "setup_needed" => SetupNeeded { showing: bool },
    /// Lens switch sent to phone; carries the selected camera's capabilities from /v1/state.
    "camera_switched" => CameraSwitched { camera: Value },
    /// Resolution change sent to phone; host shows pending state until confirmed.
    "resolution_change_requested" => ResolutionChangeRequested { width: u32, height: u32 },
    /// A point picked on the preview, 0..1 in the frame as shown (after transforms).
    "focus_point_picked" => FocusPointPicked { x: f32, y: f32 },
    /// The same point, 0..1 in the phone's own frame (transforms undone); camera control sends it.
    "focus_point" => FocusPoint { x: f32, y: f32 },
    /// Whether the current lens can focus on a point (and a stream is running to send it to).
    "focus_point_available" => FocusPointAvailable { available: bool },
    /// A point to meter exposure on and leave focus alone, 0..1 in the frame as shown.
    "meter_point_picked" => MeterPointPicked { x: f32, y: f32 },
    /// The same point, 0..1 in the phone's own frame (transforms undone); camera control sends it.
    "meter_point" => MeterPoint { x: f32, y: f32 },
    /// A spot picked on the preview, as shown, to set the white balance from; the host answers with WbPoint in the phone's frame.
    "wb_point_picked" => WbPointPicked { x: f32, y: f32 },
    "wb_point" => WbPoint { x: f32, y: f32 },
    /// Whether the current lens can meter on a point; said right after focus_point_available.
    "meter_point_available" => MeterPointAvailable { available: bool },
    /// A focus mode was picked by hand on the Camera card: "auto", "point" or "manual".
    "focus_mode_picked" => FocusModePicked { mode: String },
    /// The Camera card's focus mode is now "auto", "point" or "manual", however it changed.
    "focus_mode_changed" => FocusModeChanged { mode: String },
    /// The selected phone's id and whether Start would work right now (idle status checks only).
    "phone_ready" => PhoneReady { phone_id: String, ready: bool },
    /// The preview was dragged by (du, dv), as fractions of the frame as shown; transforms pans.
    "view_dragged" => ViewDragged { du: f32, dv: f32 },
    /// Scrolled over the preview: a zoom factor and the (u, v) under the mouse; transforms zooms around it.
    "view_scrolled" => ViewScrolled { factor: f32, u: f32, v: f32 },
    /// Whether dragging the preview pans (zoomed in); the preview shows a hand cursor.
    "view_pannable" => ViewPannable { pannable: bool },
    /// What each longer lens sees in the frame as shown, and whether the user just moved the framing.
    "lens_boxes" => LensBoxes { boxes: Vec<LensBox>, moved: bool },
    /// The shown stream's view changed, manually or by whatever took it.
    "view_changed" => ViewChanged { view: View },
    /// Something took the view (what's moving it), or "" once it let go.
    "view_taken" => ViewTaken { owner: String },
    /// The phone was zoomed on the phone itself and the shown stream's framing followed it: this is where it is now (zoom, pan). It is the stream's
    /// live framing and not a setting the person made, so it isn't saved.
    "view_adopted" => ViewAdopted { zoom: f32, pan_x: f32, pan_y: f32 },
    /// Where the people are in a stream as the vision service's Person records, in its frame before the view.
    "people_seen" => PeopleSeen { source_id: String, people: Vec<Value> },
    /// people_seen made steady, right after it: the stream's source id, its Track records and how many people are there.
    "people_tracked" => PeopleTracked { source_id: String, tracks: Vec<Value>, count: u32 },
    /// Motion in a watch_motion owner's zones started or stopped: the zones something moves in now.
    "motion_seen" => MotionSeen { source_id: String, owner: String, zones: Vec<u32> },
    /// host.vision_state() changed.
    "vision_state_changed" => VisionStateChanged { state: String },
    /// A stream's phone sensors sent new readings, or host.sensor_status() changed.
    "sensors_changed" => SensorsChanged { source_id: String },
    /// How the shown stream's zoom is shared with the phone now, for the lens dot.
    "view_status" => ViewStatus { status: Value },
    /// How far the Zoom slider goes (Advanced); Setup emits it on change and when its config loads.
    "max_zoom_changed" => MaxZoomChanged { max_zoom: i32 },
    /// How far the microphone's Gain slider goes, in dB (Advanced).
    "max_gain_changed" => MaxGainChanged { max_gain: i32 },
    /// Whether the microphone's limiter is on (Advanced).
    "limiter_changed" => LimiterChanged { on: bool },
    /// Show the desktop app's update dialog (e.g. the phone app turned out to be newer).
    "update_requested" => UpdateRequested,
    /// The stream opened the virtual camera at this width and height.
    "vcam_opened" => VcamOpened { width: u32, height: u32 },
    /// Any stream's virtual camera opened: its source id, slot (0 is Telescope's own), width and height.
    "camera_opened" => CameraOpened { source_id: String, slot: u32, width: u32, height: u32 },
    /// The size a stream's frames are fitted to before they reach the virtual camera changed: the size it opened at, then the one an app reading it picks
    /// where the camera can tell (the Windows 11 camera).
    "camera_fit" => CameraFit { source_id: String, width: u32, height: u32 },
    /// Whether an app is reading the virtual camera (the window watches it).
    "camera_watched" => CameraWatched { watched: bool },
    /// Something asks for the wait screen in place of the shown stream's picture, or lets go. `note` is the line to show under the name instead of the usual one (the default screen only).
    "cover_requested" => CoverRequested { owner: String, on: bool, note: Option<String> },
    /// Every stream one owner wants the wait screen on, shown or not, in place of those it named before; none lets go. Whoever asks hides them by itself
    /// too: there may be no Wait screen, and a stream's changes over once its wait screen has been made. `note` as in cover_requested.
    "streams_cover_requested" => StreamsCoverRequested { owner: String, streams: Vec<String>, note: Option<String> },
    /// Wait screen shows in place of the shown stream's picture for a cover_requested, or stopped.
    "stream_covered" => StreamCovered { covered: bool },
    /// The main window came on screen, or went to the tray or was minimized.
    "window_shown" => WindowShown { shown: bool },
    /// A card was folded or unfolded, or its remembered fold loaded: its key ("<plugin>/<card title in English>") and whether it is folded now.
    "card_folded" => CardFolded { key: String, folded: bool },
    /// Something waits for the phone to be ready (Automatic streaming), so it's checked even with the window hidden.
    "phone_wanted" => PhoneWanted { wanted: bool, held: bool },
    /// The camera went off (the stream is just the mic) or back on, or what the next start uses changed.
    "camera_on_changed" => CameraOnChanged { on: bool },
    /// The microphone card was switched on or off, or muted.
    "mic_changed" => MicChanged { enabled: bool, muted: bool },
    /// Every StreamSource plugins offer; the phone picker lists them after the phones.
    "stream_sources_changed" => StreamSourcesChanged { sources: Vec<SourceName> },
    /// The picked StreamSource's id, or "" for a phone (or nothing).
    "source_selected" => SourceSelected { source_id: String },
    // The window wants this source picked, as if by hand: Connection picks it and loads its settings
    "select_source" => SelectSource { source_id: String },
    // The window moved the panels to this source and swapped the settings itself: Connection shows it as picked
    "source_shown" => SourceShown { source_id: String },
    /// The extra virtual cameras (slot numbers) that are set up but nothing streams to; comes before a stream opens one.
    "idle_outputs" => IdleOutputs { slots: Vec<u32> },
    /// How many streams run at once now.
    "streams_changed" => StreamsChanged { count: u32 },
    /// What one kind of source (SourceKindOffered) found on the network now that could be added; replaces that kind's last list and leaves
    /// the others. Their ids start with "<kind>:". Sources shows them in Found on your network, and FoundSourceAdded comes back when Add is pressed.
    "found_kind_sources" => FoundKindSources { kind: String, sources: Vec<FoundSource> },
    /// Add was pressed on one of found_kind_sources: whoever found it adds it.
    "found_source_added" => FoundSourceAdded { source_id: String },
    /// A plugin offers a kind of source in Add a source; again whenever its sources change.
    "source_kind_offered" => SourceKindOffered { offer: SourceKindOffer },
    /// The kind is gone (its plugin was switched off).
    "source_kind_removed" => SourceKindRemoved { kind: String },
    /// A kind's step was opened in Add a source: its plugin may offer it again with what changed since (this computer's addresses).
    "source_kind_step_opened" => SourceKindStepOpened { kind: String },
    /// What one kind of source found plugged in now, listed on its step under Plugged in and added like a found one
    /// (FoundSourceAdded); replaces that kind's last list. note is a line about what the cable still needs, "" for none.
    "plugged_kind_sources" => PluggedKindSources { kind: String, sources: Vec<FoundSource>, note: String },
    /// An address was entered on a kind's step, with the id of the choice picked ("" without choices): its plugin answers with SourceAdded
    /// or SourceRefused.
    "source_address_entered" => SourceAddressEntered { kind: String, address: String, choice: String },
    /// A plugin added the source asked for (from an address, or FoundSourceAdded) and it's offered already: it gets picked.
    "source_added" => SourceAdded { source_id: String },
    /// The address wasn't taken: why, in the person's language.
    "source_refused" => SourceRefused { kind: String, text: String },
    /// Change address was pressed on one of a kind's addressable sources: its plugin answers with SourceAddressOffered.
    "source_address_requested" => SourceAddressRequested { source_id: String },
    /// What an addressable source has now, for its step to open on: the id of its choice and the address as it may be shown, which hides
    /// a password (SourceAddressChanged takes it back as it was shown).
    "source_address_offered" => SourceAddressOffered { source_id: String, kind: String, choice: String, address: String },
    /// Save was pressed on that step: its plugin answers with SourceEdited or SourceRefused. The source keeps its id, name and settings.
    "source_address_changed" => SourceAddressChanged { source_id: String, address: String },
    /// A source got the address asked for in SourceAddressChanged.
    "source_edited" => SourceEdited { source_id: String },
    /// The microphone went on, or somebody switched it off, which counts for every camera that streams or had it since Telescope started.
    "mic_switched" => MicSwitched { on: bool },
    /// The first sound arrived from a source that didn't know whether it has any (a network stream), so SourceAudio answers for it from now on.
    "source_sound_found" => SourceSoundFound { source_id: String },
    /// A kind's step is working on what was entered: text is a short line for where an error would show ("Pairing…"), and its fields and
    /// button wait. An empty text ends it; SourceAdded and SourceRefused end it too.
    "source_step_busy" => SourceStepBusy { kind: String, text: String },
    /// How a source that isn't a phone is doing, for the Connection card's one status line: kind is "warn", "err" or "" and text is a
    /// few words ("Firefox is using it"); detail is the longer sentence for its tooltip. An empty text takes the line back to the usual.
    "source_status" => SourceStatus { source_id: String, kind: String, text: String, detail: String },
    /// StreamSources a plugin remembers settings for (browsers); Sources lists them.
    "remembered_sources" => RememberedSources { sources: Vec<RememberedSource> },
    /// Remove was clicked on one of remembered_sources in the phones list: its plugin forgets it.
    "forget_source_requested" => ForgetSourceRequested { source_id: String },
    /// A camera was removed and its settings with it: nothing kept for it is needed any more.
    "camera_forgotten" => CameraForgotten { source_id: String },
    /// The Add a source dialog was closed, with something added or not.
    "add_source_closed" => AddSourceClosed,
    /// What the preview draws changed between the shown stream's own camera picture and another or a combined one (shows_own: it draws its own): a pick under way was ended.
    "preview_source_changed" => PreviewSourceChanged { shows_own: bool },
    /// A pick on the preview started (who asked) or ended ("").
    "preview_pick_changed" => PreviewPickChanged { owner: String },
    /// A photo started or finished on a stream's phone, whichever plugin asked for it.
    "still_busy_changed" => StillBusyChanged { source_id: String, busy: bool },
    /// Photos were saved from a stream's phone, whichever plugin asked for them.
    "still_saved" => StillSaved { source_id: String, paths: Vec<String> },
    /// What a stream's own camera can take for a photo changed (a DSLR's mode dial turned, or its live view started or ended); phones say it in phone_state_updated.
    "still_caps_changed" => StillCapsChanged { source_id: String },
    /// A stream fell behind its frame rate, or caught up again; only the shown one is measured.
    "stream_behind" => StreamBehind { source_id: String, behind: bool },
    /// A stream's decoded frames changed size (a rotated phone, a Browser camera turning), whichever kind of source it is.
    "frame_size_changed" => FrameSizeChanged { source_id: String, width: u32, height: u32 },

    /// A pick_on_preview ended, with the pick or None when cancelled (Python's on_done callback).
    "preview_picked" => PreviewPicked { owner: String, pick: Option<Pick> },
    /// The host dropped a preview message after its timeout, owner stop or stream end; only its owner hears it.
    "preview_message_ended" => PreviewMessageEnded { source_id: String },
    /// A host request that finishes later did (Python's on_done callbacks), with what it returned.
    "request_done" => RequestDone { request: RequestId, ok: bool, message: String, data: Value },
    /// Progress on a host request that's still going (take_still's on_progress).
    "request_progress" => RequestProgress { request: RequestId, data: Value },
    /// A stream's /v1/state as it arrives, the streams behind the panels too (Monitoring reads their
    /// batteries the way Python's ctrl.get_state() did).
    "stream_state" => StreamState { source_id: String, state: Value },
    /// The answer to host.request_phone_state, to whoever polls and nobody else: the stream's session, and whether the panels show it. It also comes
    /// when the phone says a control group moved or was locked there (its /v1/changes), with the whole state.
    "phone_polled" => PhonePolled { source_id: String, session: u64, shown: bool, state: Value },
    /// The phone refused a camera control.
    "phone_control_refused" => PhoneControlRefused { source_id: String, session: u64, shown: bool, action: String, error: String },
    /// A timer from Host::schedule went off; only the plugin that scheduled it (owner) hears it.
    "timer_fired" => TimerFired { owner: String, token: String },
    /// A Poster's post arrived on the host thread; only the plugin it belongs to (owner) hears it.
    "posted" => Posted { owner: String, token: String, data: Value },
    /// The vision pack's download moved on (VisionDownload.progress): bytes so far, bytes in all (0: not known).
    "vision_download_progress" => VisionDownloadProgress { done: u64, size: u64 },
    /// The vision pack's download ended (VisionDownload.finished): "" when it's ready, else what went wrong,
    /// and the optional plugin that waited for it (to switch on when it worked).
    "vision_download_finished" => VisionDownloadFinished { error: String, switch_on: String },
    /// About once a second while a stream runs, how it's going as numbers (core::stats::Snapshot), with the last minute of each series.
    "stats_updated" => StatsUpdated { snapshot: Snapshot },
    /// How hard the heavy effects work changed (0 is full quality, up to 3 for the lightest), from the app's own step down
    /// while frames run late, power-saving effects or a setting. Told about once a second after the change, with no stream needed.
    "effort_changed" => EffortChanged { level: u8 },
    /// Adjustments asks Stream output to send at a fixed bitrate (Auto's) where it would follow the connection, for now (on), or to go back to what is set. Not saved by the one that hears it.
    "fixed_bitrate_requested" => FixedBitrateRequested { on: bool },
    /// Stream output sends a smaller size or a lower rate than the ones picked while frames run late (trimmed) or went back to the pick. The sizes and
    /// rates are the ones sent now and the ones picked. slow says the computer couldn't hold the pick, not that the camera can't use all of it.
    "stream_size_trimmed" => StreamSizeTrimmed { trimmed: bool, width: u32, height: u32, picked_width: u32, picked_height: u32, fps: u32, picked_fps: u32, slow: bool },
    /// The pictures a plugin puts in stream into's picture ("" when each goes out by itself): how big each is in it by source id, 0 to 1 for the whole height
    /// or width. Replaces what the same owner said before; empty when it stops.
    "pictures_used" => PicturesUsed { owner: String, into: String, shares: BTreeMap<String, f32> },
    /// Adjustments asks Stream output to keep the size that was picked (on) in place of trimming it while frames run late, or to go back to trimming.
    /// Not saved by the one that hears it.
    "stream_size_held" => StreamSizeHeld { on: bool },
    /// Whether H.265 went badly with this phone, which then gets H.264 for a while: why as a code ("late", "card"), or "" when it may use H.265.
    "h265_rests" => H265Rests { source_id: String, why: String },
    /// Adjustments asks to let this phone use H.265 again now.
    "h265_again" => H265Again { source_id: String },
    /// The same as stream_size_trimmed with the camera it is about, for a list of several. for_main says it is lighter so the main camera stays smooth,
    /// because the computer or the network can't carry them all.
    "camera_size_trimmed" => CameraSizeTrimmed { source_id: String, trimmed: bool, width: u32, height: u32, picked_width: u32, picked_height: u32, fps: u32, picked_fps: u32, slow: bool, for_main: bool },
    /// Adjustments asks Stream output to keep to what was picked for one camera (on), or to go back to adjusting it: pick is "size" (no smaller picture
    /// or lower rate) or "bitrate" (Auto's, whatever the connection carries). It stays through a stop, a switch to another camera and back. Not saved by the one that hears it.
    "camera_pick_held" => CameraPickHeld { source_id: String, pick: String, on: bool },
    /// Stargazer collects pictures from the video that all have to be one size (on), or is done with them: Stream output leaves the size and rate alone.
    "one_size_wanted" => OneSizeWanted { on: bool },
    /// The readouts pinned to the status bar changed (a pin, an unpin, or the bar's own readouts came or went): every id
    /// pinned now, left side first. A card with a star for each readout redraws it from this.
    "bar_pins_changed" => BarPinsChanged { pinned: Vec<String> },
    /// Something outside the window (the MCP server) wants the picture of a stream measured, about a second of steady
    /// frames, and whichever plugin can do that (Colour grading) answers with picture_measured and the same token. Nobody answering
    /// means nothing here can measure, which the asker finds out from its own timeout.
    "picture_measure_requested" => PictureMeasureRequested { token: String },
    /// The answer to picture_measure_requested: ok with the picture as numbers in data, or not with why in message.
    "picture_measured" => PictureMeasured { token: String, ok: bool, message: String, data: Value },
    /// The settings were saved, so any of them may have changed since the last time.
    "settings_saved" => SettingsSaved,
    /// Something outside the window (the MCP server) read or changed these settings (ids as "plugin.key"). The window
    /// outlines the controls that show them for a moment: changed is true for a change and false for a read. A control that isn't on
    /// screen is skipped, nothing is opened or scrolled to.
    "settings_touched" => SettingsTouched { ids: Vec<String>, changed: bool },
    /// The high quality cutout (Background's switch for it) went from not loaded to loading, ready or failed, the same as
    /// vision_state_changed for MediaPipe: host.matting_state() has the new state. Its download's progress and end come as the vision pack's do.
    "matting_state_changed" => MattingStateChanged { state: String },
    /// Legacy stream-only cut-out demand; built-in consumers also emit cut_out_wanted_by with an owner.
    "cut_out_wanted" => CutOutWanted { source_id: String, on: bool },
    /// A consumer requests or releases a stream's cut-out; demand remains while any owner wants it.
    "cut_out_wanted_by" => CutOutWantedBy { owner: String, source_id: String, on: bool },
    /// An event a plugin someone added defines for itself, named "<plugin>.<what>".
    "custom" => Custom { name: String, data: Value },
    /// A value in the host's registry (Host::share, read with Host::shared) was set, changed or removed. key is "<plugin>.<name>".
    "shared_changed" => SharedChanged { key: String },
}

impl Event {
    /// Whether this can go to every plugin from a camera the panels don't show: it says which camera it is about, or is for one plugin alone.
    pub fn names_a_camera(&self) -> bool {
        if matches!(self, Event::Custom { .. } | Event::Posted { .. } | Event::RequestDone { .. } | Event::SettingsTouched { .. }) {
            return true;
        }
        let fields = serde_json::to_value(self).unwrap_or_default();
        fields["source_id"].as_str().is_some_and(|id| !id.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_are_plain_data() {
        let e = Event::CameraOpened { source_id: "p".into(), slot: 1, width: 1280, height: 720 };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v, json!({"event": "camera_opened", "source_id": "p", "slot": 1, "width": 1280, "height": 720}));
        assert_eq!(serde_json::from_value::<Event>(v).unwrap(), e);
        assert_eq!(serde_json::to_value(Event::StreamStopped).unwrap(), json!({"event": "stream_stopped"}));
        assert_eq!(Event::StreamStopped.name(), "stream_stopped");
    }

    // The EventBus signals; each has an Event of the same name
    const PYTHON_SIGNALS: [&str; 58] = [
        "stream_started", "stream_stopped", "stream_start_failed", "stream_transport_changed", "stream_connected", "stream_lost",
        "phone_state_updated", "device_changed", "phones_changed", "add_phone_requested", "setup_guide_requested", "setup_needed",
        "camera_switched", "resolution_change_requested", "focus_point_picked", "focus_point", "focus_point_available", "meter_point_picked",
        "meter_point", "meter_point_available", "focus_mode_picked", "focus_mode_changed", "phone_ready", "view_dragged", "view_scrolled",
        "view_pannable", "lens_boxes", "view_changed", "view_taken", "people_seen", "people_tracked", "motion_seen", "vision_state_changed",
        "sensors_changed", "view_status", "max_zoom_changed", "max_gain_changed", "limiter_changed", "update_requested", "vcam_opened",
        "camera_opened", "camera_watched", "cover_requested", "stream_covered", "window_shown", "phone_wanted", "camera_on_changed",
        "mic_changed", "stream_sources_changed", "source_selected", "idle_outputs", "streams_changed", "remembered_sources",
        "forget_source_requested", "preview_pick_changed", "still_busy_changed", "still_saved", "stream_behind",
    ];

    #[test]
    fn every_python_signal_has_an_event() {
        assert!(PYTHON_SIGNALS.len() > 50);
        for signal in PYTHON_SIGNALS {
            assert!(Event::NAMES.contains(&signal), "the Python app's {signal} has no Event");
        }
    }

    #[test]
    fn timers_and_posts_are_plain_data() {
        let e = Event::Posted { owner: "connection".into(), token: "resolved".into(), data: json!({"check_id": 3}) };
        assert_eq!(serde_json::to_value(&e).unwrap(),
                   json!({"event": "posted", "owner": "connection", "token": "resolved", "data": {"check_id": 3}}));
        let t = Event::TimerFired { owner: "connection".into(), token: "poll".into() };
        assert_eq!(serde_json::from_value::<Event>(serde_json::to_value(&t).unwrap()).unwrap(), t);
    }

    #[test]
    fn names_are_unique() {
        let mut names = Event::NAMES.to_vec();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), Event::NAMES.len());
    }
}
