//! Helpers for any crate's tests: a host that records what plugins ask of it, and scratch folders.

use crate::event::Event;
use crate::frame::{Frame, StreamFrame};
use crate::host::*;
use crate::plugin::Plugin;
use crate::settings::{get_path, merge_changes, same_value, SettingKind, SettingSpec};
use crate::source::{RouteSpec, StreamSource};
use crate::ui::{ActionSpec, Issue, TrayAction, Until};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

/// Set to anything, it keeps the folders of `scratch_dir`, to look into a failure.
pub const KEEP_FOLDERS: &str = "TELESCOPE_KEEP_TEST_FOLDERS";
/// What the folders of `scratch_dir` start with, before the id of the process that made them.
const SCRATCH: &str = "telescope-test-";

/// Folders scratch_dir made in this process; removed when it exits.
#[cfg(unix)]
static MADE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

#[cfg(unix)]
extern "C" fn remove_scratch_dirs() {
    if let Ok(mut dirs) = MADE.lock() {
        for dir in dirs.drain(..) {
            // A thread that still writes into it can get in the way
            let _ = (0..20).any(|_| !dir.exists() || std::fs::remove_dir_all(&dir).is_ok());
        }
    }
}

/// Whether the process that made this folder of `scratch_dir` has ended.
#[cfg(unix)]
fn is_left(pid: i32, _folder: &std::fs::DirEntry) -> bool {
    // SAFETY: signal 0 only asks whether the process is there
    pid > 0 && unsafe { libc::kill(pid, 0) } == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Nothing runs at a process's exit on Windows, so there every folder waits here for an hour, longer than any test takes.
#[cfg(not(unix))]
fn is_left(_pid: i32, folder: &std::fs::DirEntry) -> bool {
    folder.metadata().and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > Duration::from_secs(3600)))
}

/// Removes the folders of earlier test processes that couldn't do it themselves, like ones that were killed.
fn sweep_scratch_dirs() {
    for entry in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let pid = name.to_str().and_then(|n| n.strip_prefix(SCRATCH)?.split_once('-')?.0.parse().ok());
        if pid.is_some_and(|pid| is_left(pid, &entry)) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// A new empty folder under the system's temp folder, unique to this call, removed when the test process exits, whether the test passed or not.
pub fn scratch_dir(label: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    static FIRST: Once = Once::new();
    let dir = std::env::temp_dir().join(format!("{SCRATCH}{}-{label}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    if std::env::var_os(KEEP_FOLDERS).is_none() {
        FIRST.call_once(|| {
            sweep_scratch_dirs();
            #[cfg(unix)]
            // SAFETY: the callback is a plain function over a static that ignores every error, so it can't unwind into the C runtime
            unsafe {
                libc::atexit(remove_scratch_dirs);
            }
        });
        #[cfg(unix)]
        if let Ok(mut dirs) = MADE.lock() {
            dirs.push(dir.clone());
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs a test that changes or measures its whole process again in one of its own: true once that passed, false inside that rerun. `module` is the test's `module_path!()`.
pub fn on_its_own(module: &str, test: &str) -> bool {
    const ALONE: &str = "TELESCOPE_TEST_ALONE";
    if std::env::var_os(ALONE).is_some() {
        return false;
    }
    let name = format!("{}::{test}", module.split_once("::").map_or("", |(_, inside)| inside));
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", &name, "--nocapture"]).env(ALONE, "1").stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    // As long as nextest gives a hung test
    let limits = crate::adb::Limits { time: Duration::from_secs(900), drain: Duration::from_secs(5), output: 1 << 20, stop: None };
    let out = crate::adb::run(command, None, &limits).unwrap();
    let said = String::from_utf8_lossy(&out.out);
    assert!(out.status.is_some_and(|s| s.success()) && said.contains("1 passed"), "{said}\n{}", String::from_utf8_lossy(&out.err));
    true
}

/// A port free over TCP and UDP that stays this test's until its process ends. It is below the ones a system hands out by itself,
/// and the port next to it is held, so no other test gets it between here and its use.
pub fn free_port() -> u16 {
    static HELD: Mutex<Vec<std::net::TcpListener>> = Mutex::new(Vec::new());
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        // Every process starts somewhere else, which only saves it some tries
        let turn = u64::from(std::process::id()) * 7 + NEXT.fetch_add(1, Ordering::SeqCst);
        let port = 20_000 + (turn % 5_000) as u16 * 2;
        let Ok(held) = std::net::TcpListener::bind(("127.0.0.1", port + 1)) else { continue };
        if std::net::TcpListener::bind(("0.0.0.0", port)).is_ok() && std::net::UdpSocket::bind(("0.0.0.0", port)).is_ok() {
            HELD.lock().unwrap().push(held);
            return port;
        }
    }
}

/// One test's part of a long check whose cases are dealt out over several tests (`shares!`).
#[derive(Clone, Copy, Debug)]
pub struct Share {
    pub part: usize,
    pub of: usize,
}

impl Share {
    /// The cases that are this part's.
    pub fn of<T>(self, cases: impl IntoIterator<Item = T>) -> impl Iterator<Item = T> {
        cases.into_iter().skip(self.part).step_by(self.of)
    }
}

/// Makes a check that takes a `Share` into one test per name, so a long one runs on several cores and CI runners: `shares!(check: a, b, c);`
#[macro_export]
macro_rules! shares {
    ($check:ident: $($name:ident),+ $(,)?) => {
        mod $check {
            const NAMES: &[&str] = &[$(stringify!($name)),+];
            $(#[test]
            fn $name() {
                let part = NAMES.iter().position(|n| *n == stringify!($name)).unwrap();
                super::$check($crate::testing::Share { part, of: NAMES.len() });
            })+
        }
    };
}

/// The frames FakeHost::stream_frames holds.
struct HeldFrames(Vec<StreamFrame>);

impl FrameStore for HeldFrames {
    fn stream_frames(&self) -> Vec<StreamFrame> {
        self.0.clone()
    }
    fn stream_frame(&self, source_id: Option<&str>) -> Option<StreamFrame> {
        self.0.iter().find(|f| source_id.is_none_or(|id| f.source_id == id)).cloned()
    }
    fn replace_frame(&self, _source_id: Option<&str>, _frame: Frame, _number: u64) -> bool {
        false
    }
}

/// The reading FakeHost::sensor_reading holds.
struct HeldReading(Arc<Mutex<Option<Value>>>);

impl SensorReader for HeldReading {
    fn reading(&self, _source_id: Option<&str>) -> Option<Value> {
        self.0.lock().unwrap().clone()
    }
}

/// A host with nothing streaming that writes down every call (calls) and event (events), for testing a plugin on its own.
#[derive(Default)]
pub struct FakeHost {
    /// What wants_extra_cameras() answers.
    pub extras_wanted: bool,
    /// Every source added, in order.
    pub stream_sources: Vec<Arc<dyn StreamSource>>,
    pub calls: Vec<String>,
    pub events: Vec<Event>,
    /// Every pick_file, in order.
    pub dialogs: Vec<crate::host::FileDialog>,
    /// Every set_colour_stage, in order, as (owner, stage).
    pub colour_stages: Vec<(String, Option<ColourStage>)>,
    /// The stages for streams behind the panels, by source.
    pub left_colour_stages: Vec<(String, Option<ColourStage>)>,
    /// What each owner last put on change_packets.
    pub packets: HashMap<String, Option<Arc<dyn PacketStepFactory>>>,
    /// What plugin_config() answers, by plugin name.
    pub plugin_configs: HashMap<String, Value>,
    /// What setting_revision() counts: the clock, and when each dotted path of a plugin's config last moved.
    pub revision_clock: u64,
    pub revisions: Vec<(String, String, u64)>,
    /// Stands in for a plugin's own rules in apply_preset: puts right the config it was given, as a plugin does for settings that depend on each other.
    pub preset_rules: Option<fn(&str, &mut Value)>,
    /// Every lens hold_for_lens was given.
    pub held_lenses: Vec<Option<String>>,
    /// Plugins has_plugin() says are there.
    pub plugins: Vec<String>,
    /// What share() put in, for shared() to read.
    pub registry: crate::host::Registry,
    /// What plugin_settings() lists.
    pub settings: Vec<PluginSettings>,
    pub streaming: bool,
    pub focused: Option<String>,
    /// What picked_source_id() answers instead of the focused one.
    pub picked: Option<String>,
    pub view: View,
    /// What view_aspect() answers.
    pub aspect: f32,
    /// Every set_view, oldest first.
    pub view_changes: Vec<ViewChange>,
    /// What took the view ("" for nobody): take_view fails for anyone else, as the real host's does.
    pub view_owner: String,
    /// Every steer_view, as (zoom, pan_x, pan_y).
    pub steered: Vec<(f32, f32, f32)>,
    /// Timers pending from Host::schedule, as (after_ms, token), oldest first.
    pub scheduled: Vec<(u64, String)>,
    /// What the poster's posts carried, as (token, data), in order; take them out to deliver them.
    pub posted: Arc<Mutex<Vec<(String, Value)>>>,
    /// What shortcut_actions() lists; run_action answers "{id} ran" for these.
    pub actions: Vec<(String, ActionSpec)>,
    /// What run_action answers for an action id instead of "ran": a text, or None for a control that's off.
    pub action_answers: HashMap<String, Option<String>>,
    /// What plugin_off answers for a plugin's name.
    pub plugins_off: HashMap<String, String>,
    /// Every tell().
    pub told: Vec<String>,
    /// What why_not answers for an action id.
    pub action_reasons: HashMap<String, String>,
    /// What an action does to a plugin's config when it runs, by action id: the plugin and the config it is left with.
    pub action_effects: HashMap<String, (String, Value)>,
    /// How often toggle_window ran: it shows, then hides.
    pub window_toggles: u32,
    pub window_active: bool,
    /// The phone's camera is off (set_camera_on(false) turns it off too).
    pub camera_off: bool,
    pub camera_covered: bool,
    /// run_action panics for this one.
    pub panics_on: String,
    /// What background_streams() lists.
    pub background: Vec<BackgroundStream>,
    /// What camera_name() knows, and the stream carries_picture() is true for.
    pub names: HashMap<String, String>,
    pub carrier: Option<String>,
    /// What running_cameras() lists; the focused one alone when this is left empty.
    pub running: Vec<crate::host::RunningCamera>,
    /// Whether pick_on_preview() says there is a preview to pick on.
    pub can_pick: bool,
    /// The corners each pick_on_preview() started from.
    pub picks: Vec<Option<[[f32; 2]; 4]>>,
    /// The warp the preview was last told about.
    pub warp: Option<[f32; 9]>,
    /// What each owner last asked the preview to follow, as (stream shown, stream drawn).
    pub follows: HashMap<String, (String, String)>,
    /// Host::preview_composited by owner
    pub composited: HashMap<String, String>,
    /// What can_turn_camera_off() answers instead of (false, "Not streaming").
    pub can_turn_off: Option<(bool, String)>,
    /// What vision_state() answers instead of "off".
    pub vision: Option<String>,
    /// What vision_state() says once someone has asked for people, as the real service moves on to loading.
    pub vision_after_want: Option<String>,
    /// What vision_pack() answers.
    pub pack: crate::vision::VisionPack,
    /// What matting_state() answers instead of "off", and matting_pack() answers.
    pub matting: Option<String>,
    pub matting_pack: crate::vision::VisionPack,
    /// What tracked_people() answers for each source id.
    pub tracked: HashMap<String, (Vec<Value>, u32)>,
    /// What faces_seen() answers for each source id.
    pub faces: HashMap<String, u32>,
    /// What packets_problem() answers instead of "".
    pub packets_problem: String,
    /// The newest frame of each stream, as frames() hands them out.
    pub stream_frames: Vec<StreamFrame>,
    /// The picture each set_ui_image last set, by (ui, property).
    pub images: HashMap<(String, String), Frame>,
    /// A start is waking the phone (is_starting), or the stream is stopping to start again (is_restarting).
    pub starting: bool,
    pub restarting: bool,
    /// How many streams run (stream_count) while one does; 1 when this is left alone.
    pub streams: Option<u32>,
    /// The camera was turned off by a rule, not by hand (is_camera_off_auto).
    pub camera_off_auto: bool,
    /// What canvas_size() answers: Setup's canvas, or (None, None) for Auto.
    pub canvas: (Option<u32>, Option<u32>),
    /// Every send_notification, as (title, body, urgent).
    pub notifications: Vec<(String, String, bool)>,
    /// What preset_plugins() lists, in order; apply_preset hands each one's config to the plugin_configs entry.
    pub preset_plugins: Vec<String>,
    /// What reduced_motion() says: (reduced, off).
    pub reduced_motion: (bool, bool),
    /// The words preset_words() gives for a plugin; its saved settings as text without any.
    pub preset_words: std::collections::BTreeMap<String, String>,
    /// What plugin_looks() lists.
    pub looks: Vec<crate::host::PluginLook>,
    /// What's on the clipboard: copy_text puts text there unless the clipboard is deaf (Wayland ignores a copy from a window
    /// in the background).
    pub clipboard: Option<String>,
    pub clipboard_deaf: bool,
    /// The banners that are up, as (key, issue): show_issue puts one up in place of that key's, clear_issue takes it down.
    pub issues: Vec<(String, Issue)>,
    /// When each key's latest banner goes by itself.
    pub untils: HashMap<String, Until>,
    /// What each plugin has on the preview, by owner.
    pub layers: HashMap<String, PreviewLayer>,
    /// The messages on each stream, by (owner, source id).
    pub preview_messages: HashMap<(String, String), PreviewMessage>,
    /// The passes plugins put on the preview, by owner.
    pub passes: HashMap<String, Arc<dyn crate::preview::PreviewPass>>,
    /// What sensor_status() answers instead of {"state": "off"}.
    pub sensor_status: Option<Value>,
    /// What the sensors' reading() answers, as SensorReading's fields.
    pub sensor_reading: Arc<Mutex<Option<Value>>>,
    /// What still_caps() answers: the lens's photo options as JSON, or None for a stream that can't take photos.
    pub still_caps: Option<Value>,
    /// What still_busy() answers; take_still() then refuses, as it does for a camera that went.
    pub still_busy: bool,
    /// The photos asked for, as (options, folder) in order.
    pub stills_taken: Vec<(Value, String)>,
    /// The source id each photo in stills_taken was asked for on.
    pub still_sources: Vec<Option<String>>,
    /// While set, the photo calls only answer for this source id, as for a host where it's one of several streams: any other (or None) finds no stream.
    pub still_only_for: Option<String>,
    /// What picture_hidden() answers.
    pub picture_hidden: bool,
    /// What set_hiding() was told, as (owner, source id, on) in order.
    pub hiding: Vec<(String, Option<String>, bool)>,
    /// What hidden_flag hands out (None: no flag).
    pub hidden_flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// What stream_on_camera() answers, as (slot, source id, width, height).
    pub cameras: Vec<(u32, String, Option<u32>, Option<u32>)>,
    /// What cameras() answers: every source there is.
    pub all_cameras: Vec<crate::joined::CameraInfo>,
    /// Sources has_streamed() is true for besides the ones that stream.
    pub streamed: Vec<String>,
    /// What config_at() and actions_at() answer for a camera, by (camera, plugin).
    pub configs_at: HashMap<(String, String), Value>,
    pub actions_there: HashMap<(String, String), Vec<ActionSpec>>,
    /// What show_picture() last said.
    pub picture: Option<crate::joined::PictureNow>,
    /// Streams is_streaming_from() says run, besides the focused one while streaming.
    pub live: Vec<String>,
    /// What hand_over_stream() answers: whether a move began.
    pub hands_over: bool,
    /// What frames() hands out in place of stream_frames, for a test that changes the frames as it goes.
    pub frame_store: Option<Arc<dyn FrameStore>>,
    /// The owners that want_frames says need frames now.
    pub frames_wanted: std::collections::BTreeSet<String>,
    /// What Host::sends_streams said last, and the sources Host::streams_small says yes to.
    pub sends: Vec<String>,
    pub small: std::collections::BTreeSet<String>,
    /// What phone_state() answers for any stream: the last /v1/state, or None.
    pub phone_state: Option<Value>,
    /// How many frames of history each owner asked for with want_frame_history (owners asking for 0 are left out).
    pub history_wanted: std::collections::BTreeMap<String, usize>,
    /// What device_config() answers for a source id, as (source id, plugin) to settings; {} for the rest.
    pub device_configs: HashMap<(String, String), Value>,
    /// What diagnostics_report() answers.
    pub report: String,
    /// What set_plugin_hues last said (None until it's called).
    pub plugin_hues: Option<bool>,
    /// What set_look last said (None until it's called).
    pub look: Option<crate::host::Look>,
    /// What set_appearance last said (None until it's called).
    pub appearance: Option<crate::host::Appearance>,
    /// What set_power_saving last said (None until it's called).
    pub power_saving: Option<bool>,
    /// What the plugin last offered the status bar (offer_bar_stats), and the ids pinned to it (bar_pins), which pin_to_bar changes.
    pub bar_offers: Vec<crate::bar::BarStat>,
    /// What the window itself reads out (the camera, frame rate and throughput), which bar_stat() answers besides the offers.
    pub bar_own: Vec<crate::bar::BarStat>,
    pub bar_pinned: Vec<String>,
    next_request: u64,
}

struct FakePoster(Arc<Mutex<Vec<(String, Value)>>>);

impl Poster for FakePoster {
    fn post(&self, token: &str, data: Value) {
        self.0.lock().unwrap().push((token.to_string(), data));
    }
}

impl FakeHost {
    pub fn new() -> FakeHost {
        FakeHost::default()
    }

    fn note(&mut self, call: impl Into<String>) {
        self.calls.push(call.into());
    }

    /// A plugin's config changed from `old` to `new`: what moved gets a new revision, as the real host does when a plugin saves.
    fn moved(&mut self, plugin: &str, old: &Value, new: &Value) {
        let paths: Vec<String> = crate::settings::leaf_changes(old, new).into_iter().map(|(path, _, _)| path).collect();
        if paths.is_empty() {
            return;
        }
        self.revision_clock += 1;
        for path in paths {
            self.revisions.retain(|(p, k, _)| !(p == plugin && *k == path));
            self.revisions.push((plugin.to_string(), path, self.revision_clock));
        }
    }

    /// The person set a plugin's config to `new` by hand: it is stored as it is and what moved counts as touched.
    pub fn edit_by_hand(&mut self, plugin: &str, new: Value) {
        let old = self.plugin_configs.insert(plugin.to_string(), new.clone()).unwrap_or(Value::Null);
        self.moved(plugin, &old, &new);
    }

    fn request(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId(self.next_request)
    }
}

impl HostSettings for FakeHost {
    fn schedule_save(&mut self) {
        self.note("schedule_save");
    }
    fn save_now(&mut self) {
        self.note("save_now");
    }
    fn plugin_config(&self, name: &str) -> Option<Value> {
        self.plugin_configs.get(name).cloned()
    }
    fn apply_preset(&mut self, name: &str, cfg: &Value) {
        self.note(format!("apply_preset {name} {cfg}"));
        if self.plugin_configs.contains_key(name) {
            let mut cfg = cfg.clone();
            if let Some(rules) = self.preset_rules {
                rules(name, &mut cfg);
            }
            let old = self.plugin_configs.insert(name.to_string(), cfg.clone()).unwrap_or(Value::Null);
            self.moved(name, &old, &cfg);
        }
    }
    fn setting_revision(&self, plugin: &str, key: &str) -> u64 {
        self.revisions.iter().filter(|(p, k, _)| p == plugin && crate::settings::paths_overlap(k, key)).map(|(_, _, at)| *at).max().unwrap_or(0)
    }
    fn reduced_motion(&self) -> (bool, bool) {
        self.reduced_motion
    }
    fn config_at(&self, camera: &str, plugin: &str) -> Option<Value> {
        self.configs_at.get(&(camera.to_string(), plugin.to_string())).cloned()
    }
    fn preset_plugins(&self) -> Vec<String> {
        self.preset_plugins.clone()
    }
    fn preset_words(&self, name: &str, saved: &Value) -> String {
        self.preset_words.get(name).cloned().unwrap_or_else(|| crate::settings::on_words(saved))
    }
    fn preset_changed(&self, name: &str, saved: &Value) -> bool {
        self.plugin_configs.get(name).is_some_and(|now| crate::settings::moved_away(saved, now, &json!({})))
    }
    fn plugin_settings(&self) -> Vec<PluginSettings> {
        self.settings.clone()
    }
    fn running_plugins(&self) -> Vec<(String, String)> {
        self.plugins.iter().map(|p| (p.clone(), p.clone())).collect()
    }
    fn plugin_looks(&self) -> Vec<crate::host::PluginLook> {
        self.looks.clone()
    }
    fn device_config(&self, source_id: Option<&str>, plugin_name: &str) -> Value {
        source_id.and_then(|id| self.device_configs.get(&(id.to_string(), plugin_name.to_string()))).cloned().unwrap_or_else(|| json!({}))
    }
    fn has_device_settings(&self, _name: &str) -> bool {
        false
    }
    fn saved_source_ids(&self, prefix: &str) -> Vec<String> {
        let ids: std::collections::BTreeSet<&String> = self.device_configs.keys().map(|(id, _)| id).filter(|id| id.starts_with(prefix)).collect();
        ids.into_iter().cloned().collect()
    }
    fn switch_device(&mut self, prev: Option<&str>, new: Option<&str>) {
        self.note(format!("switch_device {prev:?} {new:?}"));
    }
    fn forget_device_settings(&mut self, name: &str) {
        self.note(format!("forget_device_settings {name}"));
    }
    fn move_device_settings(&mut self, old: &str, new: &str) {
        self.note(format!("move_device_settings {old} {new}"));
    }
}

impl HostStreams for FakeHost {
    fn is_streaming(&self) -> bool {
        self.streaming
    }
    fn is_starting(&self) -> bool {
        self.starting
    }
    fn is_restarting(&self) -> bool {
        self.restarting
    }
    fn is_streaming_from(&self, source_id: Option<&str>) -> bool {
        (self.streaming && source_id.map(str::to_string) == self.focused) || source_id.is_some_and(|id| self.live.iter().any(|l| l == id))
    }
    fn stream_count(&self) -> u32 {
        if self.streaming { self.streams.unwrap_or(1) } else { 0 }
    }
    fn wants_extra_cameras(&self) -> bool {
        self.extras_wanted
    }
    fn start_stream(&mut self, interactive: bool) {
        self.note(format!("start_stream {interactive}"));
        self.starting = true; // like the real host: waking the phone until the stream starts or fails
    }
    fn start_again(&mut self, source_id: Option<&str>) {
        self.note(format!("start_again {source_id:?}"));
    }
    fn stop_stream(&mut self, source_id: Option<&str>) {
        self.note(format!("stop_stream {source_id:?}"));
        self.starting = false;
    }
    fn stop_all_streams(&mut self) {
        self.note("stop_all_streams");
    }
    fn reconnect_stream(&mut self) {
        self.note("reconnect_stream");
    }
    fn reconnect_source(&mut self, source_id: &str) {
        self.note(format!("reconnect_source {source_id}"));
    }
    fn hand_over_stream(&mut self, route: &RouteSpec, source_id: Option<&str>) -> bool {
        self.note(format!("hand_over_stream {route:?} {}", source_id.unwrap_or_default()));
        self.hands_over
    }
    fn focused_source_id(&self) -> Option<String> {
        self.focused.clone()
    }
    fn picked_source_id(&self) -> Option<String> {
        self.picked.clone().or_else(|| self.focused.clone())
    }
    fn streams_small(&self, source_id: &str) -> bool {
        self.small.contains(source_id)
    }
    fn background_streams(&self) -> Vec<BackgroundStream> {
        self.background.clone()
    }
    fn has_streamed(&self, source_id: &str) -> bool {
        self.streamed.iter().any(|id| id == source_id) || self.running.iter().any(|c| c.source_id == source_id)
    }
    fn camera_name(&self, source_id: &str) -> Option<String> {
        self.names.get(source_id).cloned()
    }
    fn carries_picture(&self, source_id: &str) -> bool {
        self.carrier.as_deref() == Some(source_id)
    }
    fn running_cameras(&self) -> Vec<crate::host::RunningCamera> {
        if self.running.is_empty() {
            let alone = |id: &String| crate::host::RunningCamera { source_id: id.clone(), name: id.clone(), ..Default::default() };
            return self.focused.iter().map(alone).collect();
        }
        let mut all = self.running.clone();
        all.sort_by_key(|c| Some(&c.source_id) != self.focused.as_ref());
        all
    }
    fn pick_source(&mut self, source_id: Option<&str>) -> bool {
        self.note(format!("pick_source {source_id:?}"));
        false
    }
    fn main_stream(&self) -> Option<(String, String)> {
        None
    }
    fn make_main(&mut self, _source_id: &str) -> bool {
        false
    }
    fn update_stream_output(&mut self, change: OutputChange, source_id: Option<&str>) {
        self.note(format!("update_stream_output {change:?} for {}", source_id.unwrap_or("the shown stream")));
    }
    fn canvas_size(&self) -> (Option<u32>, Option<u32>) {
        self.canvas
    }
    fn restart_vcam_canvas(&mut self, width: u32, height: u32, _shows_command: bool) -> RequestId {
        self.note(format!("restart_vcam_canvas {width}x{height}"));
        self.request()
    }
    fn stream_output(&self, _source_id: &str) -> String {
        String::new()
    }
    fn stream_on_camera(&self, slot: u32) -> Option<(String, Option<u32>, Option<u32>)> {
        self.cameras.iter().find(|c| c.0 == slot).map(|c| (c.1.clone(), c.2, c.3))
    }
    fn remove_extra_cameras(&mut self) -> RequestId {
        self.note("remove_extra_cameras");
        self.request()
    }
    fn phone_control(&mut self, source_id: Option<&str>, body: &Value) {
        self.note(format!("phone_control {source_id:?} {body}"));
    }
    fn phone_state(&self, _source_id: Option<&str>) -> Option<Value> {
        self.phone_state.clone()
    }
    fn request_phone_state(&mut self, source_id: Option<&str>) {
        self.note(format!("request_phone_state {source_id:?}"));
    }
}

impl HostCamera for FakeHost {
    fn is_camera_on(&self) -> bool {
        !self.camera_off
    }
    fn is_camera_covered(&self) -> bool {
        self.camera_covered
    }
    fn is_camera_off_auto(&self) -> bool {
        self.camera_off && self.camera_off_auto
    }
    fn can_turn_camera_off(&self) -> (bool, String) {
        self.can_turn_off.clone().unwrap_or((false, "Not streaming".into()))
    }
    fn set_camera_on(&mut self, on: bool, auto: bool) {
        self.camera_off = !on;
        self.camera_off_auto = auto && !on;
        self.note(format!("set_camera_on {on} {auto}"));
    }
}

impl HostSources for FakeHost {
    fn add_stream_source(&mut self, source: Arc<dyn StreamSource>) {
        self.note(format!("add_stream_source {}", source.id()));
        self.stream_sources.push(source);
    }
    fn remove_stream_source(&mut self, source_id: &str) {
        self.note(format!("remove_stream_source {source_id}"));
    }
    fn stream_source(&mut self, source_id: &str) {
        self.note(format!("stream_source {source_id}"));
    }
    fn cameras(&self) -> Vec<crate::joined::CameraInfo> {
        self.all_cameras.clone()
    }
    fn use_in_picture(&mut self, source_id: Option<&str>, on: bool) {
        self.note(format!("use_in_picture {} {on}", source_id.unwrap_or("a new source")));
    }
}

impl HostShell for FakeHost {
    fn show_issue(&mut self, key: &str, issue: Issue, until: Until) {
        self.note(format!("show_issue {key} {}", issue.title));
        self.issues.retain(|(k, _)| k != key);
        self.issues.push((key.to_string(), issue));
        self.untils.insert(key.to_string(), until);
    }
    fn clear_issue(&mut self, key: Option<&str>, issue: Option<&Issue>) {
        self.note(format!("clear_issue {key:?}"));
        // Given an issue, only that one comes down: another that took its key stays, as the real host's does
        if issue.is_some_and(|issue| !self.issues.iter().any(|(k, shown)| Some(k.as_str()) == key && shown == issue)) {
            return;
        }
        self.issues.retain(|(k, _)| key.is_some_and(|key| k != key));
    }
    fn send_notification(&mut self, title: &str, body: &str, urgent: bool) {
        self.note(format!("send_notification {title}"));
        self.notifications.push((title.to_string(), body.to_string(), urgent));
    }
    fn set_keep_in_tray(&mut self, keep: bool) {
        self.note(format!("set_keep_in_tray {keep}"));
    }
    fn toggle_window(&mut self) -> bool {
        self.note("toggle_window");
        self.window_toggles += 1;
        self.window_toggles % 2 == 1
    }
    fn quit_app(&mut self, reason: &str) {
        self.note(format!("quit_app {reason}"));
    }
    fn restart_app(&mut self) -> bool {
        self.note("restart_app");
        false
    }
    fn diagnostics_report(&self, _own: &[(String, String)]) -> String {
        self.report.clone()
    }
    fn open_settings(&mut self, tab: &str) {
        self.note(format!("open_settings {tab}"));
    }
    fn switch_on_plugin(&mut self, name: &str) {
        self.note(format!("switch_on_plugin {name}"));
    }
    fn shortcut_actions(&self) -> Vec<(String, ActionSpec)> {
        self.actions.clone()
    }
    fn actions_at(&mut self, plugin: &str, camera: &str) -> Vec<ActionSpec> {
        let there = self.actions_there.get(&(camera.to_string(), plugin.to_string())).cloned();
        there.unwrap_or_else(|| self.actions.iter().filter(|(p, _)| p == plugin).map(|(_, a)| a.clone()).collect())
    }
    fn run_action(&mut self, plugin: &str, id: &str, params: &Value) -> Option<String> {
        self.note(format!("run_action {plugin} {id} {params}"));
        assert_ne!(id, self.panics_on, "asked to panic");
        let there = params["camera"].as_str().filter(|camera| self.focused.as_deref() != Some(*camera));
        if let (Some(camera), Some((name, config))) = (there, self.action_effects.get(id).cloned()) {
            self.configs_at.insert((camera.to_string(), name), config);
        } else if let Some((name, config)) = self.action_effects.get(id).cloned() {
            let old = self.plugin_configs.insert(name.clone(), config.clone()).unwrap_or(Value::Null);
            self.moved(&name, &old, &config);
        }
        if let Some(answer) = self.action_answers.get(id) {
            return answer.clone();
        }
        self.actions.iter().any(|(p, a)| p == plugin && a.id == id).then(|| format!("{id} ran"))
    }
    fn why_not(&mut self, _plugin: &str, id: &str, _params: &Value) -> Option<String> {
        self.action_reasons.get(id).cloned()
    }
    fn plugin_off(&self, name: &str) -> Option<String> {
        self.plugins_off.get(name).cloned()
    }
    fn tell(&mut self, text: &str) {
        self.told.push(text.into());
    }
    fn release_action(&mut self, plugin: &str, id: &str, params: &Value) {
        self.note(format!("release_action {plugin} {id} {params}"));
    }
    fn window_active(&self) -> bool {
        self.window_active
    }
    fn copy_text(&mut self, text: &str) {
        self.note(format!("copy_text {text}"));
        if !self.clipboard_deaf {
            self.clipboard = Some(text.to_string());
        }
    }
    fn clipboard_text(&mut self) -> Option<String> {
        self.clipboard.clone()
    }
    fn set_shortcut_menu(&mut self, bindings: Option<Vec<crate::ui::ShortcutEntry>>) {
        self.note(format!("set_shortcut_menu {}", serde_json::to_string(&bindings).unwrap_or_default()));
    }
    fn open_url(&mut self, url: &str) {
        self.note(format!("open_url {url}"));
    }
    fn set_plugin_hues(&mut self, on: bool) {
        self.note(format!("set_plugin_hues {on}"));
        self.plugin_hues = Some(on);
    }
    fn set_look(&mut self, look: crate::host::Look) {
        self.note(format!("set_look {}", look.name()));
        self.look = Some(look);
    }
    fn set_appearance(&mut self, appearance: crate::host::Appearance) {
        self.note(format!("set_appearance {appearance:?}"));
        self.appearance = Some(appearance);
    }
    fn pick_file(&mut self, dialog: &FileDialog) -> Option<RequestId> {
        self.note(format!("pick_file {:?} {}", dialog.kind, dialog.title));
        self.dialogs.push(dialog.clone());
        Some(self.request())
    }
}

impl HostUi for FakeHost {
    fn set_ui_props(&mut self, ui: &str, props: &Value) {
        self.note(format!("set_ui_props {ui} {props}"));
    }
    fn update_tray_action(&mut self, action: &TrayAction) {
        self.note(format!("update_tray_action {}", action.id));
    }
    fn refresh_frame_step(&mut self) {
        self.note("refresh_frame_step");
    }
    fn set_ui_image(&mut self, ui: &str, prop: &str, frame: &Frame) {
        self.note(format!("set_ui_image {ui} {prop} {}x{}", frame.width, frame.height));
        self.images.insert((ui.to_string(), prop.to_string()), frame.clone());
    }
    fn refresh_actions(&mut self) {
        self.note("refresh_actions");
    }
    fn open_window(&mut self, id: &str, window: &crate::ui::WindowSpec) {
        self.note(format!("open_window {id} {}", window.ui.component));
    }
    fn sends_streams(&mut self, sources: &[String]) {
        self.sends = sources.to_vec();
    }
    fn show_picture(&mut self, now: &crate::joined::PictureNow) {
        self.picture = Some(now.clone());
    }
    fn open_picture(&mut self) {
        self.note("open_picture");
    }
    fn offer_bar_stats(&mut self, stats: &[crate::bar::BarStat]) {
        self.bar_offers = stats.to_vec();
    }
    fn bar_pins(&self) -> Vec<String> {
        self.bar_pinned.clone()
    }
    fn pin_to_bar(&mut self, id: &str, pinned: bool) {
        self.note(format!("pin_to_bar {id} {pinned}"));
        let was = self.bar_pinned.iter().any(|p| p == id);
        if pinned && !was {
            self.bar_pinned.push(id.to_string());
        } else if !pinned && was {
            self.bar_pinned.retain(|p| p != id);
        } else {
            return;
        }
        let pinned = self.bar_pinned.clone();
        self.events.push(Event::BarPinsChanged { pinned });
    }
    fn bar_stat(&self, id: &str) -> Option<crate::bar::BarStat> {
        self.bar_own.iter().chain(&self.bar_offers).find(|s| s.id == id).cloned()
    }
    fn close_window(&mut self, id: &str) {
        self.note(format!("close_window {id}"));
    }
}

impl HostView for FakeHost {
    fn hold_for_lens(&mut self, lens: Option<&str>) {
        self.held_lenses.push(lens.map(str::to_string));
    }
    fn view(&self) -> View {
        self.view.clone()
    }
    fn view_aspect(&self) -> f32 {
        self.aspect
    }
    fn set_view(&mut self, change: ViewChange) {
        self.note(format!("set_view {change:?}"));
        self.view_changes.push(change.clone());
        let v = &mut self.view;
        if let Some(z) = change.zoom { v.zoom = z; }
        if let Some(x) = change.pan_x { v.pan_x = x; }
        if let Some(y) = change.pan_y { v.pan_y = y; }
        if let Some(f) = change.flip_h { v.flip_h = f; }
        if let Some(f) = change.flip_v { v.flip_v = f; }
        if let Some(r) = change.rotation { v.rotation = r; }
        if let Some(s) = change.stretch_x { v.stretch_x = s; }
        if let Some(s) = change.stretch_y { v.stretch_y = s; }
        if let Some(d) = change.distortion { v.distortion = d; }
    }
    fn take_view(&mut self, owner: &str) -> bool {
        self.note(format!("take_view {owner}"));
        if !self.view_owner.is_empty() && self.view_owner != owner {
            return false;
        }
        self.view_owner = owner.to_string();
        true
    }
    fn steer_view(&mut self, owner: &str, zoom: f32, pan_x: f32, pan_y: f32) {
        self.note(format!("steer_view {owner} {zoom} {pan_x} {pan_y}"));
        self.steered.push((zoom, pan_x, pan_y));
    }
    fn release_view(&mut self, owner: &str) {
        self.note(format!("release_view {owner}"));
        if self.view_owner == owner {
            self.view_owner.clear();
        }
    }
}

impl HostVision for FakeHost {
    fn set_power_saving(&mut self, on: bool) {
        self.note(format!("set_power_saving {on}"));
        self.power_saving = Some(on);
    }
    fn vision_state(&self) -> String {
        self.vision.clone().unwrap_or_else(|| "off".into())
    }
    fn want_people(&mut self, owner: &str, on: bool) {
        self.note(format!("want_people {owner} {on}"));
        if let (true, Some(next)) = (on, self.vision_after_want.clone()) {
            self.vision = Some(next);
        }
    }
    fn want_heads(&mut self, owner: &str, on: bool) {
        self.note(format!("want_heads {owner} {on}"));
    }
    fn want_faces(&mut self, owner: &str, on: bool) {
        self.note(format!("want_faces {owner} {on}"));
    }
    fn faces_seen(&self, source_id: &str) -> u32 {
        self.faces.get(source_id).copied().unwrap_or(0)
    }
    fn tracked_people(&self, source_id: Option<&str>) -> (Vec<Value>, u32) {
        self.tracked.get(source_id.unwrap_or("")).cloned().unwrap_or_default()
    }
    fn vision_pack(&self) -> crate::vision::VisionPack {
        self.pack.clone()
    }
    fn download_vision(&mut self) {
        self.note("download_vision");
    }
    fn matting_state(&self) -> String {
        self.matting.clone().unwrap_or_else(|| "off".into())
    }
    fn matting_pack(&self) -> crate::vision::VisionPack {
        self.matting_pack.clone()
    }
    fn download_matting(&mut self) {
        self.note("download_matting");
    }
}

impl HostFrames for FakeHost {
    fn frames(&self) -> Arc<dyn FrameStore> {
        if let Some(store) = &self.frame_store {
            return store.clone();
        }
        if self.stream_frames.is_empty() { Arc::new(NoFrames) } else { Arc::new(HeldFrames(self.stream_frames.clone())) }
    }
    fn want_frames(&mut self, owner: &str, on: bool) {
        if on {
            self.frames_wanted.insert(owner.to_string());
        } else {
            self.frames_wanted.remove(owner);
        }
    }
    fn want_frame_history(&mut self, owner: &str, frames: usize) {
        if frames > 0 {
            self.history_wanted.insert(owner.to_string(), frames);
        } else {
            self.history_wanted.remove(owner);
        }
    }
}

impl HostMotion for FakeHost {
    fn watch_motion(&mut self, owner: &str, zones: &[[f32; 4]], sensitivity: u32) {
        self.note(format!("watch_motion {owner} {} {sensitivity}", zones.len()));
    }
    fn motion(&self, _owner: &str) -> Vec<u32> {
        Vec::new()
    }
}

impl HostPreview for FakeHost {
    fn set_preview_message(&mut self, owner: &str, source_id: Option<&str>, message: Option<PreviewMessage>) {
        let source = source_id.map(str::to_string).or_else(|| self.focused.clone()).unwrap_or_default();
        self.note(format!("set_preview_message {owner} {source} {}", message.is_some()));
        let key = (owner.to_string(), source);
        match message {
            Some(message) => { self.preview_messages.insert(key, message); }
            None => { self.preview_messages.remove(&key); }
        }
    }
    fn add_preview_layer(&mut self, owner: &str, layer: PreviewLayer) {
        self.note(format!("add_preview_layer {owner}"));
        self.layers.insert(owner.to_string(), layer);
    }
    fn remove_preview_layer(&mut self, owner: &str) {
        self.note(format!("remove_preview_layer {owner}"));
        self.layers.remove(owner);
        self.passes.remove(owner);
    }
    fn add_preview_pass(&mut self, owner: &str, pass: Arc<dyn crate::preview::PreviewPass>) {
        self.note(format!("add_preview_pass {owner}"));
        self.passes.insert(owner.to_string(), pass);
    }
    fn refresh_preview(&mut self) {
        self.note("refresh_preview");
    }
    fn pick_on_preview(&mut self, owner: &str, kind: PickKind, start: Option<[[f32; 2]; 4]>, _hint: &str) -> bool {
        self.note(format!("pick_on_preview {owner} {kind:?}"));
        self.picks.push(start);
        self.can_pick
    }
    fn finish_pick(&mut self, _owner: &str) -> bool {
        false
    }
    fn cancel_pick(&mut self, owner: &str) {
        self.note(format!("cancel_pick {owner}"));
    }
    fn set_preview_warp(&mut self, owner: &str, matrix: Option<[f32; 9]>) {
        self.warp = matrix;
        self.note(format!("set_preview_warp {owner} {}", matrix.is_some()));
    }
    fn preview_shows_own_picture(&self) -> bool {
        let shown = self.focused_source_id();
        !self.follows.values().any(|(s, _)| Some(s) == shown.as_ref()) && !self.composited.values().any(|s| Some(s) == shown.as_ref())
    }
    fn preview_composited(&mut self, owner: &str, source_id: Option<&str>) {
        match source_id {
            Some(s) => self.composited.insert(owner.to_string(), s.to_string()),
            None => self.composited.remove(owner),
        };
    }
    fn preview_follows(&mut self, owner: &str, source_id: Option<&str>, target: Option<&str>) {
        match (source_id, target) {
            (Some(source), Some(target)) => self.follows.insert(owner.to_string(), (source.to_string(), target.to_string())),
            _ => self.follows.remove(owner),
        };
    }
}

impl FakeHost {
    /// Whether a photo call about this source id finds a stream.
    fn still_stream(&self, source_id: Option<&str>) -> bool {
        self.still_only_for.as_deref().is_none_or(|only| source_id == Some(only))
    }
}

impl HostStills for FakeHost {
    fn still_caps(&self, source_id: Option<&str>) -> Option<Value> {
        self.still_stream(source_id).then(|| self.still_caps.clone()).flatten()
    }
    fn take_still(&mut self, options: &Value, folder: &str, source_id: Option<&str>) -> Option<RequestId> {
        if self.still_caps.is_none() || self.still_busy || !self.still_stream(source_id) {
            return None;
        }
        self.stills_taken.push((options.clone(), folder.to_string()));
        self.still_sources.push(source_id.map(String::from));
        Some(self.request())
    }
    fn cancel_still(&mut self, request: RequestId) {
        self.note(format!("cancel_still {}", request.0));
    }
    fn still_busy(&self, source_id: Option<&str>) -> bool {
        self.still_busy && self.still_stream(source_id)
    }
    fn picture_hidden(&self, _source_id: Option<&str>) -> bool {
        self.picture_hidden
    }
    fn set_hiding(&mut self, owner: &str, source_id: Option<&str>, on: bool) {
        self.hiding.push((owner.to_string(), source_id.map(String::from), on));
    }
    fn hidden_flag(&mut self, _source_id: &str) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        self.hidden_flag.clone()
    }
}

impl HostColour for FakeHost {
    fn set_colour_stage(&mut self, owner: &str, stage: Option<ColourStage>, order: i32, _source_id: Option<&str>) {
        self.note(format!("set_colour_stage {owner} {} {order}", stage.is_some()));
        self.colour_stages.push((owner.to_string(), stage));
    }
    fn set_left_colour_stage(&mut self, _owner: &str, stage: Option<ColourStage>, _order: i32, source_id: &str) {
        self.left_colour_stages.push((source_id.to_string(), stage));
    }
    fn colour_split(&mut self, owner: &str, position: Option<f32>) {
        self.note(format!("colour_split {owner} {position:?}"));
    }
}

impl HostSensors for FakeHost {
    fn want_sensors(&mut self, owner: &str, kinds: &[String]) {
        self.note(format!("want_sensors {owner} {kinds:?}"));
    }
    fn sensor_status(&self, _source_id: Option<&str>) -> Value {
        self.sensor_status.clone().unwrap_or_else(|| json!({"state": "off"}))
    }
    fn sensors(&self) -> Arc<dyn SensorReader> {
        Arc::new(HeldReading(self.sensor_reading.clone()))
    }
}

impl HostPackets for FakeHost {
    fn packets_problem(&self) -> String {
        self.packets_problem.clone()
    }
    fn change_packets(&mut self, owner: &str, factory: Option<Arc<dyn PacketStepFactory>>) {
        self.note(format!("change_packets {owner} {}", factory.is_some()));
        self.packets.insert(owner.to_string(), factory);
    }
}

impl Host for FakeHost {
    fn emit(&mut self, event: Event) {
        self.events.push(event);
    }
    fn has_plugin(&self, name: &str) -> bool {
        self.plugins.iter().any(|p| p == name)
    }
    fn schedule(&mut self, after_ms: u64, token: &str) {
        self.scheduled.retain(|(_, t)| t != token);
        self.scheduled.push((after_ms, token.to_string()));
    }
    fn cancel_schedule(&mut self, token: &str) {
        self.scheduled.retain(|(_, t)| t != token);
    }
    fn share(&mut self, owner: &str, name: &str, value: Option<Value>) -> Result<(), String> {
        if let Some(key) = self.registry.set(owner, name, value)? {
            self.events.push(Event::SharedChanged { key });
        }
        Ok(())
    }
    fn shared(&self, key: &str) -> Option<Value> {
        self.registry.get(key)
    }
    fn shared_keys(&self, prefix: &str) -> Vec<String> {
        self.registry.keys(prefix)
    }
    fn poster(&self) -> Option<Arc<dyn Poster>> {
        Some(Arc::new(FakePoster(self.posted.clone())))
    }
    fn want_stats(&mut self, owner: &str, on: bool) {
        self.note(format!("want_stats {owner} {on}"));
    }
    fn want_system(&mut self, owner: &str, on: bool) {
        self.note(format!("want_system {owner} {on}"));
    }
    fn set_effects_step_down(&mut self, on: bool) {
        self.note(format!("set_effects_step_down {on}"));
    }
    fn set_effects_follow_power(&mut self, on: bool) {
        self.note(format!("set_effects_follow_power {on}"));
    }
    fn hold_effects_full(&mut self, on: bool) {
        self.note(format!("hold_effects_full {on}"));
    }
    fn allow_heads(&mut self, on: bool) {
        self.note(format!("allow_heads {on}"));
    }
    fn keep_steps_on_card(&mut self, on: bool) {
        self.note(format!("keep_steps_on_card {on}"));
    }
}

impl FakeHost {
    /// Whether a timer with this token is pending.
    pub fn is_scheduled(&self, token: &str) -> bool {
        self.scheduled.iter().any(|(_, t)| t == token)
    }

    /// The posts so far, taken out.
    pub fn take_posted(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut *self.posted.lock().unwrap())
    }
}

/// One server a FakeWeb was asked to start.
pub struct FakeServed {
    pub serve: crate::web::Serve,
    pub handler: Arc<dyn crate::web::PageHandler>,
    pub stats: Arc<crate::web::ServerStats>,
    /// How many times it was stopped.
    pub stopped: Arc<AtomicU64>,
}

struct FakeServer {
    stats: Arc<crate::web::ServerStats>,
    stopped: Arc<AtomicU64>,
}

impl crate::web::WebServer for FakeServer {
    fn port(&self) -> u16 {
        self.stats.port
    }
    fn stats(&self) -> Arc<crate::web::ServerStats> {
        self.stats.clone()
    }
    fn stop(&self) {
        self.stopped.fetch_add(1, Ordering::SeqCst);
    }
}

/// A Web that opens nothing: it hands out the addresses it's given and keeps what was served, for tests of what a plugin
/// serves.
#[derive(Default)]
pub struct FakeWeb {
    pub addresses: Mutex<Vec<String>>,
    /// Why certificate() fails, instead of answering.
    pub certificate_error: Mutex<Option<String>>,
    /// Why serve() fails, instead of starting.
    pub serve_error: Mutex<Option<String>>,
    /// Every folder and set of hosts a certificate was asked for.
    pub certificates: Mutex<Vec<(PathBuf, Vec<String>)>>,
    pub served: Mutex<Vec<FakeServed>>,
    /// What device_name() finds, by address.
    pub device_names: Mutex<Vec<(std::net::IpAddr, String)>>,
}

impl crate::web::Web for FakeWeb {
    fn addresses(&self) -> Vec<String> {
        self.addresses.lock().unwrap().clone()
    }
    fn certificate(&self, folder: &std::path::Path, hosts: &[String]) -> Result<crate::web::Certificate, String> {
        self.certificates.lock().unwrap().push((folder.to_path_buf(), hosts.to_vec()));
        match self.certificate_error.lock().unwrap().clone() {
            Some(why) => Err(why),
            None => Ok(crate::web::Certificate { cert: folder.join("cert.pem"), key: folder.join("key.pem") }),
        }
    }
    fn serve(&self, _certificate: &crate::web::Certificate, serve: &crate::web::Serve, handler: Arc<dyn crate::web::PageHandler>)
        -> Result<Box<dyn crate::web::WebServer>, String> {
        if let Some(why) = self.serve_error.lock().unwrap().clone() {
            return Err(why);
        }
        let port = if serve.port == 0 { 7482 } else { serve.port };
        let stats = Arc::new(crate::web::ServerStats::new(port, serve.port, false, &serve.label));
        let stopped = Arc::new(AtomicU64::new(0));
        self.served.lock().unwrap().push(FakeServed { serve: serve.clone(), handler, stats: stats.clone(), stopped: stopped.clone() });
        Ok(Box::new(FakeServer { stats, stopped }))
    }
    fn device_name(&self, address: std::net::IpAddr) -> Option<String> {
        self.device_names.lock().unwrap().iter().find(|(at, _)| *at == address).map(|(_, name)| name.clone())
    }
}

/// A value the setting takes that is not `now`.
fn other(spec: &SettingSpec, now: &Value) -> Value {
    match &spec.kind {
        SettingKind::Switch => json!(!now.as_bool().expect("a switch holds true or false")),
        SettingKind::Number { min, max, decimals } => {
            let places = 10f64.powi(*decimals as i32);
            let at = |share: f64| ((min + (max - min) * share) * places).round() / places;
            let now = now.as_f64().expect("a number setting holds a number");
            json!(if (at(0.25) - now).abs() > 1e-9 { at(0.25) } else { at(0.75) })
        }
        SettingKind::Choice(options) => json!(options.iter().map(|(v, _)| v).find(|v| Some(v.as_str()) != now.as_str()).expect("a choice has two options")),
    }
}

/// Whether a plugin lists this action now, and as actions::PHONE_ACTIONS has it.
pub fn is_phone_action(plugin: &str, listed: &[crate::ui::ActionSpec], id: &str) -> bool {
    listed.iter().any(|a| a.id == id && crate::actions::PHONE_ACTIONS.iter().any(|p| (p.plugin, p.id, p.label) == (plugin, id, a.label.as_str())))
}

/// Every declared key is in get_config() at its default, the default passes its own check, and a changed value goes in through apply_preset and comes back out.
pub fn settings_round_trip(plugin: &mut dyn Plugin, host: &mut dyn Host) {
    let specs = plugin.settings();
    assert!(!specs.is_empty(), "the plugin declares settings");
    let fresh = plugin.get_config();
    for spec in &specs {
        let at = get_path(&fresh, &spec.key).unwrap_or_else(|| panic!("{} is in get_config()", spec.key));
        assert!(same_value(at, &spec.default), "{} starts at {at}, declared {}", spec.key, spec.default);
        let checked = spec.check(&spec.default).unwrap_or_else(|why| panic!("the default of {} fails its check: {why}", spec.key));
        assert!(same_value(&checked, &spec.default), "{} default changes in its check", spec.key);
    }
    for spec in &specs {
        let config = plugin.get_config();
        let want = spec.check(&other(spec, &spec.read(&config))).expect("a value inside the range passes");
        let changes = json!({ spec.key.clone(): want.clone() });
        let merged = merge_changes(&specs, &config, changes.as_object().unwrap()).expect("the change is accepted");
        plugin.apply_preset(host, &merged).unwrap_or_else(|_| panic!("{} is accepted by apply_preset", spec.key));
        let now = plugin.get_config();
        let got = get_path(&now, &spec.key).unwrap_or_else(|| panic!("{} is still in get_config()", spec.key));
        assert!(same_value(got, &want), "{} was set to {want} and reads {got}", spec.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test of this file run again as its own process, which makes a scratch folder in `temp` and ends in this way. Gives how many are there after.
    #[cfg(unix)]
    fn left_after(temp: &std::path::Path, end: &str, keep: bool) -> usize {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "testing::tests::a_scratch_folder_goes_with_its_process", "--nocapture"]).env("TELESCOPE_TEST_END", end).env("TMPDIR", temp).env_remove(KEEP_FOLDERS);
        if keep {
            command.env(KEEP_FOLDERS, "1");
        }
        assert!(!command.output().unwrap().status.success(), "it ends as asked");
        std::fs::read_dir(temp).unwrap().count()
    }

    #[cfg(unix)]
    #[test]
    fn a_scratch_folder_goes_with_its_process() {
        if let Ok(end) = std::env::var("TELESCOPE_TEST_END") {
            std::fs::write(scratch_dir("made").join("file"), "x").unwrap();
            if end == "killed" {
                std::process::abort();
            }
            panic!("a test that fails");
        }
        let temp = scratch_dir("temp");
        assert_eq!(left_after(&temp, "failed", false), 0);
        assert_eq!(left_after(&temp, "killed", false), 1, "nothing runs in a process that's killed");
        // Neither a running test's nor anything with another name
        let others = [format!("{SCRATCH}{}-running-0", std::process::id()), format!("{SCRATCH}notes"), "telescope-me".into()].map(|name| temp.join(name));
        others.iter().for_each(|other| std::fs::create_dir(other).unwrap());
        assert_eq!(left_after(&temp, "failed", false), others.len(), "the next start takes the killed one's");
        assert!(others.iter().all(|other| other.exists()));
        assert_eq!(left_after(&temp, "failed", true), others.len() + 1, "kept when asked to");
    }

    #[test]
    fn shares_deal_out_every_case_once() {
        for (cases, of) in [(0, 3), (1, 3), (26, 8), (6, 6)] {
            let mut dealt: Vec<i32> = (0..of).flat_map(|part| Share { part, of }.of(0..cases)).collect();
            dealt.sort();
            assert_eq!(dealt, (0..cases).collect::<Vec<_>>());
        }
    }
}

/// A stream's slot that only hides, for what sends pictures on: `hide_from` waits for the one on its way as the app does.
#[derive(Default)]
pub struct HidingSlot {
    from: AtomicU64,
    sending: crate::media::OnTheWay,
}

impl HidingSlot {
    /// What goes with a picture made under `entered`.
    pub fn leave(self: &Arc<Self>, entered: u64) -> Option<crate::media::Leave> {
        Some(crate::media::Leave { slot: self.clone(), entered, layout: None })
    }
}

impl crate::media::FrameSlot for HidingSlot {
    fn publish(&self, _: Frame) -> u64 {
        0
    }
    fn published(&self) -> Option<Frame> {
        None
    }
    fn replace(&self, _: Frame, _: u64) -> bool {
        false
    }
    fn latest(&self) -> Option<(Frame, u64)> {
        None
    }
    fn wait_newer(&self, _: u64, _: Duration) -> bool {
        false
    }
    fn sending(&self) -> Option<crate::media::Sending<'_>> {
        Some(self.sending.enter())
    }
    fn hide_from(&self, epoch: u64) {
        self.from.store(epoch, Ordering::SeqCst);
        self.sending.wait(Duration::from_secs(5));
    }
    fn owes_hiding(&self, entered: Option<u64>) -> bool {
        entered.is_some_and(|e| e < self.from.load(Ordering::SeqCst))
    }
}
