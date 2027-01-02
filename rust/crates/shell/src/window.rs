//! The window: builds the document from the registered plugins (doc.rs), wires its callbacks back to them and carries
//! out what they ask for (shell::Effect). Streams go through the stream flow (streams.rs).

use crate::doc::{self, CardPlace, HeaderPlace, Piece};
use crate::layout::Region;
use crate::shell::{Effect, State};
use crate::slint_source::{scan, to_json, to_property};
use crate::worker::Running;
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value as SValue};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use telescope_core::bar::{self, BarStat};
use telescope_core::config::{ConfigFile, ACTIVE_CARDS};
use telescope_core::event::Event;
use telescope_core::i18n::{tr, Fields};
use telescope_core::link::{RoutePrefs, StreamRequest};
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_core::services::Services;
use telescope_core::source::Phones;
use telescope_core::ui::{CardSpec, SlintSource, UiEvent, UiSpec};
use telescope_core::{BusSender, Frame, PixelFormat};

static APP_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The binary says which desktop entry its windows belong to before they open (autostart::APP_ID, on a dev copy with -dev).
pub fn use_app_id(id: String) {
    let _ = APP_ID.set(id);
}

/// Called once when the window has been shown (or put in the tray), before the event loop runs.
#[derive(Clone)]
pub struct ShownHook(pub Arc<dyn Fn() + Send + Sync>);

impl std::fmt::Debug for ShownHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ShownHook")
    }
}

/// How the window streams, from the command line.
#[derive(Clone, Debug)]
pub struct WindowOptions {
    pub prefs: RoutePrefs,
    pub request: StreamRequest,
    pub hardware_decode: bool,
    /// The phone app USB pairing offers go to.
    pub package: String,
    /// Start streaming once the window is up.
    pub autostart: bool,
    pub quit_after: Option<u64>,
    /// Save the window as a PPM here once it has drawn.
    pub snapshot: Option<String>,
    /// --minimized: start in the tray (minimized where there's none).
    pub minimized: bool,
    /// Runs once the window is up, for the app to start counting towards confirming an update.
    pub on_shown: Option<ShownHook>,
    /// Runs when a quit is queued, before the event loop ends and the shutdown work, which can take seconds.
    pub on_closing: Option<fn()>,
}

/// Which element of the document a plugin's piece of UI is.
pub(crate) struct PieceRef {
    pub plugin: String,
    pub ui: String,
    pub id: String,
    /// A card's key in the folds, blank for a header widget.
    pub fold_key: String,
}

pub struct Window {
    pub state: Rc<RefCell<State>>,
    pub ui: ComponentInstance,
    pub(crate) pieces: Vec<PieceRef>,
    fold_version: Cell<i32>,
    save_timer: slint::Timer,
    /// Runs from the first change that isn't saved, for changes that keep putting save_timer off.
    save_by: slint::Timer,
    /// Saves that failed in a row, which space out the next tries.
    failed_saves: Cell<u32>,
    /// The controls an outside caller just touched (touched.rs), and the timers that fade and clear their outlines.
    touches: RefCell<crate::touched::Touches>,
    touch_timer: slint::Timer,
    pub(crate) services: Option<Arc<Services>>,
    pub(crate) opts: Option<WindowOptions>,
    pub streams: crate::streams::Streams,
    /// Plugins' pending host.schedule timers, by (plugin, token).
    timers: RefCell<std::collections::BTreeMap<(String, String), slint::Timer>>,
    /// Draws the preview's frames: on Slint's device once it says which, else on the CPU (preview.rs).
    painter: RefCell<Option<Box<dyn crate::preview::Painter>>>,
    /// The event loop was asked to end.
    pub(crate) quitting: Cell<bool>,
    preview_timer: slint::Timer,
    /// The number of the frame the preview shows, so a frame isn't painted twice.
    painted: Cell<u64>,
    /// When the code the windows no longer run was last packed away.
    tidied: Cell<std::time::Instant>,
    /// The number of the picture a thread is reading back from the card for the preview, so one isn't started twice.
    landing: Cell<u64>,
    /// Makes the pictures a start opens onto, while one does.
    opener: RefCell<Option<crate::start_art::Opener>>,
    /// The size the preview was last painted at, to notice a stage that changed under a stalled stream.
    painted_size: Cell<(u32, u32)>,
    /// The stage the last paint filled, so a resized stage can be told from a frame of another size
    painted_stage: Cell<(u32, u32)>,
    painted_source: Cell<u64>,
    // A pass asked for the overlay to be drawn again and it hasn't been yet (the picture it goes on may still be being made)
    overlay_pending: crate::preview::OverlayAsk,
    /// What passes on the preview (tint, analyse, paint) have in hand.
    passes: RefCell<crate::preview_passes::PassWork>,
    /// The layers' shapes last handed to the preview card, so they're only set again when they change.
    layers_drawn: RefCell<(Vec<crate::overlays::LayerPath>, Vec<crate::overlays::LayerText>)>,
    /// The first frame shown has been written to the log.
    logged: Cell<bool>,
    /// The preview's pop-out window while it's open, and the card's popout-asks it last answered.
    popout: RefCell<Option<ComponentInstance>>,
    message_shown: Cell<bool>,
    cadence: RefCell<crate::preview::Cadence>,
    /// It's been fitted to the screen, which it only is as it first opens.
    pub(crate) fitted: Cell<bool>,
    /// Where it may be, and the size its person wants
    pub(crate) place: Rc<crate::screen::Placement>,
    /// The pop-out's, while it is open
    popout_place: RefCell<Option<Rc<crate::screen::Placement>>>,
    /// Windows plugins opened of their own (HostUi::open_window): (plugin, id, window).
    pub(crate) plugin_windows: RefCell<Vec<(String, String, ComponentInstance)>>,
    popout_asks: Cell<i32>,
    painted_gen: Cell<i32>,
    /// The bar's pins that come back from hidden are put in place first and shown after this fires (bar.rs `View::returning`).
    bar_reveal: RefCell<Option<crate::bar::View>>,
    bar_timer: slint::Timer,
    /// Takes the status bar's passing word (Host::tell) away again.
    said_timer: slint::Timer,
    /// The bar's pins, one row for each pin that has had one. It is changed in place, never replaced, so each pin's element in the bar
    /// lives on (and keeps its motion, or a drag that is under way) while a row's numbers change.
    bar_rows: Rc<VecModel<SValue>>,
    /// The list of what's on: its rows and the bar's chips, changed in place like the pins.
    on_rows: Rc<VecModel<SValue>>,
    pub(crate) on_chips: Rc<VecModel<SValue>>,
    /// The banners the window draws, and their rows. Changed in place too, so a banner that is up keeps its motion, and a banner that
    /// has gone keeps its row until its strip has shut (banners.rs `View`).
    banner_view: RefCell<crate::banners::View>,
    banner_rows: Rc<VecModel<SValue>>,
    /// The same for the banners that lie over the preview.
    picture_banner_view: RefCell<crate::banners::View>,
    picture_banner_rows: Rc<VecModel<SValue>>,
    late_banner_view: RefCell<crate::banners::View>,
    late_banner_rows: Rc<VecModel<SValue>>,
    /// The banner whose button or X was pressed last: that one shuts at once, also with the pointer still on it.
    banner_used: RefCell<Option<String>>,
    /// The Card order dialog's rows (card_order.rs). Changed in place so a row that is dragged keeps its element.
    pub(crate) order_rows: Rc<VecModel<SValue>>,
    pub(crate) cameras: crate::cameras::Cameras,
    pub(crate) button_edit: crate::edit_buttons::ButtonEdit,
}

/// _PopoutWindow: the picture alone on black, in a window of its own.
pub(crate) const POPOUT: &str = r#"
import { PreviewMarks, PreviewPick, PreviewMessage, LensOutline, SkeletonLine } from "shell/preview.slint";
import { FineAxis } from "@ui-kit/ui-kit.slint";
export { Theme, Motion, Tips, StartArt } from "@ui-kit/ui-kit.slint";
import { StartArt, StartStage } from "@ui-kit/ui-kit.slint";

export struct LayerPath { commands: string, stroke: color, width: length, fill: color, evenodd: bool }
export struct LayerText { x: length, y: length, text: string, color: color, size: length }

export component PreviewPopout inherits Window {
    title: @tr("Telescope - Video Preview");
    in property <image> app-icon;
    icon: app-icon;
    min-width: 320px;
    min-height: 180px;
    background: #000;
    in property <image> frame;
    in property <bool> has-frame;
    in property <image> overlay;
    in property <bool> has-overlay;
    in property <string> stage-cursor;
    in property <bool> marker-shown;
    in property <float> marker-u;
    in property <float> marker-v;
    in property <color> marker-colour;
    in property <[LayerPath]> layer-paths;
    in property <[LayerText]> layer-texts;
    in property <string> layer-font;
    in property <color> bone;
    in property <color> held-out;
    in property <[LensOutline]> lens-boxes;
    in property <float> boxes-opacity;
    in property <[SkeletonLine]> skeleton-lines;
    in property <bool> warped;
    in property <bool> picking;
    in property <string> pick-dim;
    in property <string> pick-line;
    in property <string> pick-handles;
    in property <string> pick-hint;
    in property <string> pick-cursor;
    in property <bool> message-visible;
    in property <string> message-text;
    in property <string> message-detail;
    in property <string> message-step;
    in property <string> message-countdown;
    in property <float> message-progress;
    in property <bool> message-counting;
    in property <bool> message-dim;
    property <float> aspect: has-frame && frame.height > 0 ? frame.width / frame.height : root.width / max(1px, root.height);
    out property <length> pic-width: min(root.width, root.height * aspect);
    out property <length> pic-height: pic-width / max(aspect, 0.01);
    property <length> pic-x: (root.width - pic-width) / 2;
    property <length> pic-y: (root.height - pic-height) / 2;
    callback view-pointer(string, float, float, float, float);
    callback view-wheel(float, float, float);
    callback pick-pointer(string, float, float, float, float);
    callback pick-key(string);
    if has-frame: Image {
        width: parent.width;
        height: parent.height;
        source: frame;
        image-fit: contain;
        image-rendering: smooth;
    }
    if has-frame && has-overlay: Image {
        width: parent.width;
        height: parent.height;
        source: overlay;
        image-fit: contain;
        image-rendering: smooth;
    }
    if has-frame && (layer-paths.length > 0 || layer-texts.length > 0): Rectangle {
        x: pic-x;
        y: pic-y;
        width: pic-width;
        height: pic-height;
        for shape in layer-paths: Path {
            width: parent.width;
            height: parent.height;
            viewbox-width: self.width / 1px;
            viewbox-height: self.height / 1px;
            commands: shape.commands;
            stroke: shape.stroke;
            stroke-width: shape.width;
            fill: shape.fill;
            fill-rule: shape.evenodd ? FillRule.evenodd : FillRule.nonzero;
        }
        for t in layer-texts: Text {
            x: t.x;
            y: t.y;
            text: t.text;
            color: t.color;
            font-family: layer-font;
            font-size: t.size;
        }
    }
    if has-frame && !warped: PreviewMarks {
        x: pic-x;
        y: pic-y;
        width: pic-width;
        height: pic-height;
        skeleton-lines: skeleton-lines;
        lens-boxes: lens-boxes;
        boxes-opacity: boxes-opacity;
        bone: bone;
        held-out: held-out;
        font: layer-font;
    }
    in property <int> start-step;
    in property <string> start-text;
    if StartArt.look != "": StartStage { stage: 1; width: parent.width; height: parent.height; ground: #000; look: StartArt.look; step: start-step; text: start-text; live: has-frame; last: frame; }
    // The card's stage, as it's the same FrameLabel in Qt
    // Shift while dragging goes finer: the picture follows a tenth of the pointer's travel
    fine-u := FineAxis { }
    fine-v := FineAxis { }
    if has-frame: TouchArea {
        mouse-cursor: stage-cursor == "cross" ? MouseCursor.crosshair : stage-cursor == "grab" ? MouseCursor.grab : stage-cursor == "grabbing" ? MouseCursor.grabbing : MouseCursor.default;
        pointer-event(e) => {
            let kind = e.kind == PointerEventKind.cancel ? "cancel"
                : e.kind == PointerEventKind.move ? (self.pressed ? "move" : "")
                : e.button != PointerEventButton.left ? ""
                : e.kind == PointerEventKind.down ? "down" : e.kind == PointerEventKind.up ? "up" : "";
            if kind != "" {
                let u = (self.mouse-x - pic-x) / max(pic-width, 1px);
                let v = (self.mouse-y - pic-y) / max(pic-height, 1px);
                if kind == "down" {
                    fine-u.begin(u);
                    fine-v.begin(v);
                }
                root.view-pointer(kind, kind == "move" ? fine-u.at(u, e.modifiers.shift, -100000, 100000) : u, kind == "move" ? fine-v.at(v, e.modifiers.shift, -100000, 100000) : v, pic-width / 1px, pic-height / 1px);
            }
        }
        scroll-event(e) => {
            let u = (self.mouse-x - pic-x) / max(pic-width, 1px);
            let v = (self.mouse-y - pic-y) / max(pic-height, 1px);
            if u < 0 || u > 1 || v < 0 || v > 1 || e.delta-y == 0 {
                return reject;
            }
            root.view-wheel(u, v, e.delta-y / 60px);
            accept
        }
    }
    if has-frame && marker-shown: Rectangle {
        x: pic-x + marker-u * pic-width - 22px;
        y: pic-y + marker-v * pic-height - 22px;
        width: 44px;
        height: 44px;
        border-width: 2px;
        border-color: marker-colour;
        border-radius: 6px;
    }
    if message-visible: PreviewMessage {
        x: pic-x;
        y: pic-y;
        width: pic-width;
        height: pic-height;
        text: message-text;
        detail: message-detail;
        step: message-step;
        countdown: message-countdown;
        progress: message-progress;
        counting: message-counting;
        dim: message-dim;
        font: layer-font;
    }
    if picking: PreviewPick {
        width: parent.width;
        height: parent.height;
        pic-x: pic-x;
        pic-y: pic-y;
        pic-width: pic-width;
        pic-height: pic-height;
        pick-dim: pick-dim;
        pick-line: pick-line;
        pick-handles: pick-handles;
        pick-hint: pick-hint;
        pick-cursor: pick-cursor;
        font: layer-font;
        pick-pointer(kind, u, v, w, h) => { root.pick-pointer(kind, u, v, w, h); }
        pick-key(key) => { root.pick-key(key); }
    }
}
"#;

/// The picture a window's title bar and the taskbar show (create_app_icon): the installer's icon, as pixels, since a window
/// icon has to be one and an SVG isn't.
pub(crate) fn app_icon() -> Option<slint::Image> {
    thread_local! { static ICON: Option<slint::Image> = decode_app_icon(); }
    ICON.with(|icon| icon.clone())
}

const APP_ICON: &[u8] = include_bytes!("../ui/telescope.png");

fn decode_app_icon() -> Option<slint::Image> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(APP_ICON)).read_info().ok()?;
    let (width, height) = (reader.info().width, reader.info().height);
    let mut rgba = vec![0; reader.output_buffer_size()?];
    reader.next_frame(&mut rgba).ok()?;
    let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba, width, height);
    Some(slint::Image::from_rgba8(pixels))
}

/// Gives a window of the shell's the app's icon.
pub(crate) fn set_app_icon(window: &ComponentInstance) {
    if let Some(icon) = app_icon() {
        let _ = window.set_property("app-icon", SValue::Image(icon));
    }
    #[cfg(target_os = "macos")]
    set_dock_icon();
}

/// A Mac shows one icon per program, in the Dock, and a program without a bundle has none of its own.
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    static ONCE: std::sync::Once = std::sync::Once::new();
    let Some(main) = MainThreadMarker::new() else { return };
    // Once the event loop runs: the Dock forgets an icon that is set before the program has finished launching
    ONCE.call_once(|| slint::Timer::single_shot(Duration::ZERO, move || {
        let png = objc2_foundation::NSData::with_bytes(APP_ICON);
        let icon = objc2_app_kit::NSImage::initWithData(objc2_app_kit::NSImage::alloc(), &png);
        // SAFETY: on the main thread, with an image that was just made
        unsafe { objc2_app_kit::NSApplication::sharedApplication(main).setApplicationIconImage(icon.as_deref()) };
    }));
}

/// raise_ and activateWindow on an open window that has no parent: not minimized, in front and with the keyboard. show() does
/// nothing on a window that's already shown. On Wayland, focus_window does nothing and a compositor grants an activation only
/// with a fresh input serial, which winit keeps to itself, so it's opened again, which brings it up in front (and puts it back
/// where the compositor likes, so a window that has a parent goes through parent::raise instead).
pub(crate) fn bring_forward(ui: &ComponentInstance) {
    use slint::winit_030::WinitWindowAccessor;
    let window = ui.window();
    window.set_minimized(false);
    window.with_winit_window(|w| w.focus_window());
    if crate::input::on_wayland(window) {
        let _ = ui.hide();
        let _ = ui.show();
    }
}

/// _PopoutWindow.resizeEvent: a resized pop-out takes the stream's shape again, by its height, once it's off by over 4 px, and never more than the work area leaves.
fn fit_popout(p: &ComponentInstance, frame_w: u32, frame_h: u32, place: Option<&crate::screen::Placement>) {
    let size = p.window().size();
    if frame_w == 0 || frame_h == 0 || size.width == 0 {
        return;
    }
    let shape = frame_w as f64 / frame_h as f64;
    let mut target = (size.width, (size.width as f64 / shape).round() as u32);
    if let Some((room_w, room_h)) = place.and_then(|p| p.room()) {
        if target.1 > room_h {
            target = ((room_h as f64 * shape).round() as u32, room_h);
        }
        target.0 = target.0.min(room_w);
    }
    if target.0 != size.width || target.1.abs_diff(size.height) > 4 {
        if let Some(place) = place {
            place.note_auto(target);
        }
        p.window().set_size(slint::PhysicalSize::new(target.0, target.1));
    }
}

thread_local! {
    static WINDOW: RefCell<Option<Rc<Window>>> = const { RefCell::new(None) };
}

/// Where the strips above the cards start, right under the header bar.
const STRIPS_TOP: f32 = 60.0;
/// The part of the cards a new banner's strip could cover: while the pointer is there it comes up under the cards instead.
const BANNER_ROOM: f32 = 140.0;

/// The window on this thread, for callbacks that come back from other threads.
pub fn with_window(f: impl FnOnce(&Rc<Window>)) {
    if let Some(w) = WINDOW.with(|w| w.borrow().clone()) {
        f(&w);
    }
}

/// How long the status bar says why a key did nothing.
const SAID_FOR: Duration = Duration::from_secs(6);

/// The most a kill can lose of settings that keep changing. Longer than a slider is usually dragged, so that stays one write.
const SAVED_WITHIN: Duration = Duration::from_secs(10);

/// How long quitting waits for a server that doesn't answer before the last changes are given up, long enough for its disk to spin up.
const LAST_SAVE_WAITS: Duration = Duration::from_secs(15);

/// How long the compiled code of a window stays unpacked without running (Unit::unpack in the vendored interpreter).
const TIDY_EVERY: Duration = Duration::from_secs(10);

fn window_seen(window: &slint::Window) -> bool {
    crate::preview::window_seen(window.is_visible(), window.is_minimized()) && !covered(window)
}

/// Another program's window hides all of this one (a game or a film full screen, a maximised browser), so nobody sees it though it
/// isn't minimised. Looked at no more than ten times a second, since every frame asks.
#[cfg(windows)]
fn covered(window: &slint::Window) -> bool {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::winit_030::WinitWindowAccessor;
    let Some(Some(hwnd)) = window.with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }) else {
        return false;
    };
    thread_local! {
        static LOOKED: RefCell<std::collections::HashMap<isize, (std::time::Instant, bool)>> = Default::default();
    }
    let now = std::time::Instant::now();
    let fresh = |(at, covered): &(std::time::Instant, bool)| (now.duration_since(*at) < Duration::from_millis(100)).then_some(*covered);
    if let Some(covered) = LOOKED.with(|l| l.borrow().get(&hwnd).and_then(fresh)) {
        return covered;
    }
    let covered = telescope_core::perf::hidden_behind_another_window(hwnd);
    LOOKED.with(|l| l.borrow_mut().insert(hwnd, (now, covered)));
    covered
}

/// On Linux only KDE's window manager says it (kwin.rs), about all of the windows at once.
#[cfg(target_os = "linux")]
fn covered(_window: &slint::Window) -> bool {
    crate::kwin::unseen()
}

/// Other systems don't say, or say it through minimising.
#[cfg(not(any(windows, target_os = "linux")))]
fn covered(_window: &slint::Window) -> bool {
    false
}

/// A picture as a Slint image, for the formats that are plain pixels.
fn image_of(frame: &Frame) -> Option<slint::Image> {
    let pixels: Vec<u8> = match frame.format {
        PixelFormat::Rgba => frame.data.to_vec(),
        PixelFormat::Bgra => frame.data.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect(),
        _ => return None,
    };
    if pixels.len() != frame.width as usize * frame.height as usize * 4 {
        return None;
    }
    Some(slint::Image::from_rgba8(slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&pixels, frame.width, frame.height)))
}

/// Where a UiSpec's text comes from and the file the document imports it as.
pub(crate) fn source_of(plugin: &str, ui: &str, spec: &UiSpec) -> (String, String) {
    match &spec.source {
        SlintSource::Text(text) => (format!("plugins/{plugin}/{ui}.slint"), text.clone()),
        SlintSource::File(path) => (path.clone(), std::fs::read_to_string(path).unwrap_or_default()),
    }
}

/// A plugin's card as the window's document places it, with the file it imports. The real window and the check that an
/// added plugin's card fits in it both use this.
pub(crate) fn card_place(info: &PluginInfo, card: &CardSpec, id: &str) -> (CardPlace, (String, String)) {
    let (file, text) = source_of(&info.name, "card", &card.ui);
    let title = if info.title.is_empty() { info.name.clone() } else { info.title.clone() };
    let place = CardPlace {
        piece: Piece { id: id.into(), file: file.clone(), component: card.ui.component.clone(), iface: scan(&text, &card.ui.component) },
        region: Region::from_name(&card.region),
        fold_key: format!("{}/{}", info.name, crate::slint_source::heading(&text, &card.ui.component).unwrap_or(title)),
        category: info.card_group().to_string(),
        all_cameras: info.all_cameras.clone(),
    };
    (place, (file, text))
}

/// Makes a list hold these rows, touching only the ones that are different so the others keep their elements still.
fn put_rows(list: &VecModel<SValue>, rows: Vec<SValue>) {
    let rows = ModelRc::new(VecModel::from(rows));
    if crate::same::keyed(list, &rows) {
        return;
    }
    while list.row_count() > rows.row_count() {
        list.remove(list.row_count() - 1);
    }
    for (i, row) in rows.iter().enumerate() {
        match list.row_data(i) {
            Some(old) if crate::same::equal(&old, &row) => {}
            Some(_) => list.set_row_data(i, row),
            None => list.push(row),
        }
    }
}

/// A plugin's header widget as the window's document places it, with the file it imports.
pub(crate) fn header_place(info: &PluginInfo, header: &UiSpec, id: &str) -> (HeaderPlace, (String, String)) {
    let (file, text) = source_of(&info.name, "header", header);
    let own_slots = text.contains("ButtonSlot {");
    let place = HeaderPlace {
        name: info.name.clone(),
        title: info.title.clone(),
        own_slots,
        piece: Piece { id: id.into(), file: file.clone(), component: header.component.clone(), iface: scan(&text, &header.component) },
        right: info.header_side == "right",
    };
    (place, (file, text))
}

/// The joined picture's editor as the Cameras window shows it, with the file it imports.
pub(crate) fn editor_place(info: &PluginInfo, picture: &telescope_core::joined::PictureSpec, id: &str) -> (Piece, (String, String)) {
    let (file, text) = source_of(&info.name, &picture.id, &picture.ui);
    (Piece { id: id.into(), file: file.clone(), component: picture.ui.component.clone(), iface: scan(&text, &picture.ui.component) }, (file, text))
}

/// The window as the plugins describe it, before it's compiled.
struct Document {
    cards: Vec<CardPlace>,
    headers: Vec<HeaderPlace>,
    editor: Option<Piece>,
    files: Vec<(String, String)>,
    pieces: Vec<PieceRef>,
    text: String,
}

impl Document {
    const NAME: &str = "window.slint";
    const COMPONENT: &str = "TelescopeWindow";

    fn of(state: &State) -> Document {
        let (mut cards, mut headers, mut files, mut pieces, mut editor) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), None);
        // Numbered without the plugins that have nothing in this window, so switching one of those leaves it the same window
        let mut slot_of_card = Vec::new();
        for (i, (slot_index, slot)) in state.slots.iter().enumerate().filter(|(_, s)| s.card.is_some() || s.header.is_some() || s.picture.is_some()).enumerate() {
            let name = &slot.info.name;
            if let Some(card) = &slot.card {
                let id = format!("p{i}");
                slot_of_card.push(slot_index);
                let (place, file) = card_place(&slot.info, card, &id);
                let fold_key = place.fold_key.clone();
                cards.push(place);
                files.push(file);
                pieces.push(PieceRef { plugin: name.clone(), ui: "card".into(), id, fold_key });
            }
            if let Some(header) = &slot.header {
                let id = format!("h{i}");
                let (place, file) = header_place(&slot.info, header, &id);
                headers.push(place);
                files.push(file);
                pieces.push(PieceRef { plugin: name.clone(), ui: "header".into(), id, fold_key: String::new() });
            }
            // The Cameras window has room for one
            if let Some(picture) = slot.picture.as_ref().filter(|_| editor.is_none()) {
                let id = format!("e{i}");
                let (piece, file) = editor_place(&slot.info, picture, &id);
                editor = Some(piece);
                files.push(file);
                pieces.push(PieceRef { plugin: name.clone(), ui: picture.id.clone(), id, fold_key: String::new() });
            }
        }
        // The panels' indexes are slot indexes
        let mut panels = state.panels.clone();
        let renumber = |list: &mut Vec<usize>| list.iter_mut().for_each(|i| *i = slot_of_card.iter().position(|slot| slot == i).unwrap_or(0));
        renumber(&mut panels.left);
        renumber(&mut panels.center);
        renumber(&mut panels.right);
        let text = doc::window(&cards, &panels, &headers, editor.as_ref());
        Document { cards, headers, editor, files, pieces, text }
    }
}

/// Has the windows of a start with the settings `cfg` in their files, compiling what isn't there. No window opens and no plugin starts.
pub fn save_windows(services: &Services, cfg: &Value) -> Result<(), String> {
    save_windows_of(|bus| app_plugins(services, bus), cfg)
}

/// The same for the main window alone, for the first start after an update. Without a run of its own for an added plugin's card, as in next_start.rs.
pub fn save_own_window(services: &Services, cfg: &Value) -> Result<(), String> {
    if crate::next_start::has_added(cfg) {
        return Ok(());
    }
    let state = State::described(|bus| app_plugins(services, bus), &crate::next_start::cards(cfg))?;
    let Document { files, text, .. } = Document::of(&state);
    crate::compile::save(Document::NAME, &text, &files, Document::COMPONENT)
}

pub fn save_windows_of(plugins: impl FnOnce(&BusSender) -> Vec<Box<dyn Plugin>>, cfg: &Value) -> Result<(), String> {
    let mut state = State::described(plugins, cfg)?;
    let Document { files, text, .. } = Document::of(&state);
    crate::compile::save(Document::NAME, &text, &files, Document::COMPONENT)?;
    crate::settings::page(&mut state).save()?;
    crate::compile::save("popout.slint", POPOUT, &[], "PreviewPopout")
}

/// Registers plugins into a fresh state and builds their window. services is None for scene renders.
pub fn build(file: ConfigFile, plugins: impl FnOnce(&BusSender) -> Vec<Box<dyn Plugin>>, services: Option<Arc<Services>>,
             opts: Option<WindowOptions>) -> Result<Rc<Window>, String> {
    file.save_aside(|| {
        let _ = slint::invoke_from_event_loop(|| with_window(|w| w.process()));
    });
    let mut state = State::new(file);
    state.link = services.as_ref().map(|s| s.link.clone());
    state.outputs = services.as_ref().map(|s| s.outputs.clone());
    state.stream_frames = services.as_ref().and_then(|s| s.media.stream_frames());
    state.frames = state.stream_frames.clone().map(|f| f as Arc<dyn telescope_core::host::FrameStore>);
    state.vision = services.as_ref().and_then(|s| s.vision.clone());
    if let Some(admin) = services.as_ref().and_then(|s| s.plugin_admin.clone()) {
        state.admin = admin;
    }
    if let Some(vision) = &state.vision {
        vision.attach(state.bus.sender());
    }
    if services.is_some() {
        telescope_core::stats::Hub::shared().start(state.bus.sender());
    }
    let plugins = plugins(&state.bus.sender());
    // Filled in by the factory just now: the added plugins that are on but couldn't start
    let problems = services.as_ref().map(|s| s.plugin_problems.lock().unwrap_or_else(|e| e.into_inner()).clone()).unwrap_or_default();
    state.set_plugin_problems(&problems);
    state.load_builtins(plugins)?;
    state.apply_saved_config();
    let phones = state.plugin_config("connection").map_or_else(
        || phones_from_file(&state.file).phones.len() as u32,
        |c| c.get("phones").and_then(Value::as_array).map_or(0, |p| p.len() as u32));
    state.bus.emit(Event::PhonesChanged { count: phones });

    let Document { cards, headers, editor, files, pieces, text } = Document::of(&state);
    let def = crate::compile::compile(Document::NAME, &text, files.clone(), Document::COMPONENT)?;
    if let Some(step) = BEFORE_WINDOW.with(|step| step.borrow_mut().take()) {
        step()?;
    }
    let ui = def.create().map_err(|e| e.to_string())?;
    drop(def);
    crate::appearance::apply(&ui);
    set_app_icon(&ui);
    let window = Rc::new(Window {
        state: Rc::new(RefCell::new(state)),
        ui,
        pieces,
        fold_version: Cell::new(0),
        save_timer: slint::Timer::default(),
        save_by: slint::Timer::default(),
        failed_saves: Cell::new(0),
        touches: RefCell::default(),
        touch_timer: slint::Timer::default(),
        services,
        opts,
        streams: crate::streams::Streams::new(),
        timers: RefCell::default(),
        painter: RefCell::default(),
        quitting: Cell::new(false),
        preview_timer: slint::Timer::default(),
        painted: Cell::new(0),
        tidied: Cell::new(std::time::Instant::now()),
        landing: Cell::new(0),
        opener: RefCell::default(),
        painted_size: Cell::new((0, 0)),
        painted_stage: Cell::new((0, 0)),
        painted_source: Cell::new(0),
        overlay_pending: Default::default(),
        passes: RefCell::default(),
        layers_drawn: RefCell::default(),
        logged: Cell::new(false),
        popout: RefCell::default(),
        message_shown: Cell::new(false),
        cadence: RefCell::default(),
        fitted: Cell::new(false),
        place: crate::screen::Placement::new(crate::screen::Limits::main()),
        popout_place: RefCell::default(),
        plugin_windows: RefCell::default(),
        popout_asks: Cell::new(0),
        painted_gen: Cell::new(0),
        bar_reveal: RefCell::new(None),
        bar_timer: slint::Timer::default(),
        said_timer: slint::Timer::default(),
        bar_rows: Rc::new(VecModel::default()),
        on_rows: Rc::default(),
        on_chips: Rc::default(),
        banner_view: RefCell::default(),
        banner_rows: Rc::new(VecModel::default()),
        picture_banner_view: RefCell::default(),
        picture_banner_rows: Rc::new(VecModel::default()),
        late_banner_view: RefCell::default(),
        late_banner_rows: Rc::new(VecModel::default()),
        banner_used: RefCell::default(),
        order_rows: Rc::new(VecModel::default()),
        cameras: Default::default(),
        button_edit: Default::default(),
    });
    WINDOW.with(|w| *w.borrow_mut() = Some(window.clone()));
    let weak = Rc::downgrade(&window);
    window.ui.when_wanted(move || weak.upgrade().iter().for_each(crate::asleep::wanted));
    window.streams.flow.borrow_mut().slot_memory = window.state.borrow().slot_memory.clone();
    window.streams.flow.borrow_mut().grid = window.state.borrow().grid.clone();
    window.streams.flow.borrow_mut().mic_only = window.state.borrow().mic_only.clone();
    window.streams.flow.borrow_mut().cover = window.state.borrow().camera_cover.clone();
    // Events emitted from other threads get delivered on this one
    window.state.borrow().bus.set_waker(|| {
        let _ = slint::invoke_from_event_loop(|| with_window(|w| w.process()));
    });
    window.state.borrow().posts.set_waker(|| {
        let _ = slint::invoke_from_event_loop(|| with_window(|w| w.process()));
    });
    // Whatever is on the clipboard now, pasted into the hidden box; an empty answer is no answer (the paste may not have worked)
    let weak = Rc::downgrade(&window);
    window.state.borrow_mut().clipboard = Some(Box::new(move || {
        let window = weak.upgrade()?;
        if window.ui.is_asleep() {
            return crate::asleep::clipboard(&window);
        }
        match window.ui.invoke("paste-text", &[]) {
            Ok(SValue::String(text)) if !text.is_empty() => Some(text.to_string()),
            _ => None,
        }
    }));
    window.wire(&files, &cards, &headers, editor.as_ref());
    window.first_props();
    window.state.borrow_mut().watch_main_camera();
    window.process();
    Ok(window)
}

fn phones_from_file(file: &ConfigFile) -> Phones {
    let cfg = file.load();
    Phones::from_section(cfg.pointer("/plugin_configs/connection"), || (String::new(), String::new()))
}

impl Window {
    /// The Shortcuts global behind ui-kit's ShortcutMenu: what a control's right-click lists, and its items back to
    /// the plugin that set it (Host::set_shortcut_menu).
    fn wire_shortcut_menu(self: &Rc<Self>) {
        crate::start_art::install(&self.ui);
        crate::picture_art::install(&self.ui);
        let state = self.state.clone();
        let _ = self.ui.set_global_callback("Shortcuts", "bindings-for", move |args| {
            let action = match args.first() { Some(SValue::String(s)) => s.to_string(), _ => String::new() };
            let st = state.borrow();
            let listed = st.shortcut_menu.iter().flat_map(|(_, b)| b).filter(|b| b.is_for(&action))
                .map(|b| crate::slint_source::from_json(&serde_json::json!({"id": b.id, "text": b.text}))).collect::<Vec<_>>();
            SValue::Model(slint::ModelRc::new(slint::VecModel::from(listed)))
        });
        let state = self.state.clone();
        let _ = self.ui.set_global_callback("Shortcuts", "key-chips", move |args| {
            let action = match args.first() { Some(SValue::String(s)) => s.to_string(), _ => String::new() };
            let st = state.borrow();
            let first = st.shortcut_menu.iter().flat_map(|(_, b)| b).find(|b| b.is_for(&action));
            let chips = first.map(|b| crate::keys::key_chips(&b.text)).unwrap_or_default().into_iter().map(|k| SValue::String(k.into())).collect::<Vec<_>>();
            SValue::Model(slint::ModelRc::new(slint::VecModel::from(chips)))
        });
        let state = self.state.clone();
        let _ = self.ui.set_global_callback("Shortcuts", "choice-chips", move |args| {
            let [SValue::String(action), SValue::String(value), ..] = args else { return SValue::Model(Default::default()) };
            let st = state.borrow();
            let saved = st.shortcut_menu.iter().flat_map(|(_, b)| b).filter(|b| b.action == action.as_str() && !b.value.is_empty());
            // Without a choice, the longest there are: how much room a list needs
            let entry = if value.is_empty() { saved.max_by_key(|b| b.text.chars().count()) } else { saved.into_iter().find(|b| b.value == value.as_str()) };
            let chips = entry.map(|b| crate::keys::key_chips(&b.text)).unwrap_or_default().into_iter().map(|k| SValue::String(k.into())).collect::<Vec<_>>();
            SValue::Model(slint::ModelRc::new(slint::VecModel::from(chips)))
        });
        for callback in ["add", "edit", "open-for"] {
            let weak = Rc::downgrade(self);
            let _ = self.ui.set_global_callback("Shortcuts", callback, move |args| {
                let Some(w) = weak.upgrade() else { return SValue::Void };
                let Some(plugin) = w.state.borrow().shortcut_menu.as_ref().map(|(p, _)| p.clone()) else { return SValue::Void };
                let event = UiEvent { ui: "shortcut-menu".into(), callback: callback.into(), args: args.iter().map(to_json).collect() };
                w.state.borrow_mut().ui_event(&plugin, event);
                w.process();
                SValue::Void
            });
        }
    }

    /// Folds or unfolds a card or a section, and remembers it.
    fn fold(self: &Rc<Self>, key: &str, folded: bool) {
        if !self.state.borrow_mut().collapse.set_folded(key, folded) {
            return;
        }
        self.state.borrow_mut().bus.emit(Event::CardFolded { key: key.to_string(), folded });
        self.fold_version.set(self.fold_version.get() + 1);
        let _ = self.ui.set_global_property("Folds", "version", SValue::Number(self.fold_version.get() as f64));
        self.schedule_save();
        self.process();
    }

    /// The TextCap global behind a text field with a cap.
    fn wire_text_cap(&self) {
        let _ = self.ui.set_global_callback("TextCap", "fit", |args| match args {
            [SValue::String(old), SValue::String(new), SValue::Number(cap)] => SValue::String(telescope_core::names::fit_to_cap(old, new, *cap as usize).into()),
            _ => SValue::String("".into()),
        });
    }

    fn wire(self: &Rc<Self>, files: &[(String, String)], cards: &[CardPlace], headers: &[HeaderPlace], editor: Option<&Piece>) {
        let ui = &self.ui;
        let state = self.state.clone();
        let _ = ui.set_global_callback("Folds", "is-folded", move |args| {
            let key = match args.first() { Some(SValue::String(s)) => s.to_string(), _ => String::new() };
            SValue::Bool(state.borrow().collapse.is_folded(&key))
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_global_callback("Folds", "toggle", move |args| {
            let Some(w) = weak.upgrade() else { return SValue::Void };
            if let Some(SValue::String(key)) = args.first() {
                let folded = !w.state.borrow().collapse.is_folded(key);
                w.fold(key, folded);
            }
            SValue::Void
        });
        for piece in cards.iter().map(|c| &c.piece).chain(headers.iter().map(|h| &h.piece)).chain(editor) {
            let Some(r) = self.pieces.iter().find(|r| r.id == piece.id) else { continue };
            for cb in &piece.iface.callbacks {
                let (plugin, callback, weak) = (r.plugin.clone(), cb.clone(), Rc::downgrade(self));
                let ui_name = r.ui.clone();
                let _ = ui.set_callback(&format!("{}-{cb}", piece.id), move |args| {
                    if let Some(w) = weak.upgrade() {
                        let event = UiEvent { ui: ui_name.clone(), callback: callback.clone(), args: args.iter().map(to_json).collect() };
                        crate::input::tips(&w.ui, "changed", &[]);
                        crate::same::asked(&w.ui, &plugin, args);
                        w.state.borrow_mut().ui_event(&plugin, event);
                        w.process();
                    }
                    SValue::Void
                });
            }
        }
        let _ = files;
        self.wire_shortcut_menu();
        self.wire_text_cap();
        let weak = Rc::downgrade(self);
        let _ = ui.set_global_callback("Reveal", "show", move |args| {
            if let (Some(w), [SValue::Number(x), SValue::Number(y), _, SValue::Number(h)]) = (weak.upgrade(), args) {
                w.reveal(*x as f32, *y as f32, *h as f32);
                crate::appearance::tell_revealed(&w.ui, *y, *h);
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("start-clicked", move |_| {
            if let Some(w) = weak.upgrade() {
                w.toggle_stream();
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("tile-focus", move |args| {
            if let (Some(w), Some(SValue::String(id))) = (weak.upgrade(), args.first()) {
                if id == crate::cameras::PICTURE_ID {
                    w.open_picture_editor();
                    return SValue::Void;
                }
                // A number still being typed and a click still waiting are taken first, while their own camera is the one shown
                crate::same::count_up(&w.ui, "KeyFocus", "given-back");
                crate::same::count_up(&w.ui, "Answers", "leaving");
                let (id, weak) = (id.to_string(), weak.clone());
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Some(w) = weak.upgrade() {
                        w.with_flow(move |flow, host| flow.focus_stream(host, &id));
                    }
                });
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("tile-layout", move |args| {
            if let (Some(w), Some(SValue::Number(at))) = (weak.upgrade(), args.first()) {
                w.pick_picture_layout(*at as usize);
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("tile-stop", move |args| {
            if let (Some(w), Some(SValue::String(id))) = (weak.upgrade(), args.first()) {
                let id = id.to_string();
                w.with_flow(move |flow, host| {
                    flow.stop_reason = "the tile's X";
                    flow.stop_stream(host, Some(&id));
                });
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("banner-action", move |args| {
            if let (Some(w), Some(SValue::String(key)), Some(SValue::Number(i))) = (weak.upgrade(), args.first(), args.get(1)) {
                let pressed = w.state.borrow_mut().banners.press(key, *i as usize);
                *w.banner_used.borrow_mut() = Some(key.to_string());
                w.banner_pressed(key, pressed);
                w.process();
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("banner-closed", move |args| {
            if let (Some(w), Some(SValue::String(key))) = (weak.upgrade(), args.first()) {
                // Not inside the strip's own change handler: the row (and the strip) goes a moment after
                let key = key.to_string();
                let weak = Rc::downgrade(&w);
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Some(w) = weak.upgrade() {
                        w.banner_shut(&key);
                    }
                });
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("banner-dismissed", move |args| {
            if let (Some(w), Some(SValue::String(key))) = (weak.upgrade(), args.first()) {
                let pressed = w.state.borrow_mut().banners.dismiss(key);
                *w.banner_used.borrow_mut() = Some(key.to_string());
                w.banner_pressed(key, pressed);
                w.process();
            }
            SValue::Void
        });
        crate::keys::watch_scan_codes_and(ui, crate::screen::follow(ui, &self.place));
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("key", move |args| {
            let Some(w) = weak.upgrade() else { return SValue::Bool(false) };
            let (released, typing) = (args.get(1) == Some(&SValue::Bool(true)), args.get(2) == Some(&SValue::Bool(true)));
            let input = crate::keys::key_input(&args[0], released, typing, w.modal());
            if w.key(&input) || crate::input::window_key(&w.ui, &input) {
                return SValue::Bool(true);
            }
            let find = crate::input::is_find(&input);
            if find {
                crate::settings::open(&w, "");
            }
            SValue::Bool(find)
        });
        self.wire_bar();
        self.wire_card_order();
        self.wire_edit_buttons();
        self.wire_cameras();
        self.wire_slots();
        self.wire_quit_question();
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("settings-clicked", move |_| {
            if let Some(w) = weak.upgrade() {
                w.state.borrow_mut().effects.push(Effect::OpenSettings(String::new()));
                w.process();
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("plugins-clicked", move |_| {
            if let Some(w) = weak.upgrade() {
                w.state.borrow_mut().effects.push(Effect::OpenSettings("plugins".into()));
                w.process();
            }
            SValue::Void
        });
        let _ = ui.set_property("window-title", SValue::String(if telescope_core::config::dev_profile().is_some() { tr("Telescope (dev)") } else { "Telescope".to_string() }.into()));
        self.show_idle();
    }

    /// The status bar's callbacks: how it was measured, where a pin is held, an unpin from its menu.
    fn wire_bar(self: &Rc<Self>) {
        let _ = self.ui.set_property("bar-pins", SValue::Model(ModelRc::from(self.bar_rows.clone())));
        let _ = self.ui.set_property("banners", SValue::Model(ModelRc::from(self.banner_rows.clone())));
        let _ = self.ui.set_property("picture-banners", SValue::Model(ModelRc::from(self.picture_banner_rows.clone())));
        let _ = self.ui.set_property("late-banners", SValue::Model(ModelRc::from(self.late_banner_rows.clone())));
        let _ = self.ui.set_property("tile-thumbs", SValue::Model(ModelRc::from(self.streams.tile_thumbs.clone())));
        let num = |v: &SValue| match v { SValue::Number(n) => *n as f32, _ => 0.0 };
        let text = |v: &SValue| match v { SValue::String(s) => s.to_string(), _ => String::new() };
        let ui = &self.ui;
        let _ = ui.set_property("on-rows", SValue::Model(ModelRc::from(self.on_rows.clone())));
        let _ = ui.set_property("on-chips", SValue::Model(ModelRc::from(self.on_chips.clone())));
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("on-opening", move |_| {
            if let Some(w) = weak.upgrade() {
                let mut st = w.state.borrow_mut();
                st.whats_on.opening();
                st.on_stale = true;
                drop(st);
                let on: Vec<SValue> = w.on_chips.iter().collect();
                put_rows(&w.on_rows, on);
                w.process();
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("on-switched", move |args| {
            if let (Some(w), [id, on]) = (weak.upgrade(), args) {
                w.switch_from_bar(&text(id), *on == SValue::Bool(true));
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("on-picked", move |args| {
            if let (Some(w), Some(id)) = (weak.upgrade(), args.first()) {
                w.go_to_card(&text(id));
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("on-hidden", move |_| {
            if let Some(w) = weak.upgrade() {
                w.hide_part(ACTIVE_CARDS, true);
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("bar-resized", move |_| {
            if let Some(w) = weak.upgrade() {
                w.process();
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("bar-pin-measured", move |args| {
            if let (Some(w), [id, width, plain]) = (weak.upgrade(), args) {
                w.state.borrow_mut().bar.measured(&text(id), num(width), num(plain));
                w.show_bar();
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("bar-drag-started", move |args| {
            if let (Some(w), Some(id)) = (weak.upgrade(), args.first()) {
                w.state.borrow_mut().bar.drag_start(&text(id));
                w.show_bar();
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("bar-drag-moved", move |args| {
            if let (Some(w), [id, x]) = (weak.upgrade(), args) {
                w.state.borrow_mut().bar.drag_to(&text(id), num(x));
                w.show_bar();
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("bar-drag-ended", move |args| {
            if let (Some(w), Some(id)) = (weak.upgrade(), args.first()) {
                let moved = w.state.borrow_mut().bar.drag_end(&text(id));
                if moved {
                    w.state.borrow_mut().effects.push(Effect::SaveSoon);
                }
                w.process();
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("bar-nudged", move |args| {
            if let (Some(w), [id, right]) = (weak.upgrade(), args) {
                if w.state.borrow_mut().bar.nudge(&text(id), *right == SValue::Bool(true)) {
                    w.state.borrow_mut().effects.push(Effect::SaveSoon);
                }
                w.process();
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("bar-unpin", move |args| {
            if let (Some(w), Some(id)) = (weak.upgrade(), args.first()) {
                w.unpin_from_bar(&text(id));
            }
            SValue::Void
        });
    }

    /// The list of what's on in the bar, when a plugin was called since the last look.
    fn show_whats_on(self: &Rc<Self>, several: bool) {
        let _ = crate::same::set(&self.ui, "several-cameras", SValue::Bool(several));
        let Ok(mut st) = self.state.try_borrow_mut() else { return };
        // Hidden ones are back while they're being edited
        if st.hidden_parts.contains(ACTIVE_CARDS) && !self.editing_buttons() {
            if self.on_rows.row_count() > 0 {
                st.whats_on = Default::default();
                st.on_stale = true;
                drop(st);
                put_rows(&self.on_rows, Vec::new());
                put_rows(&self.on_chips, Vec::new());
            }
            return;
        }
        let camera = st.selected.clone();
        // Its name can change with nothing in the list
        let named = camera.as_deref().filter(|_| several).and_then(|id| self.stream_name(id)).unwrap_or_default();
        let _ = crate::same::set(&self.ui, "on-camera", SValue::String(named.into()));
        if several != st.whats_on.several() || camera.as_deref() != st.whats_on.camera() {
            st.on_stale = true;
        }
        let Some(mut now) = st.what_plugins_say() else { return };
        // A card that is hidden is one the shown camera has no use for
        now.retain(|e| camera.is_some() && self.card_shown(&e.plugin));
        if !st.whats_on.update(now, camera, several) {
            return;
        }
        let title = |e: &crate::whats_on::Entry| match self.pieces.iter().find(|r| r.plugin == e.plugin && r.ui == "card").map(|r| self.ui.get_property(&format!("{}-card-title", r.id))) {
            Some(Ok(SValue::String(title))) => title,
            _ => e.plugin.as_str().into(),
        };
        let entry = |e: &crate::whats_on::Entry, rest: &str| {
            SValue::Struct(Struct::from_iter([
                ("id".to_string(), SValue::String(e.plugin.as_str().into())),
                ("name".to_string(), SValue::String(title(e))),
                ("detail".to_string(), SValue::String(e.now.detail.as_str().into())),
                ("icon".to_string(), SValue::String(e.icon.as_str().into())),
                ("group".to_string(), SValue::String(e.group.as_str().into())),
                ("on".to_string(), SValue::Bool(e.now.on)),
                ("rest".to_string(), SValue::String(rest.into())),
            ]))
        };
        let rows: Vec<SValue> = st.whats_on.rows().iter().map(|e| entry(e, "")).collect();
        let names: Vec<String> = st.whats_on.on().map(|e| title(e).to_string()).collect();
        let chips: Vec<SValue> = st.whats_on.on().enumerate().map(|(i, e)| entry(e, &names[i..].join(", "))).collect();
        let split = st.whats_on.split();
        drop(st);
        let set = |name: &str, value: SValue| { let _ = crate::same::set(&self.ui, name, value); };
        // The count stays while the last one fades away
        if !chips.is_empty() {
            set("on-count", SValue::String(tr("{n} on").field("n", chips.len()).into()));
        }
        set("on-split", SValue::Number(split as f64));
        put_rows(&self.on_rows, rows);
        put_rows(&self.on_chips, chips);
    }

    /// What a running stream's source is called.
    fn stream_name(&self, source_id: &str) -> Option<String> {
        let flow = self.streams.flow.try_borrow().ok()?;
        flow.sessions.streams.iter().find(|s| s.id_str() == source_id).map(|s| s.kind.name())
    }

    /// A switch of that list, which puts a plugin's switch where the person wants it.
    pub fn switch_from_bar(self: &Rc<Self>, plugin: &str, on: bool) {
        let mut st = self.state.borrow_mut();
        let Some(i) = st.index(plugin) else { return };
        let was = st.whats_on.setting(plugin);
        st.call(i, |p, host| p.set_switched_on(host, on, &was));
        st.deliver_events();
        drop(st);
        self.process();
        // Refused: the switch shows where it's going by itself and has to be told where it is
        let row = (0..self.on_rows.row_count()).find(|r| self.on_rows.row_data(*r).is_some_and(|v| matches!(v, SValue::Struct(s) if s.get_field("id") == Some(&SValue::String(plugin.into())))));
        if let Some((r, SValue::Struct(row))) = row.and_then(|r| Some((r, self.on_rows.row_data(r)?))) {
            if row.get_field("on") == Some(&SValue::Bool(!on)) {
                let mut wanted = row.clone();
                wanted.set_field("on".into(), SValue::Bool(on));
                self.on_rows.set_row_data(r, SValue::Struct(wanted));
                self.on_rows.set_row_data(r, SValue::Struct(row));
            }
        }
    }

    /// Opens a plugin's card if it's folded, brings it into view and outlines it for a moment. With the keyboard in use the focus goes there too.
    pub fn go_to_card(self: &Rc<Self>, plugin: &str) {
        let Some(card) = self.pieces.iter().find(|r| r.plugin == plugin && r.ui == "card") else { return };
        self.fold(&card.fold_key, false);
        let _ = self.ui.invoke(&format!("show-{}", card.id), &[]);
        self.touch_settings(&[format!("card:{}", card.fold_key)], true);
        if self.ui.get_global_property("KeyFocus", "keyboard") == Ok(SValue::Bool(true)) {
            if let Ok(SValue::String(title)) = self.ui.get_property(&format!("{}-card-title", card.id)) {
                crate::input::focus_card(&self.ui, &title);
            }
        }
    }

    /// Takes a readout off the bar (its menu's Unpin), and tells the plugins.
    pub fn unpin_from_bar(self: &Rc<Self>, id: &str) {
        let mut st = self.state.borrow_mut();
        if st.pin_to_bar(id, false) {
            st.effects.push(Effect::SaveSoon);
        }
        drop(st);
        self.process();
    }

    /// The camera and size the bar names while the preview draws another stream than the one the panels show (Host::preview_follows): the camera
    /// that stream goes out on, so the status bar names what the picture is.
    fn followed_camera(&self) -> Option<(String, String)> {
        let st = self.state.try_borrow().ok()?;
        let focus = self.preview_focus_id()?;
        let target = st.preview_target(&focus)?;
        let cam = st.streams.cameras.iter().find(|c| c.source_id == target && !c.label.is_empty())?;
        let size = cam.size.map(|(w, h)| format!("{w} \u{d7} {h}")).unwrap_or_default();
        Some((cam.label.clone(), size))
    }

    /// The bar's own readouts, from what the shown stream reported, and the pins as bar.rs lays them out now.
    pub fn show_bar(self: &Rc<Self>) {
        let text = |name: &str| match self.ui.get_property(name) { Ok(SValue::String(s)) => s.to_string(), _ => String::new() };
        let number = |name: &str| match self.ui.get_property(name) { Ok(SValue::Number(n)) => n as f32, _ => 0.0 };
        let reading = |value: String| if value == "-" { String::new() } else { value };
        // The frame rate is said with its unit like the other readouts
        let rate = |value: String| if value == "-" || value.is_empty() { String::new() } else { tr("{n} fps").field("n", value) };
        let tone = |name: &str| match text(name).as_str() { "warn" => "warn", "err" => "err", _ => "" }.to_string();
        let (camera, size) = match self.followed_camera() {
            Some(shown) if !text("status-camera").is_empty() => shown,
            _ => (text("status-camera"), text("status-size")),
        };
        let load = self.state.try_borrow().ok().and_then(|st| st.load.as_ref().map(telescope_core::load::Load::bar_stat)).unwrap_or_default();
        let own = vec![
            BarStat { id: bar::LOAD.into(), ..load },
            BarStat { sub: size, tip: camera.clone(), ..BarStat::new(bar::CAMERA, &tr("Virtual camera"), "", &camera) },
            BarStat { tip: text("fps-tip"), tone: tone("fps-tone"), ..BarStat::new(bar::FPS, &tr("Frame rate"), "film", &rate(text("fps"))) },
            BarStat { tip: tr("How much data per second reaches this computer."), tone: tone("net-tone"), ..BarStat::new(bar::THROUGHPUT, &tr("Throughput"), "scroll", &reading(text("net"))) },
        ];
        let streams = self.streams.flow.try_borrow().ok().map(|flow| flow.sessions.streams.len());
        // While the flow is busy nothing is known about its streams, and a call follows when it's done
        if let Some(n) = streams {
            self.show_whats_on(n > 1);
        }
        let status_shown = camera.is_empty();
        let _ = crate::same::set(&self.ui, "bar-status-shown", SValue::Bool(status_shown));
        let view = {
            let mut st = self.state.borrow_mut();
            if let Some(n) = streams {
                st.bar.set_streams(n);
            }
            st.bar.set_own(own);
            let hidden = st.hidden_parts.iter().filter_map(|p| p.strip_prefix(crate::edit_buttons::PIN)).map(str::to_string).collect();
            st.bar.set_hidden(hidden, self.editing_buttons());
            st.bar.set_metrics(crate::bar::Metrics { width: number("bar-width"), pad: number("bar-pad"), gap: number("bar-gap"), chip: number("bar-chip"), free: number("bar-free") });
            if let Some(ids) = st.bar.pins_changed() {
                st.bus.emit(Event::BarPinsChanged { pinned: ids });
            }
            if !st.bar.take_dirty() {
                return;
            }
            st.bar.view()
        };
        self.push_bar(view);
    }

    fn push_bar(self: &Rc<Self>, mut view: crate::bar::View) {
        use crate::bar::State;
        let rows = |view: &crate::bar::View, hold: &[String]| -> Vec<SValue> {
            view.rows.iter().map(|r| {
                let state = if hold.contains(&r.id) { State::Hidden } else { r.state };
                SValue::Struct(Struct::from_iter([
                    ("id".to_string(), SValue::String(r.id.as_str().into())),
                    ("name".to_string(), SValue::String(r.name.as_str().into())),
                    ("tip".to_string(), SValue::String(r.tip.as_str().into())),
                    ("icon".to_string(), SValue::String(r.icon.as_str().into())),
                    ("value".to_string(), SValue::String(r.value.as_str().into())),
                    ("sub".to_string(), SValue::String(r.sub.as_str().into())),
                    ("tone".to_string(), SValue::String(r.tone.as_str().into())),
                    ("state".to_string(), SValue::Number(match state { State::Shown => 0.0, State::Folded => 1.0, State::Hidden => 2.0 })),
                    ("side".to_string(), SValue::Number(if r.side == bar::Side::Left { 0.0 } else { 1.0 })),
                    ("x".to_string(), SValue::Number(r.x as f64)),
                    ("w".to_string(), SValue::Number(r.w as f64)),
                    ("locked".to_string(), SValue::Bool(r.locked)),
                ]))
            }).collect()
        };
        let set_all = |view: &crate::bar::View, hold: &[String]| {
            let ui = &self.ui;
            put_rows(&self.bar_rows, rows(view, hold));
            let chip = |c: &Option<crate::bar::Chip>| c.map_or((0.0, 0.0), |c| (c.count as f64, c.x as f64));
            let ((ln, lx), (rn, rx)) = (chip(&view.left), chip(&view.right));
            let _ = crate::same::set(ui, "bar-left-folded", SValue::Number(ln));
            if ln > 0.0 {
                let _ = crate::same::set(ui, "bar-left-chip-x", SValue::Number(lx));
            }
            let _ = crate::same::set(ui, "bar-right-folded", SValue::Number(rn));
            if rn > 0.0 {
                let _ = crate::same::set(ui, "bar-right-chip-x", SValue::Number(rx));
            }
            let _ = crate::same::set(ui, "bar-status-x", SValue::Number(view.status_x as f64));
            let _ = crate::same::set(ui, "bar-status-room", SValue::Number(view.status_room as f64));
        };
        // Those an earlier view was still placing stay hidden until its moment is over, whatever came in meanwhile
        let waiting = self.bar_reveal.borrow_mut().take().map(|v| v.returning).unwrap_or_default();
        let more = !view.returning.is_empty();
        for id in waiting {
            if !view.returning.contains(&id) && view.rows.iter().any(|r| r.id == id && r.state != crate::bar::State::Hidden) {
                view.returning.push(id);
            }
        }
        if view.returning.is_empty() {
            self.bar_timer.stop();
            set_all(&view, &[]);
            return;
        }
        // Pins coming back are put where they belong while they are still hidden, and shown a moment later
        set_all(&view, &view.returning);
        *self.bar_reveal.borrow_mut() = Some(view);
        if !more {
            return;
        }
        let weak = Rc::downgrade(self);
        self.bar_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(30), move || {
            if let Some(w) = weak.upgrade() {
                let view = w.bar_reveal.borrow_mut().take();
                if let Some(view) = view {
                    w.push_bar(crate::bar::View { returning: Vec::new(), ..view });
                }
            }
        });
    }

    /// Colour grading's compare: the shown stream's picture before its colour step left of the line.
    /// What the Compare split of the shown frame is made from: its line and the before picture, the same for every retry of one frame.
    fn colour_split_tag(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let st = self.state.borrow();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        if let (Some(position), Some(id)) = (st.colour.split(), st.streams.source_id.as_deref()) {
            position.to_bits().hash(&mut hasher);
            st.colour_before.lock().unwrap().get(id).map(|b| std::sync::Arc::as_ptr(&b.data) as usize).hash(&mut hasher);
        }
        hasher.finish()
    }

    pub fn with_colour_split(&self, frame: telescope_core::Frame) -> telescope_core::Frame {
        let st = self.state.borrow();
        let (Some(position), Some(id)) = (st.colour.split(), st.streams.source_id.as_deref()) else { return frame };
        let before = st.colour_before.lock().unwrap().get(id).cloned();
        before.map_or(frame.clone(), |b| telescope_core::colour::with_split(&b, &frame, position))
    }

    /// Host::copy_text: onto the clipboard, through the window's hidden TextInput.
    /// Opens url, or copies what a copy_url holds (a banner's Copy command).
    pub fn follow_url(&self, url: &str) {
        match url.strip_prefix(crate::banners::COPY_SCHEME) {
            Some(text) => self.copy_text(text),
            None => open_url(url),
        }
    }

    pub(crate) fn copy_text(&self, text: &str) {
        if self.ui.is_asleep() {
            return crate::asleep::copy(self, text);
        }
        let _ = self.ui.invoke("copy-text", &[SValue::String(text.into())]);
    }

    fn number(&self, name: &str) -> f32 {
        match self.ui.get_property(name) { Ok(SValue::Number(n)) => n as f32, _ => 0.0 }
    }

    /// Scrolls the column a control that just got keyboard focus is in, so it's in view (ensureWidgetVisible).
    fn reveal(&self, x: f32, y: f32, h: f32) {
        crate::steady::of(&self.ui).person_moved(&self.ui);
        let (top, height) = (self.number("view-top"), self.number("view-height"));
        let col = (0..3).rev().find(|c| self.number(&format!("c{c}w")) > 0.0 && x - 16.0 >= self.number(&format!("c{c}x"))).unwrap_or(0);
        let name = format!("scroll{col}");
        let scroll = self.number(&name);
        let margin = 10.0;
        let to = if y < top + margin { scroll - (top + margin - y) } else if y + h > top + height - margin { scroll + (y + h - (top + height - margin)) } else { return };
        // Near the top it goes to the top: the card's own margin is part of what's brought into view
        let to = if to < margin { 0.0 } else { to };
        let _ = self.ui.set_property(&name, SValue::Number(f64::from(to)));
    }

    fn banner_pressed(self: &Rc<Self>, key: &str, pressed: crate::banners::Pressed) {
        use crate::banners::Pressed;
        use telescope_core::ui::IssueDoes;
        match pressed {
            Pressed::Action(_) if key == crate::shell::SETTINGS_AWAY => {
                if !self.restart_app() {
                    self.state.borrow_mut().offer_settings_again();
                }
            }
            Pressed::Action(IssueDoes::OpenSettings { tab }) => {
                if key == "plugins_off" {
                    let s = self.state.borrow_mut();
                    let _ = s.file.update(crate::switches::notice_off);
                }
                self.state.borrow_mut().effects.push(Effect::OpenSettings(tab));
            }
            Pressed::Action(IssueDoes::OpenUrl { url }) => self.follow_url(&url),
            Pressed::Action(IssueDoes::StartAgain { source_id, before }) => {
                // The plugin that showed it changes something first (Connect via back to Automatic)
                self.start_source(source_id, before.map(|action| (key.to_string(), action)));
            }
            Pressed::Action(IssueDoes::Plugin { id }) => self.tell_issue(key, &id),
            Pressed::Action(IssueDoes::CameraOnAgain { source_id }) => {
                // The switch is the panels' stream's
                if let Some(id) = source_id.as_deref() {
                    self.with_flow(|flow, host| flow.focus_stream(host, id));
                }
                self.state.borrow_mut().effects.push(Effect::CameraOn { on: true, auto: false });
            }
            Pressed::Action(IssueDoes::ChangeAddress { source_id }) => {
                // The dialog is the Sources tab's
                self.state.borrow_mut().effects.push(Effect::OpenSettings("sources".into()));
                self.process();
                self.emit(telescope_core::event::Event::SourceAddressRequested { source_id });
            }
            Pressed::Dismissed => {
                if key == "plugins_off" {
                    let s = self.state.borrow_mut();
                    let _ = s.file.update(crate::switches::notice_off);
                } else {
                    self.tell_issue(key, "dismiss");
                }
            }
            Pressed::Nothing => {}
        }
    }

    /// A banner's plugin button: a banner of an added plugin is heard by that plugin alone, one of the app's by every plugin (the one
    /// that showed it knows its key).
    pub(crate) fn tell_issue(&self, key: &str, id: &str) {
        let (key, id) = (key.to_string(), id.to_string());
        let owner = telescope_core::ui::issue_owner(&key).map(|(owner, _)| owner.to_string());
        self.state.borrow_mut().each(|p, host| {
            if owner.as_deref().is_none_or(|owner| p.info().name == owner) {
                p.on_issue_action(host, &key, &id);
            }
        });
    }

    /// Each piece's starting properties from its UiSpec.
    fn first_props(&self) {
        let mut s = self.state.borrow_mut();
        let mut start = Vec::new();
        for slot in &s.slots {
            if let Some(card) = &slot.card {
                start.push(Effect::Props { plugin: slot.info.name.clone(), ui: "card".into(), props: card.ui.props.clone() });
            }
            if let Some(h) = &slot.header {
                start.push(Effect::Props { plugin: slot.info.name.clone(), ui: "header".into(), props: h.props.clone() });
            }
        }
        s.effects.splice(0..0, start);
    }

    /// Delivers queued events and carries out what plugins asked for, until nothing more comes.
    pub fn process(self: &Rc<Self>) {
        self.save_ended();
        self.state.borrow_mut().expire_preview_messages(std::time::Instant::now());
        self.sync_camera(); // the events below may be about it, and plugins read it back
        for _ in 0..50 {
            self.show_bar();
            {
                let mut state = self.state.borrow_mut();
                let within = state.carrying_out;
                state.carrying_out |= !state.effects.is_empty();
                state.deliver_events();
                state.carrying_out = within;
            }
            let queued = self.state.borrow().effects.len();
            if queued == 0 {
                break;
            }
            // Off the front, so a nested process (the stream flow's) carries out older effects before the ones its hooks add
            for _ in 0..queued {
                let next = {
                    let mut state = self.state.borrow_mut();
                    if state.effects.is_empty() {
                        break;
                    }
                    state.effects.remove(0)
                };
                let within = std::mem::replace(&mut self.state.borrow_mut().carrying_out, true);
                self.apply(next);
                self.state.borrow_mut().carrying_out = within;
            }
        }
        if self.sync_camera() {
            self.process(); // the Preview's redraw is an effect still to carry out
        }
        self.keep_source_names();
        if self.tell_cameras() {
            return self.process(); // the plugins that show the list hear of it
        }
        self.show_cameras();
        self.sync_carriers();
        self.sync_preview_wake();
        self.show_banners();
        self.show_bar();
        self.paint_pick();
        self.paint_layers();
        self.paint_message();
        self.refresh_tray_tip();
        self.retune_housekeeping();
    }

    /// A stream's slot got a frame (WakingSlot): paints the newest one now, and any that came after the wake was asked for with it.
    pub fn frame_ready(self: &Rc<Self>) {
        self.streams.frame_wake.store(false, std::sync::atomic::Ordering::SeqCst);
        self.paint_preview();
        self.paint_pick();
        self.paint_layers();
    }

    pub(crate) fn sync_preview_visibility(&self) {
        let popout_seen = self.popout_seen();
        let unwanted = !(window_seen(self.ui.window()) || popout_seen);
        let was_unwanted = self.streams.frame_unwanted.swap(unwanted, std::sync::atomic::Ordering::SeqCst);
        if unwanted {
            self.painted.set(0);
            if !was_unwanted {
                (app_hooks().release_memory_soon)();
            }
        }
        self.set_popout_open(popout_seen);
        self.retune_housekeeping();
    }

    /// Starts the timer that checks focus, stalled pictures and visible thumbnails.
    pub fn start_housekeeping(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.preview_timer.start(slint::TimerMode::Repeated, Duration::from_millis(100), move || {
            if let Some(w) = weak.upgrade() {
                if crate::tray::take_raise() {
                    w.show_window();
                } else {
                    w.housekeeping();
                }
            }
        });
    }

    /// Sets how often the timer looks around (preview::housekeeping_interval). Also asked after every pass over the plugins' events, so
    /// a stream, a message or a pop-out asked for is looked after at the quick pace from then on.
    pub(crate) fn retune_housekeeping(&self) {
        let popout_visible = self.popout.borrow().as_ref().is_some_and(|p| p.window().is_visible());
        // A window hidden behind another is still looked after at the quick pace, so its picture is back as soon as it shows again
        let open = crate::preview::window_seen(self.ui.window().is_visible(), self.ui.window().is_minimized());
        let plugin_visible = (open && self.cameras.editing.get()) || self.plugin_windows.borrow().iter().any(|(_, _, ui)| ui.window().is_visible());
        let interval = crate::preview::housekeeping_interval(open, popout_visible, plugin_visible, self.quiet());
        if self.preview_timer.interval() != interval {
            self.preview_timer.set_interval(interval);
        }
        crate::input::set_lazy(interval == crate::preview::IDLE_TICK);
    }

    /// Nothing is going on in the window that the timer has to catch quickly: no stream, no message on the picture, no pop-out asked
    /// for, and no touch for a moment.
    fn quiet(&self) -> bool {
        if crate::input::touched_lately() || self.is_streaming() || self.state.borrow().preview_messages.active() || self.popout.borrow().is_some() {
            return false;
        }
        let asked = self.pieces.iter().find(|r| r.plugin == "preview" && r.ui == "card")
            .is_some_and(|r| self.ui.get_property(&format!("{}-popout", r.id)).ok() == Some(SValue::Bool(true)));
        !asked
    }

    /// Whether a frame has asked for a paint that hasn't run yet, for tests.
    pub fn frame_waits(&self) -> bool {
        self.streams.frame_wake.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// How often the timer is set to look around now, for tests.
    pub fn housekeeping_ms(&self) -> u128 {
        self.preview_timer.interval().as_millis()
    }

    /// A window event says the main window may have been minimised or restored: looks now, not on the next slow tick.
    pub(crate) fn visibility_changed(self: &Rc<Self>) {
        self.sync_preview_visibility();
        self.watch_focus();
    }

    pub(crate) fn housekeeping(self: &Rc<Self>) {
        self.sync_preview_visibility();
        self.sync_preview_wake();
        self.watch_focus();
        crate::asleep::look(self);
        self.paint_preview();
        let now = std::time::Instant::now();
        if now.duration_since(self.tidied.get()) >= TIDY_EVERY {
            self.tidied.set(now);
            let said = self.state.borrow().banners.issue(crate::shell::SETTINGS_AWAY).cloned();
            let back = self.state.borrow_mut().settings_are_back();
            if back && self.restart_app() {
                return;
            }
            if self.state.borrow().banners.issue(crate::shell::SETTINGS_AWAY) != said.as_ref() {
                self.process();
            }
            // A change made outside save_now(), like a plugin's switch, while the settings' server was away
            if !self.save_timer.running() && self.state.borrow().file.holds_changes() {
                self.schedule_save();
            }
            // A window that was just built or opened leaves thousands; the few of an ordinary while aren't worth going through the heap for
            if slint_interpreter::let_go_of_idle_code() > 500 {
                (app_hooks().release_memory_soon)();
            }
        }
        let expired = self.state.borrow_mut().expire_preview_messages(now);
        if expired {
            self.process();
        } else {
            let due = self.state.borrow_mut().preview_messages.due(now);
            if due {
                self.paint_message();
            }
        }
        if window_seen(self.ui.window()) || self.popout_seen() {
            self.paint_pick();
            self.paint_layers();
        }
        if window_seen(self.ui.window()) {
            self.update_thumbnails();
        }
    }

    /// The preview's newest frame from the stream the panels show, painted at the size of the pop-out window when it's
    /// open, else of the card's stage when the card shows one.
    pub fn paint_preview(self: &Rc<Self>) {
        let Some(r) = self.pieces.iter().find(|r| r.plugin == "preview" && r.ui == "card") else { return };
        let prop = |name: &str| self.ui.get_property(&format!("{}-{name}", r.id)).ok();
        let on = |name: &str| prop(name) == Some(SValue::Bool(true));
        self.follow_popout(on("popout"), match prop("popout-asks") { Some(SValue::Number(n)) => n as i32, _ => 0 });
        let popout = self.popout.borrow().as_ref().map(|p| p.clone_strong());
        let popout_seen = popout.as_ref().is_some_and(|p| window_seen(p.window()));
        let card = popout.is_none() && on("visible-card") && on("showing");
        if !crate::preview::wants_frames(popout_seen, card, window_seen(self.ui.window())) {
            self.painted.set(0);
            return;
        }
        if let Some(p) = &popout {
            for name in ["stage-cursor", "marker-shown", "marker-u", "marker-v", "lens-boxes", "boxes-opacity", "skeleton-lines", "start-step", "start-text"] {
                if let Some(value) = prop(name) {
                    if p.get_property(name).ok().as_ref() != Some(&value) {
                        let _ = p.set_property(name, value);
                    }
                }
            }
        }
        // A new stream's first frame is a new one whatever its number, even with no paint since the last stream stopped
        let stream_gen = match prop("stream-gen") { Some(SValue::Number(n)) => n as i32, _ => 0 };
        if self.painted_gen.replace(stream_gen) != stream_gen {
            self.painted.set(0);
            self.opener.take();
        }
        // _clear: nothing to show, on the pop-out too, and the next stream's first frame is a new one whatever its number
        if !on("camera-on") || !self.is_streaming() {
            if let Some(p) = &popout {
                let _ = p.set_property("has-frame", SValue::Bool(false));
            }
            self.painted.set(0);
            self.opener.take();
            return;
        }
        let Some((picture, number)) = self.preview_picture() else { return };
        let frame = picture.metadata().clone();
        // The Compare split is only made for a frame that gets painted; a pick under way needs it now
        let picking = !self.state.borrow().overlays.picking().is_empty();
        let frame = if picking {
            let Some(landed) = self.preview_in_memory(&picture, true) else { return };
            self.with_colour_split(landed)
        } else {
            frame
        };
        self.state.borrow_mut().overlays.shown_frame(&frame);
        if !self.show_opening(&picture, popout.is_some()) {
            return;
        }
        if let Some(p) = &popout {
            fit_popout(p, frame.width, frame.height, self.popout_place.borrow().as_deref());
        }
        // A pass asked for the preview to be drawn again
        let (passes, asked) = {
            let st = self.state.borrow();
            (crate::preview_passes::PassWork::sorted(&st.passes), st.preview_dirty.swap(false, std::sync::atomic::Ordering::SeqCst))
        };
        if asked {
            self.painted.set(0);
        }
        // Kept until the overlay is drawn: the picture it goes on may only land later
        let dirty = self.overlay_pending.look(asked);
        // Only a tint the card can't draw is the worker's: painted a frame late, so a frame already painted is painted again once its result is in
        let on_card = {
            let mut painter = self.painter.borrow_mut();
            // A painter whose card was lost refuses every frame: the CPU's takes its place, and the picture is painted again at once
            let services = self.services.as_ref();
            let stand_in = || services.map(|s| Box::new(crate::preview::ThreadedPainter::for_window(s.media.scaler())) as Box<dyn crate::preview::Painter>);
            if crate::preview::replace_lost(&mut painter, stand_in) {
                self.painted.set(0);
            }
            painter.as_ref().is_some_and(|p| p.on_card())
        };
        let plan = crate::preview_passes::PassWork::plan(&passes, on_card);
        let tints = plan.cpu_tints;
        let source = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (stream_gen, self.preview_source()).hash(&mut hasher);
            hasher.finish()
        };
        if self.painted_source.replace(source) != source {
            if let Some(p) = self.painter.borrow_mut().as_mut() {
                p.restart();
            }
        }
        let stage = match &popout {
            Some(p) => (p.window().size().width, p.window().size().height),
            None => {
                let scale = self.ui.window().scale_factor();
                let px = |name: &str| match prop(name) {
                    Some(SValue::Number(v)) => (v as f32 * scale).round().max(0.0) as u32,
                    _ => 0,
                };
                (px("stage-width"), px("stage-height"))
            }
        };
        // A stalled stream's last frame is painted again when the stage it fills changed size
        let (w, h) = crate::preview::fit_within((frame.width, frame.height), stage);
        let resized = self.painted_size.get() != (w, h);
        let again = number == self.painted.get();
        let ready = self.painter.borrow().as_ref().is_some_and(|p| p.ready());
        // A tinting pass paints the picture itself: what the fallback finished meanwhile is dropped, or it would stay waiting for ever
        if tints && ready {
            if let Some(p) = self.painter.borrow_mut().as_mut() {
                let _ = p.paint_ready(w, h);
            }
        }
        let ready = ready && !tints;
        if again && !resized && !ready && !(tints && self.passes.borrow().tint_newer(source)) {
            return;
        }
        // Every frame, or fewer while the computer is behind (Preview::pace); what's left out only changes what's painted here, and a resized stage paints at once
        telescope_core::effort::Effort::global().note_preview();
        let every = match prop("sparse") { Some(SValue::Number(n)) => n as u32, _ => 0 };
        let due = again || self.cadence.borrow_mut().due(number, every, self.painted.get() == 0 || self.painted_stage.get() != stage);
        // A picture that finished off the window's thread goes up on its own, but the next one is only asked for when the cadence says
        let take_only = match crate::preview::step(due, ready, tints) {
            crate::preview::Step::Skip => return,
            step => step == crate::preview::Step::Take,
        };
        let tag = crate::preview::paint_tag(self.colour_split_tag(), number);
        let ram = picking || !on_card || self.preview_fit(&picture).is_some() || self.state.borrow().colour.split().is_some() || self.passes.borrow().needs_copy(&passes, plan.card);
        let frame = if ram && !picking {
            let Some(landed) = self.preview_in_memory(&picture, false) else { return };
            landed
        } else {
            frame
        };
        let frame = if picking || take_only { frame } else { self.with_colour_split(frame) };
        if !self.logged.replace(true) {
            log::info!("Preview: {}x{} {:?} frames shown at {w}x{h}", frame.width, frame.height, frame.format);
        }
        // Passes that tint the picture, or want a look at it, get a CPU copy at the size it is painted at, made on a worker so the
        // window never waits on the graphics card for it; a tint is painted a frame late, from the worker's last result
        let mut worker_up = true;
        if !take_only && (!again || resized) && self.passes.borrow().needs_copy(&passes, plan.card) {
            let scaler = || self.services.as_ref().map(|s| s.media.scaler());
            let dirty = self.state.borrow().preview_dirty.clone();
            worker_up = self.passes.borrow_mut().submit(scaler, &passes, &frame, crate::preview_passes::FrameId { source, number }, (w, h), &dirty);
        }
        if !tints {
            self.passes.borrow_mut().stop_tinting();
        }
        let tinted = if tints && worker_up {
            // Nothing yet for this stream, run of tinting or size: what's up stays until the worker's first picture asks for a paint,
            // unless the worker has had so long that it can't be making one
            let image = self.passes.borrow_mut().tinted(w, h, source);
            if image.is_none() && !self.passes.borrow().tint_gave_up() {
                return;
            }
            image
        } else {
            None
        };
        let image = match tinted {
            Some(image) => image,
            None if take_only => {
                let Some(image) = self.painter.borrow_mut().as_mut().and_then(|p| p.paint_ready(w, h)) else { return };
                self.painted_size.set((w, h));
                self.painted_stage.set(stage);
                image
            }
            None => {
                let mut painter = self.painter.borrow_mut();
                if painter.is_none() {
                    let Some(services) = &self.services else { return };
                    *painter = Some(Box::new(crate::preview::CpuPainter(services.media.scaler())));
                }
                // The scopes' small copy is only read back for a new frame, and the stripes move on with each one painted
                let scope = plan.card && (!again || resized) && self.passes.borrow().scope_due(&passes);
                let spec = plan.spec.map(|s| self.passes.borrow_mut().stepped(s));
                let Some(image) = painter.as_mut().and_then(|p| {
                    p.derived_from(tag);
                    p.set_tint(spec, scope);
                    if ram { p.paint(&frame, w, h) } else { p.paint_picture(&picture, w, h) }
                }) else {
                    // A picture the card can't draw from waits for its landing, which is made elsewhere
                    if !ram {
                        let _ = self.preview_in_memory(&picture, false);
                    }
                    return;
                };
                if let Some(copy) = painter.as_mut().and_then(|p| p.take_scope()) {
                    let dirty = self.state.borrow().preview_dirty.clone();
                    self.passes.borrow_mut().analyse(&passes, &copy, &dirty);
                }
                image
            }
        };
        if !take_only {
            self.painted.set(number);
            self.painted_size.set((w, h));
            self.painted_stage.set(stage);
        }

        let (target, id) = match &popout {
            Some(p) => (p, ""),
            None => (&self.ui, r.id.as_str()),
        };
        let name = |n: &str| if id.is_empty() { n.to_string() } else { format!("{id}-{n}") };
        let _ = target.set_property(&name("frame"), SValue::Image(image));
        let _ = target.set_property(&name("has-frame"), SValue::Bool(true));
        // What passes draw over the frame, as one picture the size it's shown at
        let mut work = self.passes.borrow_mut();
        let shown = crate::preview::shown_size((frame.width, frame.height), stage);
        if work.overlay_due(dirty, shown) {
            self.overlay_pending.drawn();
            let overlay = work.overlay(&passes, shown.0, shown.1, self.ui.window().scale_factor());
            let _ = target.set_property(&name("has-overlay"), SValue::Bool(overlay.is_some()));
            if let Some(overlay) = overlay {
                let _ = target.set_property(&name("overlay"), SValue::Image(overlay));
            }
        }
    }

    /// The size the camera takes when this picture can be scaled to it on the card.
    fn preview_fit(&self, picture: &telescope_core::media::PipelineFrame) -> Option<(u32, u32)> {
        // Only a picture that keeps its fitted copy can be painted from it
        let (width, height) = self.preview_worker()?.inner.camera_fit()?;
        (picture.keeps_fitted() && picture.fits_on_card(width, height)).then_some((width, height))
    }

    /// The preview picture's pixels without waiting for the card: one not landed yet is landed on a thread of its own and painted after, and the stream lands the next ones.
    fn preview_in_memory(&self, picture: &telescope_core::media::PipelineFrame, whole: bool) -> Option<telescope_core::Frame> {
        // A picture kept on the card for the camera is painted from the size the camera takes, which the camera's own scaling shares: the preview is
        // far smaller, and landing the whole picture for it would undo what keeping it there saves
        if let Some((width, height)) = self.preview_fit(picture).filter(|_| !whole) {
            if let Some(frame) = picture.landed().or_else(|| picture.landed_fitted(width, height)) {
                return Some(frame);
            }
            let number = picture.metadata().number;
            if self.landing.replace(number) != number {
                let (picture, card) = (picture.clone(), telescope_core::busy::CARD.hold());
                let started = std::thread::Builder::new().name("preview-landing".into()).spawn(move || {
                    let _card = card;
                    let picture = picture; // let go of before the card is
                    if picture.land_fitted_until(width, height, &|| false).is_none() {
                        picture.land();
                    }
                    let _ = slint::invoke_from_event_loop(|| with_window(|w| w.frame_ready()));
                });
                if let Err(e) = started {
                    log::warn!("The preview has no thread to read a picture back on: {e}");
                    self.landing.set(0);
                }
            }
            return None;
        }
        // Asked every time, so the stream keeps landing what it makes for as long as the window paints from memory
        if let Some(worker) = self.preview_worker() {
            worker.inner.slot().want_ram();
        }
        if let Some(frame) = picture.landed() {
            return Some(frame);
        }
        let number = picture.metadata().number;
        if self.landing.replace(number) != number {
            let (picture, card) = (picture.clone(), telescope_core::busy::CARD.hold());
            let started = std::thread::Builder::new().name("preview-landing".into()).spawn(move || {
                let _card = card;
                let picture = picture; // let go of before the card is
                picture.land();
                let _ = slint::invoke_from_event_loop(|| with_window(|w| w.frame_ready()));
            });
            if let Err(e) = started {
                log::warn!("The preview has no thread to read a picture back on: {e}");
                self.landing.set(0);
            }
        }
        None
    }

    /// The shapes plugins draw on the preview card's picture (add_preview_layer), at the picture's size now.
    pub fn paint_layers(&self) {
        let Some(r) = self.pieces.iter().find(|r| r.plugin == "preview" && r.ui == "card") else { return };
        // On the pop-out while it's open: the card is hidden then
        let popout = self.popout.borrow().as_ref().map(|p| p.clone_strong());
        let target = popout.as_ref().unwrap_or(&self.ui);
        if !window_seen(target.window()) {
            return;
        }
        let name = |n: &str| if popout.is_some() { n.to_string() } else { format!("{}-{n}", r.id) };
        let number = |n: &str| match target.get_property(&name(n)) { Ok(SValue::Number(v)) => v as f32, _ => 0.0 };
        let warped = SValue::Bool(self.state.borrow().overlays.warping());
        if target.get_property(&name("warped")).ok().as_ref() != Some(&warped) {
            let _ = target.set_property(&name("warped"), warped);
        }
        let drawing = crate::overlays::layer_drawing(&self.state.borrow().layers, number("pic-width"), number("pic-height"));
        if *self.layers_drawn.borrow() == drawing {
            return;
        }
        let colour = |c: Option<[u8; 4]>| {
            let [r, g, b, a] = c.unwrap_or([0; 4]);
            SValue::Brush(slint::Brush::SolidColor(slint::Color::from_argb_u8(a, r, g, b)))
        };
        let paths: Vec<SValue> = drawing.0.iter().map(|p| {
            SValue::Struct(Struct::from_iter([
                ("commands".to_string(), SValue::String(p.commands.as_str().into())),
                ("stroke".to_string(), colour(p.stroke)),
                ("width".to_string(), SValue::Number(if p.stroke.is_some() { p.width as f64 } else { 0.0 })),
                ("fill".to_string(), colour(p.fill)),
                ("evenodd".to_string(), SValue::Bool(p.evenodd)),
            ]))
        }).collect();
        let texts: Vec<SValue> = drawing.1.iter().map(|t| {
            SValue::Struct(Struct::from_iter([
                ("x".to_string(), SValue::Number(t.x as f64)),
                ("y".to_string(), SValue::Number(t.y as f64)),
                ("text".to_string(), SValue::String(t.text.as_str().into())),
                ("color".to_string(), colour(Some(t.color))),
                ("size".to_string(), SValue::Number(t.size as f64)),
            ]))
        }).collect();
        let _ = target.set_property(&name("layer-paths"), SValue::Model(ModelRc::new(VecModel::from(paths))));
        let _ = target.set_property(&name("layer-texts"), SValue::Model(ModelRc::new(VecModel::from(texts))));
        *self.layers_drawn.borrow_mut() = drawing;
    }

    /// The pick under way on the preview's picture (overlays.rs), drawn from the overlays as they are now, on the pop-out
    /// while it's open and the card otherwise.
    fn paint_pick(&self) {
        let Some(r) = self.pieces.iter().find(|r| r.plugin == "preview" && r.ui == "card") else { return };
        let popout = self.popout.borrow().as_ref().map(|p| p.clone_strong());
        let target = popout.as_ref().unwrap_or(&self.ui);
        if !window_seen(target.window()) {
            return;
        }
        let name = |n: &str| if popout.is_some() { n.to_string() } else { format!("{}-{n}", r.id) };
        let number = |n: &str| match target.get_property(&name(n)) { Ok(SValue::Number(v)) => v as f32, _ => 0.0 };
        let st = self.state.borrow();
        let drawing = st.overlays.pick_drawing(&st.view);
        let shown = target.get_property(&name("picking")) == Ok(SValue::Bool(true));
        if drawing.is_none() && !shown {
            return;
        }
        let (dim, line, handles) = drawing.as_ref().map(|d| d.paths(number("pic-width"), number("pic-height"))).unwrap_or_default();
        let cursor = st.overlays.cursor.map_or("", |c| c.name());
        let picking = drawing.is_some();
        let hint = drawing.map(|d| d.hint).unwrap_or_default();
        let text = |t: &str| SValue::String(t.into());
        let props = [("picking", SValue::Bool(picking)), ("pick-dim", text(&dim)), ("pick-line", text(&line)),
            ("pick-handles", text(&handles)), ("pick-hint", text(&hint)), ("pick-cursor", text(cursor))];
        for (n, v) in props {
            if target.get_property(&name(n)).ok().as_ref() != Some(&v) {
                let _ = target.set_property(&name(n), v);
            }
        }
    }

    fn paint_message(&self) {
        let Some(r) = self.pieces.iter().find(|r| r.plugin == "preview" && r.ui == "card") else { return };
        let source = self.preview_focus_id();
        let drawing = self.state.borrow().preview_messages.drawing(source.as_deref(), std::time::Instant::now());
        // Nothing shown now and nothing shown last time leaves the properties as they are
        if !drawing.visible && !self.message_shown.replace(false) {
            return;
        }
        self.message_shown.set(drawing.visible);
        let text = |s: &str| SValue::String(s.into());
        let props = [
            ("message-visible", SValue::Bool(drawing.visible)),
            ("message-text", text(&drawing.text)),
            ("message-detail", text(&drawing.detail)),
            ("message-step", text(&drawing.step)),
            ("message-countdown", text(&drawing.countdown)),
            ("message-progress", SValue::Number(drawing.progress as f64)),
            ("message-counting", SValue::Bool(drawing.counting)),
            ("message-dim", SValue::Bool(drawing.dim)),
        ];
        let popout = self.popout.borrow().as_ref().map(|p| p.clone_strong());
        for (key, value) in props {
            let name = format!("{}-{key}", r.id);
            if self.ui.get_property(&name).ok().as_ref() != Some(&value) {
                let _ = self.ui.set_property(&name, value.clone());
            }
            if let Some(p) = &popout {
                if p.get_property(key).ok().as_ref() != Some(&value) {
                    let _ = p.set_property(key, value);
                }
            }
        }
    }

    /// Visible pop-out and plugin windows and the joined picture's editor keep the stream's steps running (idle.rs).
    fn set_popout_open(&self, seen: bool) {
        let editing = self.cameras.editing.get() && window_seen(self.ui.window());
        let open = seen || editing || self.plugin_windows.borrow().iter().any(|(_, _, ui)| window_seen(ui.window()));
        let mut st = self.state.borrow_mut();
        if st.other_windows != open {
            st.other_windows = open;
            st.sync_idle();
        }
    }

    /// Gives a window beside this one its Theme and card colours.
    fn colour_window(&self, ui: &ComponentInstance) {
        for name in ["look", "own-hues"] {
            if let Ok(value) = self.ui.get_global_property("Theme", name) {
                let _ = ui.set_global_property("Theme", name, value);
            }
        }
    }

    /// The same for the pop-out, whose marks take their colours from here.
    fn colour_popout(&self, p: &ComponentInstance) {
        self.colour_window(p);
        let hue = self.ui.invoke_global("Theme", "plugin-hue", &[SValue::String("vision".into())]).ok();
        for (mark, colour) in [
            ("marker-colour", self.ui.get_global_property("Theme", "accent-soft").ok()),
            ("held-out", self.ui.get_global_property("Theme", "warn").ok()),
            ("bone", hue),
        ] {
            if let Some(colour) = colour {
                let _ = p.set_property(mark, colour);
            }
        }
    }

    /// Every open window beside this one follows a change of Theme or card colours, and with `reframe` its title bar too.
    fn colour_side_windows(&self, reframe: bool) {
        let dress = |ui: &ComponentInstance| if reframe { crate::frame::dress(ui) };
        for (_, _, open) in self.plugin_windows.borrow().iter() {
            self.colour_window(open);
            dress(open);
        }
        if let Some(popout) = self.popout.borrow().as_ref() {
            self.colour_popout(popout);
            dress(popout);
        }
    }

    fn popout_seen(&self) -> bool {
        self.popout.borrow().as_ref().is_some_and(|p| window_seen(p.window()))
    }

    fn follow_popout(self: &Rc<Self>, open: bool, asks: i32) {
        let shown = self.popout.borrow().is_some();
        if open && !shown {
            crate::asleep::ready(self);
            match crate::compile::compile("popout.slint", POPOUT, Vec::new(), "PreviewPopout").and_then(|d| d.create().map_err(|e| e.to_string())) {
                Ok(p) => {
                    p.window().set_size(slint::LogicalSize::new(640.0, 360.0));
                    p.window().on_close_requested(|| {
                        with_window(|w| {
                            w.call_ui("preview", "card", "popout-closed");
                        });
                        slint::CloseRequestResponse::HideWindow
                    });
                    for callback in ["view-pointer", "view-wheel", "pick-pointer", "pick-key"] {
                        let weak = Rc::downgrade(self);
                        let _ = p.set_callback(callback, move |args| {
                            if let Some(w) = weak.upgrade() {
                                let event = UiEvent { ui: "card".into(), callback: callback.into(), args: args.iter().map(to_json).collect() };
                                w.state.borrow_mut().ui_event("preview", event);
                                w.process();
                            }
                            SValue::Void
                        });
                    }
                    set_app_icon(&p);
                    crate::appearance::apply_opening(&p);
                    if let Ok(font) = self.ui.get_global_property("Theme", "font") {
                        let _ = p.set_property("layer-font", font);
                    }
                    self.colour_popout(&p);
                    crate::start_art::install(&p);
                    let _ = p.show();
                    crate::frame::dress(&p);
                    let place = crate::screen::Placement::new(crate::screen::Limits::shaped((160.0, 90.0)));
                    crate::screen::watch(&p, &place);
                    crate::screen::keep_inside(&p, &place);
                    *self.popout_place.borrow_mut() = Some(place);
                    *self.popout.borrow_mut() = Some(p);
                    self.set_popout_open(self.popout_seen());
                    self.layers_drawn.take();
                    self.painted.set(0);
                }
                Err(e) => log::error!("The preview couldn't pop out: {e}"),
            }
            self.popout_asks.set(asks);
        } else if !open && shown {
            if let Some(p) = self.popout.borrow_mut().take() {
                let _ = p.hide();
            }
            crate::start_art::forget_stage(1);
            self.popout_place.take();
            self.set_popout_open(false);
            self.layers_drawn.take();
            self.painted.set(0);
        } else if open && asks != self.popout_asks.get() {
            self.popout_asks.set(asks);
            if let Some(p) = self.popout.borrow().as_ref() {
                let _ = p.show();
                bring_forward(p);
            }
        }
    }

    /// Hides every card but plugin's, so it alone sits at the top of its column; false when the plugin has no card.
    pub fn only_card(&self, plugin: &str) -> bool {
        let _ = self.ui.set_property("card-folds", SValue::Bool(false));
        let mut found = false;
        for r in self.pieces.iter().filter(|r| r.ui == "card") {
            found |= r.plugin == plugin;
            if r.plugin != plugin {
                let _ = self.ui.set_property(&format!("{}-visible", r.id), SValue::Bool(false));
            }
        }
        found
    }

    /// What the window calls this property of a plugin's card, for tests.
    pub fn card_property(&self, plugin: &str, property: &str) -> Option<String> {
        Some(format!("{}-{property}", self.pieces.iter().find(|r| r.plugin == plugin && r.ui == "card")?.id))
    }

    /// Where plugin's card is in the window, in logical pixels: (x, y, width, height).
    pub fn card_rect(&self, plugin: &str) -> Option<(f32, f32, f32, f32)> {
        let r = self.pieces.iter().find(|r| r.plugin == plugin && r.ui == "card")?;
        let e = i_slint_backend_testing::ElementHandle::find_by_element_id(&self.ui, &format!("TelescopeWindow::{}", r.id)).next()?;
        let (pos, size) = (e.absolute_position(), e.size());
        Some((pos.x, pos.y, size.width, size.height))
    }

    /// Puts an event on the bus as if a plugin sent it, and lets the plugins hear it (scenes stand in for unported plugins).
    pub fn emit(self: &Rc<Self>, event: telescope_core::event::Event) {
        self.state.borrow_mut().bus.emit(event);
        self.process();
    }

    /// Runs a callback of a plugin's card or header widget as if it had been clicked (scene renders open dialogs this way).
    pub fn call_ui(self: &Rc<Self>, plugin: &str, ui: &str, callback: &str) -> bool {
        let Some(r) = self.pieces.iter().find(|r| r.plugin == plugin && r.ui == ui) else { return false };
        let done = self.ui.invoke(&format!("{}-{callback}", r.id), &[]).is_ok();
        self.process();
        done
    }

    /// call_ui with the arguments the callback takes (a scene picks a kind in Add a source this way).
    pub fn call_ui_with(self: &Rc<Self>, plugin: &str, ui: &str, callback: &str, args: &[Value]) -> bool {
        let Some(r) = self.pieces.iter().find(|r| r.plugin == plugin && r.ui == ui) else { return false };
        let args: Vec<SValue> = args.iter().map(crate::slint_source::from_json).collect();
        let done = self.ui.invoke(&format!("{}-{callback}", r.id), &args).is_ok();
        self.process();
        done
    }

    /// A property of a piece of a plugin's UI in the window, as it is now.
    pub fn ui_property(&self, plugin: &str, ui: &str, name: &str) -> Option<SValue> {
        let r = self.pieces.iter().find(|r| r.plugin == plugin && r.ui == ui)?;
        self.ui.get_property(&format!("{}-{name}", r.id)).ok()
    }

    /// Whether a plugin's card is shown in the window now (it has one and it isn't hidden).
    pub fn card_shown(&self, plugin: &str) -> bool {
        let Some(r) = self.pieces.iter().find(|r| r.plugin == plugin && r.ui == "card") else { return false };
        self.ui.get_property(&format!("{}-visible", r.id)) == Ok(SValue::Bool(true))
    }

    /// Sets one property of a plugin's card or header widget, as a scene does to put a card in a state no event gets it into.
    pub fn set_card_property(self: &Rc<Self>, plugin: &str, ui: &str, prop: &str, value: &Value) -> bool {
        let Some(r) = self.pieces.iter().find(|r| r.plugin == plugin && r.ui == ui) else { return false };
        let name = format!("{}-{prop}", r.id);
        let done = self.ui.set_property(&name, to_property(&self.ui, &name, value)).is_ok();
        self.process();
        done
    }

    /// Hands the start animation the picture it opens onto, for as long as it does. False while its first one isn't in memory yet.
    fn show_opening(&self, picture: &telescope_core::media::PipelineFrame, popout: bool) -> bool {
        let at = i32::from(popout);
        let Some(stage) = crate::start_art::wants_picture(at) else {
            self.opener.take();
            return true;
        };
        let Some(services) = &self.services else { return true };
        let up = self.painted.get() != 0;
        let Some(frame) = self.preview_in_memory(picture, false) else { return up };
        let mut opener = self.opener.borrow_mut();
        opener.take_if(|o| !o.is_for(at));
        let opener = opener.get_or_insert_with(|| crate::start_art::Opener::new(at, services.media.scaler(), || {
            let _ = slint::invoke_from_event_loop(|| with_window(|w| w.frame_ready()));
        }));
        let size = crate::preview::fit_within((frame.width, frame.height), stage);
        opener.show(&frame, size, if popout { [0; 3] } else { self.stage_ground() }) || up
    }

    /// What lies round the picture on the card's stage.
    fn stage_ground(&self) -> [u8; 3] {
        match self.ui.get_global_property("Theme", "stage") {
            Ok(SValue::Brush(b)) => [b.color().red(), b.color().green(), b.color().blue()],
            _ => [0; 3],
        }
    }

    /// Puts a picture (RGB) on the preview card as a stream's newest one, for a scene.
    pub fn show_first_picture(self: &Rc<Self>, rgb: &[u8], width: u32, height: u32) {
        let Some(r) = self.pieces.iter().find(|r| r.plugin == "preview" && r.ui == "card") else { return };
        if rgb.len() != (width * height * 3) as usize {
            return;
        }
        let set = |name: &str, value: SValue| { let _ = self.ui.set_property(&format!("{}-{name}", r.id), value); };
        self.process();
        if let Some((w, h)) = crate::start_art::wants_picture(0) {
            let (w, h) = crate::preview::fit_within((width, height), (w, h));
            let small: Vec<u8> = (0..w * h).flat_map(|i| {
                // Four by four, as a real scaler would
                let mut sum = [0u32; 3];
                for n in 0..16 {
                    let (x, y) = (((i % w) * 4 + n % 4) * width / (w * 4), ((i / w) * 4 + n / 4) * height / (h * 4));
                    let at = ((y * width + x) * 3) as usize;
                    (0..3).for_each(|c| sum[c] += rgb[at + c] as u32);
                }
                [(sum[0] / 16) as u8, (sum[1] / 16) as u8, (sum[2] / 16) as u8, 255]
            }).collect();
            crate::start_art::give_picture(0, &small, (w, h), self.stage_ground());
        }
        set("frame", SValue::Image(slint::Image::from_rgb8(slint::SharedPixelBuffer::clone_from_slice(rgb, width, height))));
        set("has-frame", SValue::Bool(true));
    }

    /// Lets go of the painter and what it holds on the card.
    pub(crate) fn drop_painter(&self) {
        *self.painter.borrow_mut() = None;
    }

    /// Whether the card the window draws on was lost.
    pub fn card_lost(&self) -> bool {
        crate::preview::card_lost(&self.painter.borrow())
    }

    pub(crate) fn painter_on_card(&self) -> bool {
        self.painter.borrow().as_ref().is_some_and(|p| p.on_card())
    }

    /// Takes the preview's picture out of the windows, which may be on a card that is gone. The next paint puts one back.
    pub(crate) fn forget_picture(&self) {
        let blank = || SValue::Image(slint::Image::default());
        if let Some(name) = self.card_property("preview", "frame") {
            let _ = self.ui.set_property(&name, blank());
        }
        if let Some(p) = self.popout.borrow().as_ref() {
            let _ = p.set_property("frame", blank());
        }
        self.painted.set(0);
        self.layers_drawn.take();
    }

    /// The other windows that are up: the pop-out and the plugins' own.
    pub(crate) fn windows_up(&self) -> Vec<ComponentInstance> {
        let plugins = self.plugin_windows.borrow();
        self.popout.borrow().iter().chain(plugins.iter().map(|(_, _, ui)| ui)).filter(|ui| ui.window().is_visible()).map(|ui| ui.clone_strong()).collect()
    }

    /// The painter for a window without a card of its own.
    pub(crate) fn use_default_painter(&self) {
        if let Some(services) = &self.services {
            self.use_painter(Box::new(crate::preview::ThreadedPainter::for_window(services.media.scaler())));
        }
    }

    /// Whether another window of Telescope's is up (the pop-out, a plugin's).
    pub(crate) fn others_open(&self) -> bool {
        self.popout.borrow().is_some() || !self.plugin_windows.borrow().is_empty()
    }

    /// The window's compiled document again, out of its saved file when there is one.
    pub(crate) fn compile_again(&self) -> Result<slint_interpreter::ComponentDefinition, String> {
        let Document { files, text, .. } = Document::of(&self.state.borrow());
        crate::compile::compile(Document::NAME, &text, files, Document::COMPONENT)
    }

    /// Draws the preview through this from now on, in place of the graphics card's painter or the CPU's.
    pub fn use_painter(&self, painter: Box<dyn crate::preview::Painter>) {
        *self.painter.borrow_mut() = Some(painter);
    }

    /// The preview's pop-out window, while it's open.
    pub fn popout_window(&self) -> Option<ComponentInstance> {
        self.popout.borrow().as_ref().map(|p| p.clone_strong())
    }

    /// HostUi::open_window: builds the plugin's window and shows it, or shows it again when it's open.
    fn open_plugin_window(self: &Rc<Self>, plugin: &str, id: &str, spec: &telescope_core::ui::WindowSpec) {
        if let Some((_, _, open)) = self.plugin_windows.borrow().iter().find(|(p, i, _)| p == plugin && i == id) {
            let _ = open.show();
            crate::parent::attach(open, &self.ui);
            crate::parent::raise(open, &self.ui);
            self.sync_preview_visibility();
            return;
        }
        crate::asleep::ready(self);
        let (file, text) = source_of(plugin, id, &spec.ui);
        let component = &spec.ui.component;
        // Its file goes through the loader as a card's does, so its texts are translated
        let doc = format!("export {{ {component} }} from {};\nexport {{ KeyFocus, Answers, WindowBox, Theme, Motion, Tips }} from \"@ui-kit/ui-kit.slint\";\n", crate::slint_source::quote(&file));
        let files = match &spec.ui.source {
            SlintSource::Text(_) => vec![(file.clone(), text.clone())],
            SlintSource::File(_) => Vec::new(),
        };
        // Under the main window, as Python gives a plugin's window the host as its parent
        let built = crate::compile::compile(&format!("{plugin}-{id}-window.slint"), &doc, files, component)
            .and_then(|d| crate::parent::make(&self.ui, || d.create()).map_err(|e| e.to_string()));
        let ui = match built {
            Ok(ui) => ui,
            Err(e) => {
                log::error!("{plugin}'s window {id} didn't build: {e}");
                return;
            }
        };
        ui.window().set_size(slint::LogicalSize::new(spec.size[0], spec.size[1]));
        for cb in scan(&text, component).callbacks {
            let (plugin, id, weak) = (plugin.to_string(), id.to_string(), Rc::downgrade(self));
            let (callback, window) = (cb.clone(), ui.as_weak());
            let _ = ui.set_callback(&cb, move |args| {
                if let (Some(w), Some(window)) = (weak.upgrade(), window.upgrade()) {
                    let event = UiEvent { ui: id.clone(), callback: callback.clone(), args: args.iter().map(to_json).collect() };
                    crate::same::asked(&window, &plugin, args);
                    w.state.borrow_mut().ui_event(&plugin, event);
                    w.process();
                }
                SValue::Void
            });
        }
        let (p, i, weak) = (plugin.to_string(), id.to_string(), Rc::downgrade(self));
        ui.window().on_close_requested(move || {
            let (p, i, weak) = (p.clone(), i.clone(), weak.clone());
            // After the close request returns, since dropping the window inside its own handler isn't safe
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(w) = weak.upgrade() {
                    w.close_plugin_window(&p, &i);
                }
            });
            slint::CloseRequestResponse::HideWindow
        });
        let place = crate::screen::Placement::new(crate::screen::Limits::new((320.0, 200.0)));
        crate::keys::watch_plugin_keys(&ui, Rc::downgrade(self), crate::screen::follow(&ui, &place));
        Self::set_window_props(&ui, plugin, id, &spec.ui.props);
        self.colour_window(&ui);
        crate::appearance::apply_opening(&ui);
        let _ = ui.show();
        crate::frame::dress(&ui);
        crate::parent::attach(&ui, &self.ui);
        crate::screen::keep_inside(&ui, &place);
        self.plugin_windows.borrow_mut().push((plugin.to_string(), id.to_string(), ui));
        self.sync_preview_visibility();
    }

    /// A plugin's own window while it's open.
    pub fn plugin_window(&self, plugin: &str, id: &str) -> Option<ComponentInstance> {
        self.plugin_windows.borrow().iter().find(|(p, i, _)| p == plugin && i == id).map(|(_, _, w)| w.clone_strong())
    }

    /// HostUi::close_window, or the person closed it: gone, and the plugin hears "closed".
    /// A plugin that panicked is off until the next start: its card and header widget are hidden, its windows close and its frame steps come out.
    fn plugin_stopped(self: &Rc<Self>, plugin: &str) {
        // A timer it scheduled would wake the window for nobody
        self.timers.borrow_mut().retain(|(owner, _), _| owner != plugin);
        for r in self.pieces.iter().filter(|r| r.plugin == plugin) {
            let _ = self.ui.set_property(&format!("{}-visible", r.id), SValue::Bool(false));
        }
        let open: Vec<String> = self.plugin_windows.borrow().iter().filter(|(p, _, _)| p == plugin).map(|(_, id, _)| id.clone()).collect();
        for id in open {
            self.close_plugin_window(plugin, &id);
        }
        let stopped = self.state.borrow().stopped();
        crate::settings::plugins_stopped(stopped);
        crate::settings::hide_sections(plugin);
        self.refresh_frame_steps();
        // A stream behind the panels keeps its other steps, this plugin's go
        self.drop_steps_behind(plugin);
    }

    fn close_plugin_window(self: &Rc<Self>, plugin: &str, id: &str) {
        let gone = {
            let mut windows = self.plugin_windows.borrow_mut();
            windows.iter().position(|(p, i, _)| p == plugin && i == id).map(|at| windows.remove(at))
        };
        let Some((_, _, ui)) = gone else { return };
        let _ = ui.hide();
        self.sync_preview_visibility();
        slint::Timer::single_shot(Duration::ZERO, move || drop(ui)); // a key the plugin answered by closing it is still on its way out of it
        self.state.borrow_mut().ui_event(plugin, UiEvent { ui: id.into(), callback: "closed".into(), args: Vec::new() });
        self.process();
    }

    fn set_window_props(ui: &ComponentInstance, plugin: &str, id: &str, props: &Value) {
        for (k, v) in props.as_object().into_iter().flatten() {
            crate::same::set_for(ui, k, to_property(ui, k, v), plugin, id);
        }
    }

    fn set_props(&self, plugin: &str, ui: &str, props: &Value) {
        if let Some((_, _, window)) = self.plugin_windows.borrow().iter().find(|(p, i, _)| p == plugin && i == ui) {
            return Self::set_window_props(window, plugin, ui, props);
        }
        let Some(r) = self.pieces.iter().find(|r| r.plugin == plugin && r.ui == ui) else {
            // Not a card or a header: one of its settings sections, if the settings window has been built
            if let Some(settings) = crate::settings::current() {
                settings.set_props(plugin, ui, props);
            }
            return;
        };
        for (k, v) in props.as_object().into_iter().flatten() {
            let name = format!("{}-{k}", r.id);
            crate::same::set_for(&self.ui, &name, to_property(&self.ui, &name, v), plugin, ui);
        }
    }

    /// Host::set_ui_image: the picture goes onto the card's or section's image property.
    fn set_image(&self, plugin: &str, ui: &str, prop: &str, picture: &Frame) {
        let Some(image) = image_of(picture) else {
            log::warn!("{plugin} gave its {ui} a {:?} picture, which can't be shown", picture.format);
            return;
        };
        if let Some((_, _, window)) = self.plugin_windows.borrow().iter().find(|(p, i, _)| p == plugin && i == ui) {
            if let Err(e) = window.set_property(prop, SValue::Image(image)) {
                log::warn!("{plugin} set {prop} on its window {ui}: {e:?}");
            }
            return;
        }
        match self.pieces.iter().find(|r| r.plugin == plugin && r.ui == ui) {
            Some(r) => {
                if let Err(e) = self.ui.set_property(&format!("{}-{prop}", r.id), SValue::Image(image)) {
                    log::warn!("{plugin} set {prop} on its {ui}: {e:?}");
                }
            }
            None => {
                if let Some(settings) = crate::settings::current() {
                    settings.set_image(plugin, ui, prop, image);
                }
            }
        }
    }

    /// Host::tell: the status bar says it for a few seconds, and a notification too when nobody may be looking at the status bar.
    fn tell(self: &Rc<Self>, text: &str) {
        self.set("said", text);
        let weak = Rc::downgrade(self);
        self.said_timer.start(slint::TimerMode::SingleShot, SAID_FOR, move || {
            if let Some(w) = weak.upgrade() {
                w.set("said", "");
            }
        });
        let in_front = self.state.borrow().window_active && window_seen(self.ui.window());
        if !in_front && !crate::full_screen::may_be_in_front() {
            if let Some(n) = self.services.as_ref().and_then(|s| s.notifier.clone()) {
                n.notify("Telescope", text, false);
            }
        }
    }

    fn apply(self: &Rc<Self>, effect: Effect) {
        match effect {
            Effect::Props { plugin, ui, props } => self.set_props(&plugin, &ui, &props),
            Effect::Image { plugin, ui, prop, picture } => self.set_image(&plugin, &ui, &prop, &picture.0),
            Effect::AddSource(source) => self.add_plugin_source(source.0),
            Effect::RemoveSource(id) => self.remove_plugin_source(&id),
            Effect::StreamSource(id) => self.stream_plugin_source(&id),
            Effect::OpenWindow { plugin, id, window } => self.open_plugin_window(&plugin, &id, &window),
            Effect::CloseWindow { plugin, id } => self.close_plugin_window(&plugin, &id),
            Effect::PictureChanged => self.picture_changed(),
            Effect::SendsChanged => self.sends_changed(),
            Effect::OpenPicture => self.open_picture_editor(),
            Effect::UseInPicture { source_id, on } => self.use_in_picture(source_id.as_deref(), on),
            Effect::Stopped(plugin) => self.plugin_stopped(&plugin),
            Effect::RefreshActions(plugin) => self.state.borrow_mut().list_actions_again(&plugin),
            Effect::SaveSoon => self.schedule_save(),
            Effect::Notify { title, body, urgent } => {
                if let Some(n) = self.services.as_ref().and_then(|s| s.notifier.clone()) {
                    n.notify(&title, &body, urgent);
                }
            }
            Effect::Tell(text) => self.tell(&text),
            Effect::Start { interactive } => {
                if !self.is_streaming() && !self.streams.flow.borrow().sessions.preparing {
                    self.with_flow(|flow, host| flow.start_all(host, interactive));
                }
            }
            Effect::StartAgain(id) => self.start_source(id, None),
            Effect::Stop(id) => self.with_flow(move |flow, host| {
                flow.stop_reason = "a shortcut, the remote or a plugin";
                flow.stop_stream(host, id.as_deref());
            }),
            Effect::StopAll => self.stop_all_streams(),
            Effect::Reconnect(id) => self.with_flow(move |flow, host| flow.reconnect_stream(host, id.as_deref())),
            Effect::UpdateOutput { change, source_id } => self.update_output(&change, source_id.as_deref()),
            Effect::MakeMain(id) => self.with_flow(|flow, host| {
                flow.make_main(host, &id);
            }),
            Effect::AddSourceClosed => self.add_source_closed(),
            Effect::PickSource(id) => {
                if id.as_deref().is_some_and(|id| self.put_added(id)) {
                    return;
                }
                let handled = Cell::new(false);
                self.with_flow(|flow, host| handled.set(flow.pick_source(host, id.as_deref())));
                if !handled.get() {
                    let prev = self.state.borrow().selected.clone();
                    self.state.borrow_mut().switch_device(prev.as_deref(), id.as_deref());
                    self.refresh_frame_steps(); // set_config has no host, so its frame step is asked for again
                }
            }
            Effect::FinishSwitch { new, start } => {
                self.state.borrow_mut().finish_switch(new.as_deref(), start);
                self.refresh_frame_steps();
            }
            Effect::FrameStep(_) => self.refresh_frame_steps(),
            Effect::HideBehind => self.hide_behind(),
            Effect::ColourBehind => self.colours_behind(),
            Effect::RedoElsewhere { plugin, camera } => self.state.borrow_mut().redo_elsewhere(&plugin, &camera),
            Effect::StepsBehind => self.take_steps_behind(),
            Effect::CameraOn { on, auto } => self.set_camera_on(on, auto),
            Effect::MicChanged => self.mic_changed(),
            Effect::SourceSelected => self.source_selected(),
            Effect::DropTyped => crate::same::count_up(&self.ui, "Answers", "camera"),
            Effect::SourcesRenamed => {
                self.sources_renamed();
                self.name_cameras();
            }
            Effect::ResolutionPending { width, height, source_id } => self.resolution_pending(width, height, source_id.as_deref()),
            Effect::SettleStream(id) => self.settle_stream(id.as_deref()),
            Effect::Schedule { plugin, token, ms } => {
                let timer = slint::Timer::default();
                let (weak, key) = (Rc::downgrade(self), (plugin.clone(), token.clone()));
                timer.start(slint::TimerMode::SingleShot, Duration::from_millis(ms), move || {
                    let Some(w) = weak.upgrade() else { return };
                    w.timers.borrow_mut().remove(&key);
                    let event = Event::TimerFired { owner: key.0.clone(), token: key.1.clone() };
                    w.state.borrow_mut().deliver_to(&key.0, &event);
                    w.process();
                });
                self.timers.borrow_mut().insert((plugin, token), timer);
            }
            Effect::CancelSchedule { plugin, token } => {
                self.timers.borrow_mut().remove(&(plugin, token));
            }
            Effect::PhoneControl { source_id, body } => self.phone_control(source_id.as_deref(), &body),
            Effect::RequestPhoneState { source_id } => self.request_phone_state(source_id.as_deref()),
            Effect::Packets(source, makers) => self.change_packets(&source, makers),
            Effect::H265Again(id) => self.h265_again(&id),
            Effect::H265Setting => self.h265_setting(),
            Effect::Quit(reason) => self.quit(&reason),
            Effect::Restart => {
                self.restart_app();
            }
            Effect::Tray(_) => self.refresh_tray_menu(),
            Effect::ToggleWindow => self.toggle_window(),
            Effect::KeepInTray(_) => {}
            Effect::OpenSettings(tab) => crate::settings::open(self, &tab),
            Effect::SwitchOnPlugin(name) => crate::settings::switch_on(self, &name),
            Effect::TouchSettings { ids, changed } => self.touch_settings(&ids, changed),
            Effect::OpenUrl(url) => self.follow_url(&url),
            Effect::CopyText(text) => self.copy_text(&text),
            Effect::PluginHues(on) => {
                let _ = self.ui.set_global_property("Theme", "own-hues", SValue::Bool(on));
                self.colour_side_windows(false);
                crate::settings::set_hues(on);
            }
            Effect::Look(look) => {
                let _ = self.ui.set_global_property("Theme", "look", SValue::Number(look.index() as f64));
                self.colour_side_windows(true);
                crate::frame::dress(&self.ui);
                crate::settings::set_look(look);
            }
            Effect::Appearance(appearance) => {
                let before = crate::appearance::current();
                let contrast = crate::appearance::contrast_of(&before);
                // Picking System asks the desktop again, since its setting may have changed since the app started
                if appearance.motion == telescope_core::host::MotionChoice::System && before.motion != telescope_core::host::MotionChoice::System {
                    crate::motion::refresh();
                }
                if appearance.contrast == telescope_core::host::ContrastChoice::System && before.contrast != appearance.contrast {
                    crate::contrast::refresh();
                }
                crate::appearance::store(appearance);
                // Only a change of contrast moves a title bar's colours: dragging the tooltip delay shouldn't touch the frames
                self.apply_appearance(contrast != crate::appearance::contrast_of(&appearance));
            }
            Effect::RestartCanvas { plugin, request, shows_command } => self.restart_canvas(&plugin, request, shows_command),
            Effect::RemoveExtras { plugin, request } => self.remove_extras(&plugin, request),
            Effect::TakeStill { plugin, request, source, options, folder } => self.take_still(&plugin, request, &source, &options, &folder),
            Effect::PickFile { plugin, request, dialog } => {
                std::thread::spawn(move || {
                    let (ok, message, data) = crate::file_dialog::ask(&dialog);
                    let _ = slint::invoke_from_event_loop(move || with_window(|w| {
                        w.state.borrow_mut().file_picked(&plugin, request, dialog.kind == telescope_core::host::FileDialogKind::Save, (ok, message, data));
                        w.process();
                    }));
                });
            }
            Effect::HandOver { source_id, route, url } => self.hand_over(&source_id, route, url),
            Effect::ShortcutMenu => {
                let on = self.state.borrow().shortcut_menu.is_some();
                let version = match self.ui.get_global_property("Shortcuts", "version") { Ok(SValue::Number(n)) => n, _ => 0.0 };
                let _ = self.ui.set_global_property("Shortcuts", "available", SValue::Bool(on));
                let _ = self.ui.set_global_property("Shortcuts", "version", SValue::Number(version + 1.0));
            }
        }
    }

    /// The desktop's contrast setting changed: Higher contrast follows it unless the person picked, and the title bars are the system's while it's on.
    pub fn system_contrast(&self, on: bool) {
        if crate::contrast::note(on) {
            self.apply_appearance(true);
        }
    }

    /// Writes what is picked into every open window, and dresses their frames again for `reframe`.
    fn apply_appearance(&self, reframe: bool) {
        let appearance = crate::appearance::current();
        let apply = |ui: &ComponentInstance| {
            crate::appearance::apply_to(ui, &appearance);
            if reframe {
                crate::frame::dress(ui);
            }
        };
        apply(&self.ui);
        self.plugin_windows.borrow().iter().for_each(|(_, _, open)| apply(open));
        if let Some(popout) = self.popout.borrow().as_ref() {
            apply(popout);
            self.colour_popout(popout);
        }
        crate::settings::set_appearance(&appearance);
    }

    /// Outlines the controls that show these settings, holds each for a moment, fades it and lets go. Every setting has its own expiry.
    /// Nothing is opened or scrolled to.
    fn touch_settings(self: &Rc<Self>, ids: &[String], changed: bool) {
        self.touches.borrow_mut().touch(ids, changed, std::time::Instant::now());
        self.run_touches();
    }

    /// Fades and clears what is due, then waits for the next one.
    fn run_touches(self: &Rc<Self>) {
        let next = self.touches.borrow_mut().tick(std::time::Instant::now());
        self.show_touches();
        let Some(wait) = next else { return self.touch_timer.stop() };
        let weak = Rc::downgrade(self);
        self.touch_timer.start(slint::TimerMode::SingleShot, wait.max(Duration::from_millis(10)), move || {
            if let Some(w) = weak.upgrade() {
                w.run_touches();
            }
        });
    }

    /// Keeps the outlines where they are instead of fading them, so a scene can draw one however long drawing takes.
    pub fn keep_touches(&self) {
        self.touch_timer.stop();
    }

    fn show_touches(&self) {
        let rows: Vec<SValue> = self.touches.borrow().items().iter().map(|i| SValue::Struct(Struct::from_iter([
            ("id".to_string(), SValue::String(i.id.as_str().into())),
            ("on".to_string(), SValue::Bool(i.on)),
            ("changed".to_string(), SValue::Bool(i.changed)),
        ]))).collect();
        let _ = self.ui.set_global_property("Touched", "items", SValue::Model(ModelRc::new(VecModel::from(rows))));
    }

    /// The thread that writes the settings is through: one that failed is tried again.
    fn save_ended(self: &Rc<Self>) {
        let ended = self.state.borrow_mut().save_ended();
        match ended {
            Some(true) => self.failed_saves.set(0),
            Some(false) => self.save_failed(),
            None => {}
        }
    }

    fn save_failed(self: &Rc<Self>) {
        self.failed_saves.set(self.failed_saves.get().saturating_add(1));
        if !self.save_timer.running() {
            self.save_on(&self.save_timer, save_wait(self.failed_saves.get()));
        }
    }

    pub fn schedule_save(self: &Rc<Self>) {
        if !self.save_by.running() {
            // Not sooner than a failed save is tried again
            self.save_on(&self.save_by, SAVED_WITHIN.max(save_wait(self.failed_saves.get())));
        }
        self.save_on(&self.save_timer, save_wait(0));
    }

    fn save_on(self: &Rc<Self>, timer: &slint::Timer, wait: Duration) {
        let weak = Rc::downgrade(self);
        timer.start(slint::TimerMode::SingleShot, wait, move || {
            if let Some(w) = weak.upgrade() {
                w.save_timer.stop();
                w.save_by.stop();
                let saved = w.state.borrow_mut().save_now();
                if !saved {
                    w.save_failed();
                }
                w.process();
            }
        });
    }

    pub fn show_banners(&self) {
        let preview = self.pieces.iter().any(|p| p.plugin == "preview" && p.ui == "card");
        let over_picture = |key: &str| preview && telescope_core::ui::PICTURE_BANNERS.contains(&key);
        let steady = crate::steady::of(&self.ui);
        let mut shown = self.state.borrow().banners.all().to_vec();
        // One that comes back while its strip still shuts is a new one
        self.banner_used.borrow_mut().take_if(|used| shown.iter().any(|b| b.key() == used) && [&self.banner_view, &self.late_banner_view].iter().any(|v| v.borrow().shuts(used)));
        // Under the pointer nothing shuts by itself, or what is below would come up to it
        let (cards, height) = (self.number("view-top"), self.number("view-height"));
        let strips = [(STRIPS_TOP, cards), (cards + height, cards + height + self.number("late-height"))];
        if let Some(on) = strips.into_iter().find(|(top, bottom)| steady.over(*top, *bottom)) {
            let used = self.banner_used();
            let stays: Vec<_> = [&self.banner_view, &self.late_banner_view].iter().flat_map(|v| v.borrow().staying(&shown)).filter(|b| Some(b.key()) != used.as_deref()).collect();
            steady.wait((!stays.is_empty()).then_some(on));
            shown.extend(stays);
        }
        let late = |key: &str| self.late_banner_view.borrow().has(key) || !self.banner_view.borrow().has(key) && steady.over(self.number("tiles-top"), cards + BANNER_ROOM);
        let late: Vec<String> = shown.iter().filter(|b| late(b.key())).map(|b| b.key().to_string()).collect();
        let place = |key: &str| if over_picture(key) { 1 } else if late.iter().any(|k| k == key) { 2 } else { 0 };
        let places = [(&self.banner_view, &self.banner_rows), (&self.picture_banner_view, &self.picture_banner_rows), (&self.late_banner_view, &self.late_banner_rows)];
        for (at, (view, rows)) in places.into_iter().enumerate() {
            let edits = view.borrow_mut().sync_where(&shown, |key| place(key) == at);
            let view = view.borrow();
            for edit in edits {
                match edit {
                    crate::banners::Edit::Insert(i) => rows.insert(i, banner_row(&view.rows()[i], self.banner_from(&view.rows()[i].key))),
                    crate::banners::Edit::Set(i) => rows.set_row_data(i, banner_row(&view.rows()[i], self.banner_from(&view.rows()[i].key))),
                }
            }
        }
    }

    /// Who a banner of an added plugin says it is from (its key carries the plugin's name); empty for the app's own banners.
    fn banner_from(&self, key: &str) -> String {
        use telescope_core::ui::{issue_owner, plugin_banner_from, plugin_label};
        let Some((owner, _)) = issue_owner(key) else { return String::new() };
        let state = self.state.borrow();
        let title = state.index(owner).map_or("", |i| state.slots[i].info.title.as_str());
        plugin_banner_from(&plugin_label(title, owner))
    }

    /// The banner whose button or X was pressed, while its strip still shuts.
    pub fn banner_used(&self) -> Option<String> {
        self.banner_used.borrow().clone()
    }

    /// A banner's strip has shut: its row goes now, unless the banner has come back since.
    fn banner_shut(&self, key: &str) {
        for (view, rows) in [(&self.banner_view, &self.banner_rows), (&self.picture_banner_view, &self.picture_banner_rows), (&self.late_banner_view, &self.late_banner_rows)] {
            let at = view.borrow_mut().remove_shut(key);
            if let Some(i) = at {
                rows.remove(i);
                // Its next one that ends unasked waits for the pointer again
                self.banner_used.borrow_mut().take_if(|used| used == key);
            }
        }
    }

    pub fn set(&self, name: &str, text: impl Into<SharedString>) {
        let text = text.into();
        if name == "status" {
            self.set_status_parts(None);
        }
        let _ = self.ui.set_property(name, SValue::String(text));
    }

    /// The status bar shows a running stream by its camera and size, not the sentence that says them.
    pub(crate) fn set_status_parts(&self, running: Option<&Running>) {
        let (camera, size) = running.map_or_else(Default::default, |r| (r.camera.clone(), r.size_text()));
        let _ = self.ui.set_property("status-camera", SValue::String(camera.into()));
        let _ = self.ui.set_property("status-size", SValue::String(size.into()));
    }

    /// _show_focus_stopped and the start button as it is while idle.
    fn show_idle(&self) {
        self.show_idle_button();
        self.set("status", tr("Not streaming"));
        self.set("status-kind", "status_dim");
        self.set("fps", "-");
        self.set("net", "-");
    }

    /// _set_start_button(streaming=False).
    pub fn show_idle_button(&self) {
        let camera_off = { let st = self.state.borrow(); st.streams.camera_off && !st.streams.covered };
        self.set("start-text", if camera_off { tr("Start mic only") } else { tr("Start streaming") });
        self.set("start-short", if camera_off { tr("Start mic only") } else { tr("Start") });
        self.set("start-tip", "");
        self.set("start-tip-detail", "");
        let _ = self.ui.set_property("streaming", SValue::Bool(false));
    }

    /// The start button while streaming: with more than one stream live it says it stops them all.
    pub fn show_streaming(&self, live: usize) {
        let many = live > 1;
        self.set("start-text", if many { tr("Stop all streams") } else { tr("Stop streaming") });
        self.set("start-short", if many { tr("Stop all") } else { tr("Stop") });
        self.set("start-tip", if many { tr("Stop all streams") } else { String::new() });
        self.set("start-tip-detail", if many { tr("This ends the stream of every camera, not only the one you see.") } else { String::new() });
        let _ = self.ui.set_property("streaming", SValue::Bool(true));
    }

    /// The event loop ended by an error or a panic. Whether it can run again: when the graphics card was lost under the windows and they are up on a new one.
    fn goes_on(self: &Rc<Self>, losses: &mut CardLosses, panicked: bool) -> After {
        // Before a frame was drawn it's a start that failed, which has its own way out
        if self.quitting.get() || !losses.drawn() {
            return After::Ends;
        }
        // The thread that found the card lost may still be about to say so
        let until = std::time::Instant::now() + Duration::from_millis(100);
        while !self.card_lost() {
            if std::time::Instant::now() > until {
                return After::Ends;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if !panicked && losses.another(std::time::Instant::now()) {
            log::warn!("The graphics card was lost, so the window is opened again on a new one");
            if crate::asleep::on_a_new_card(self) {
                return After::GoesOn;
            }
        }
        log::error!("The graphics card was lost and the window can't go on with it, so Telescope starts again without it");
        telescope_core::gpu_marker::blame();
        if self.restart_with(self.is_streaming()) { After::Restarts } else { After::Ends }
    }

    /// restart_app: the launcher starts a supervised copy again from its exit code; any other starts a new copy of itself,
    /// which waits for this one to let go.
    pub(crate) fn restart_app(&self) -> bool {
        self.restart_with(false)
    }

    /// As restart_app; `stream` has the new copy start streaming.
    fn restart_with(&self, stream: bool) -> bool {
        crate::next_start::stop();
        if telescope_core::dev_profile::supervised() {
            EXIT_CODE.store(restart_exit_code(self.is_streaming()), Ordering::SeqCst);
            self.quit("Restarting");
            return true;
        }
        let again = telescope_core::system::start_command().and_then(|mut argv| {
            argv.push("--restarted".to_string());
            if stream {
                argv.push("--autostart".to_string());
            }
            if self.state.borrow().shown == Some(false) {
                argv.push("--minimized".to_string());
            }
            (app_hooks().relaunch)(&argv)
        });
        match again {
            Ok(()) => {
                self.quit("Restarting");
                true
            }
            Err(e) => {
                log::error!("Couldn't start Telescope again: {e}");
                false
            }
        }
    }

    pub fn shut_down(self: &Rc<Self>) {
        crate::next_start::stop();
        self.state.borrow_mut().end_holds(); // the phones still hear it
        self.process();
        self.stop_streams_for_quit();
        let file = self.state.borrow().file.clone();
        if self.save_timer.running() || file.is_behind() {
            self.save_timer.stop();
            self.save_by.stop();
            file.wait_for_drive(LAST_SAVE_WAITS, &mut std::thread::sleep);
            self.state.borrow_mut().save_now();
        }
        self.state.borrow_mut().shut_down_plugins();
        self.state.borrow_mut().release_main_camera();
        let vision = self.state.borrow().vision.clone();
        if let Some(vision) = vision {
            vision.shutdown();
        }
        // As long as it takes: the program around the window ends one that's stuck
        telescope_core::config::settle_all(Duration::MAX);
    }
}

/// How long a save waits after this many failed ones in a row: a drive that's full or gone stays so for a while.
fn save_wait(failed: u32) -> Duration {
    Duration::from_millis(500 << failed.min(7)).min(Duration::from_secs(60))
}

fn open_url(url: &str) {
    telescope_core::launch::open_url(url);
}

pub use crate::tray::{closing_at, opening, quit_and_wait, raise, restart};
use crate::tray::{Stage, RUN};

/// Lets go of the window build() registered, once it's shut down (the scene renders build one after another).
pub fn forget() {
    WINDOW.with(|w| *w.borrow_mut() = None);
}

/// The window, until it's closed.
/// What only the program around the window knows; the binary hands them over before the window opens (the plain defaults
/// are for tests and tools).
pub struct AppHooks {
    /// Which Telescope this is, as the UI says it, and its commit.
    pub build: fn() -> String,
    pub commit: fn() -> &'static str,
    /// Hands memory the allocator kept after frames were freed back to the system.
    pub release_memory: fn(),
    /// The same for a pause or a window nobody sees: from a thread of its own, at most once in a few seconds, so it never holds up a frame.
    pub release_memory_soon: fn(),
    /// Whether anything streams, for the allocator. Told again and again.
    pub frames_are_coming: fn(bool),
    /// Starts argv on its own, outliving this process.
    pub relaunch: fn(&[String]) -> std::io::Result<()>,
    /// Starts the hidden run that has the windows of these cards saved in the folder (`telescope-rs save-windows FOLDER CARDS`).
    pub save_windows: fn(&std::path::Path, &str) -> std::io::Result<std::process::Child>,
}

static APP_HOOKS: OnceLock<AppHooks> = OnceLock::new();

pub fn use_app_hooks(hooks: AppHooks) {
    let _ = APP_HOOKS.set(hooks);
}

pub(crate) fn app_hooks() -> &'static AppHooks {
    APP_HOOKS.get_or_init(|| AppHooks {
        build: || telescope_core::version::version().to_string(),
        commit: || "",
        release_memory: || {},
        release_memory_soon: || {},
        frames_are_coming: |_| {},
        relaunch: |_| Err(std::io::ErrorKind::Unsupported.into()),
        save_windows: |_, _| Err(std::io::ErrorKind::Unsupported.into()),
    })
}

/// What the process should exit with once run() is back, for the dev launcher.
static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

pub fn exit_code() -> i32 {
    EXIT_CODE.load(Ordering::SeqCst)
}

fn restart_exit_code(streaming: bool) -> i32 {
    use telescope_core::dev_profile::{RESTART_EXIT, RESTART_STREAMING};
    if streaming { RESTART_STREAMING } else { RESTART_EXIT }
}

/// QApplication.platformName, for the diagnostics report.
pub(crate) fn windowing() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        "wayland"
    } else {
        "x11"
    }
}

/// The window with every built-in plugin, on file.
/// A banner's row for the window.
fn banner_row(row: &crate::banners::Row, from: String) -> SValue {
    let issue = &row.issue;
    let actions: Vec<SValue> = issue.actions.iter().map(|a| SValue::String(a.label.as_str().into())).collect();
    SValue::Struct(Struct::from_iter([
        ("key".to_string(), SValue::String(row.key.as_str().into())),
        ("title".to_string(), SValue::String(issue.title.as_str().into())),
        ("text".to_string(), SValue::String(issue.text.as_str().into())),
        ("details".to_string(), SValue::String(issue.details.as_str().into())),
        ("kind".to_string(), SValue::String(issue.kind.as_str().into())),
        ("from".to_string(), SValue::String(from.into())),
        ("actions".to_string(), SValue::Model(ModelRc::new(VecModel::from(actions)))),
        ("open".to_string(), SValue::Bool(row.open)),
        ("rev".to_string(), SValue::Number(f64::from(row.rev))),
    ]))
}

/// What becomes of a window whose event loop broke off.
enum After {
    GoesOn,
    Restarts,
    Ends,
}

/// How often the window's card was lost lately: one that keeps going isn't opened for ever.
#[derive(Default)]
struct CardLosses {
    drawn: Rc<Cell<bool>>,
    at: Vec<std::time::Instant>,
}

impl CardLosses {
    const MOST: usize = 3;
    const WITHIN: Duration = Duration::from_secs(10 * 60);

    /// Whether the start is confirmed.
    fn drawn(&self) -> bool {
        self.drawn.get()
    }

    /// Notes one more. Whether the card is still worth opening again.
    fn another(&mut self, now: std::time::Instant) -> bool {
        self.at.retain(|at| now.duration_since(*at) < Self::WITHIN);
        self.at.push(now);
        self.at.len() <= Self::MOST
    }
}

type BackendStep = Box<dyn FnOnce() -> Result<(), String>>;

thread_local! {
    /// What `build` does after compiling and before it makes the window, which is the last moment the backend can be chosen (set by `run`).
    static BEFORE_WINDOW: RefCell<Option<BackendStep>> = const { RefCell::new(None) };
}

pub fn build_app(file: ConfigFile, services: Arc<Services>, opts: Option<WindowOptions>) -> Result<Rc<Window>, String> {
    build(file, |bus| app_plugins(&services, bus), Some(services.clone()), opts)
}

fn app_plugins(services: &Services, bus: &BusSender) -> Vec<Box<dyn Plugin>> {
    let mut plugins = crate::plugins::builtins(Some(services), bus);
    plugins.extend((services.plugins)());
    crate::plugins::in_order(plugins)
}

/// Slint opens Windows' own menus, white in a dark app, unless this is set; then it draws the kit's.
pub(crate) const OWN_MENUS: &str = "SLINT_NO_MUDA";

pub fn run(services: Arc<Services>, opts: WindowOptions) -> Result<(), String> {
    #[cfg(windows)]
    std::env::set_var(OWN_MENUS, "1");
    // On Linux the card opens on a thread while the window's document compiles, and the backend is chosen just before the window is made.
    // Elsewhere both happen here, first, as they always did
    let early_card = crate::preview::begin_wgpu_backend();
    let chosen: Rc<RefCell<Option<Box<dyn crate::preview::Painter>>>> = Rc::default();
    let slot = chosen.clone();
    let step: BackendStep = Box::new(move || {
        let gpu_painter = crate::preview::finish_wgpu_backend(early_card);
        // Every card was skipped (or none opened): the processor draws the window. Slint's own default would pick a card without asking the skip list
        let software = gpu_painter.is_none() && !telescope_core::gpu_marker::skipped().is_empty();
        if software {
            crate::start_art::drawn_in_software();
            // Winit named too: SLINT_BACKEND must not hand the choice to a backend that would try a graphics card of its own
            crate::parent::selector().backend_name("winit".into()).renderer_name("software".into()).select().map_err(|e| format!("The window can't be drawn without a graphics card: {e}"))?;
            log::info!("The window is drawn by the processor, every graphics card was skipped");
        }
        // Without the graphics card's backend the default one is chosen here: Windows can then make a side window owned by the main one, and
        // the app id below can be set (it needs a backend, and without one the window on Wayland gets a generic icon)
        if gpu_painter.is_none() && !software {
            if let Err(e) = crate::parent::selector().select() {
                log::warn!("The window backend couldn't be chosen: {e}");
            }
        }
        // Wayland takes a window's icon from the desktop entry named like this, not from the window
        if let Some(id) = APP_ID.get() {
            if let Err(e) = slint::set_xdg_app_id(id.as_str()) {
                log::info!("Couldn't set the window's app id: {e}");
            }
        }
        *slot.borrow_mut() = gpu_painter;
        Ok(())
    });
    if cfg!(target_os = "linux") {
        BEFORE_WINDOW.with(|later| *later.borrow_mut() = Some(step));
    } else {
        step()?;
    }
    crate::contrast::start();
    let window = build_app(ConfigFile::default(), services.clone(), Some(opts.clone()))?;
    let gpu_painter = chosen.borrow_mut().take();
    // Without the card's painter the picture is scaled on a thread of its own, so the window never waits on a readback
    *window.painter.borrow_mut() = gpu_painter.or_else(|| Some(Box::new(crate::preview::ThreadedPainter::for_window(services.media.scaler())) as Box<dyn crate::preview::Painter>));
    let t0 = std::env::var("TELESCOPE_T0").ok().and_then(|v| v.parse::<u64>().ok());
    let timed = std::cell::Cell::new(false);
    // The start is only confirmed once pictures have gone out, and until then a failure still ends in the start-up message
    let mut losses = CardLosses::default();
    let drawn = losses.drawn.clone();
    let start_confirmed = move || {
        drawn.set(true);
        telescope_core::gpu_marker::confirmed();
        telescope_core::gpu_marker::clear();
        telescope_core::diagnostics::set_starting(false);
        // Hands back what the first frame's shader, font and picture work left free
        slint::Timer::single_shot(Duration::from_secs(2), || (app_hooks().release_memory)());
    };
    // Slint says a frame is drawn before it is presented, and a card that can't present to the window's surface fails at the present. So a few
    // frames over about a second confirm the start. One notifier does this, the first-paint timing and the end of the still opening, since a
    // window has only one.
    let mut confirm = telescope_core::gpu_marker::Confirm::default();
    let weak_ui = window.ui.as_weak();
    let started = std::time::Instant::now();
    let first = Cell::new(true);
    let pace = crate::appearance::Pace::default();
    let confirm_start = start_confirmed.clone();
    let noted = window.ui.window().set_rendering_notifier(move |state, api| {
        if !matches!(state, slint::RenderingState::AfterRendering) {
            return;
        }
        let card = match api {
            slint::GraphicsAPI::WGPU30 { device, .. } => Some(device.clone()),
            _ => None,
        };
        crate::asleep::drawn(move || crate::frame::wait_until_shown(card.as_ref(), crate::asleep::LONGEST));
        if first.replace(false) {
            crate::appearance::let_move(weak_ui.clone());
        }
        if let Some(ui) = weak_ui.upgrade() {
            pace.drawn(ui.window());
        }
        match confirm.frame(started.elapsed().as_millis() as u64) {
            telescope_core::gpu_marker::Frame::AskForAnother => {
                if let Some(t0) = t0.filter(|_| !timed.replace(true)) {
                    println!("first-paint-ms {:.1}", (telescope_core::time::monotonic_ns() - t0) as f64 / 1e6);
                }
                if let Some(ui) = weak_ui.upgrade() {
                    ui.window().request_redraw();
                }
            }
            telescope_core::gpu_marker::Frame::Confirm => confirm_start(),
            telescope_core::gpu_marker::Frame::Nothing => {}
        }
    });
    if noted.is_ok() {
        // The first picture is the settled window
        crate::motion::set(&window.ui, crate::motion::Motion::Off);
    } else {
        // A renderer without notifiers (the processor's) can't be waited for, and it doesn't use a graphics card
        crate::appearance::keep_still(&window.ui);
        start_confirmed();
    }
    // Frames wake the window; this timer checks focus, stalled pictures and visible thumbnails.
    window.start_housekeeping();
    #[cfg(target_os = "linux")]
    crate::kwin::watch();
    if opts.autostart {
        let weak = Rc::downgrade(&window);
        slint::Timer::single_shot(Duration::from_millis(100), move || {
            if let Some(w) = weak.upgrade() {
                w.toggle_stream();
            }
        });
    }
    // Settings and the pop-out are read from their files the first time they open too
    let weak = Rc::downgrade(&window);
    slint::Timer::single_shot(Duration::from_secs(3), move || {
        if let Some(w) = weak.upgrade() {
            crate::settings::save_ahead(&w);
            crate::compile::save_ahead("popout.slint", POPOUT, Vec::new(), "PreviewPopout");
        }
    });
    if let Some(secs) = opts.quit_after {
        let weak = Rc::downgrade(&window);
        slint::Timer::single_shot(Duration::from_secs(secs), move || {
            if let Some(w) = weak.upgrade() {
                w.end_event_loop();
            }
        });
    }
    if let Some(out) = opts.snapshot.clone() {
        let weak = Rc::downgrade(&window);
        window.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
        slint::Timer::single_shot(Duration::from_millis(if opts.autostart { 8000 } else { 1500 }), move || {
            if let Some(w) = weak.upgrade() {
                crate::snapshot::save(w.ui.window(), &out);
                w.end_event_loop();
            }
        });
    }
    if opts.minimized {
        window.start_hidden();
        // In the tray there is no surface to draw on, so nothing can fail yet: the marker is armed when the window first shows
        if window.has_tray() {
            telescope_core::gpu_marker::defer();
            telescope_core::diagnostics::set_starting(false);
        }
    } else {
        // A window that can't be shown ends the start with its reason, not with an empty process (show_window ignores the result)
        window.ui.show().map_err(|e| {
            telescope_core::gpu_marker::keep();
            format!("The window couldn't be shown: {e}")
        })?;
        window.show_window();
    }
    if let Some(hook) = &opts.on_shown {
        (hook.0)();
    }
    let weak = Rc::downgrade(&window);
    window.ui.window().on_close_requested(move || weak.upgrade().map_or(slint::CloseRequestResponse::HideWindow, |w| w.close_requested()));
    window.refresh_tray_menu();
    let tray_timer = slint::Timer::default();
    if services.tray.is_some() && !window.watch_tray() {
        let weak = Rc::downgrade(&window);
        tray_timer.start(slint::TimerMode::Repeated, Duration::from_millis(200), move || {
            if let Some(w) = weak.upgrade() {
                w.poll_tray();
            }
        });
    }
    if crate::tray::take_raise() {
        window.show_window();
    }
    window.process();
    // Building the cards' pages leaves freed memory behind
    (app_hooks().release_memory)();
    RUN.reached(Stage::Running);
    let (ended, restarts) = loop {
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(slint::run_event_loop_until_quit));
        if matches!(ended, Ok(Ok(()))) {
            break (Ok(()), false);
        }
        match (window.goes_on(&mut losses, ended.is_err()), ended) {
            (After::GoesOn, _) => {}
            (After::Restarts, _) => break (Ok(()), true),
            (After::Ends, Ok(ended)) => break (ended, false),
            (After::Ends, Err(panic)) => std::panic::resume_unwind(panic),
        }
    };
    drop(tray_timer);
    if restarts {
        let _ = window.ui.hide();
    } else if ended.is_ok() {
        // A normal end is no crash, also when the window never drew (it stayed in the tray)
        telescope_core::gpu_marker::clear();
        let _ = window.ui.hide();
    } else {
        telescope_core::gpu_marker::keep();
    }
    // Also after a desktop that went away under the window, which a logout can do before it asks Telescope to end
    window.shut_down();
    WINDOW.with(|w| *w.borrow_mut() = None);
    RUN.reached(Stage::Ended);
    ended.map_err(|e| e.to_string())
}

#[cfg(test)]
mod popout_tests {
    #[test]
    fn a_save_that_keeps_failing_is_tried_less_and_less_often() {
        let waits: Vec<u64> = [0, 1, 2, 6, 7, 8, u32::MAX].map(|n| super::save_wait(n).as_millis() as u64).to_vec();
        assert_eq!(waits, [500, 1000, 2000, 32000, 60000, 60000, 60000]);
    }

    #[test]
    fn a_card_that_keeps_getting_lost_is_given_up_on() {
        let (mut losses, start) = (super::CardLosses::default(), std::time::Instant::now());
        let mut at = |minutes: u64| losses.another(start + std::time::Duration::from_secs(minutes * 60));
        assert_eq!([0, 1, 2, 3].map(&mut at), [true, true, true, false]);
        assert!(at(60), "one an hour later is a new story");
    }

    #[test]
    fn a_restart_tells_the_dev_launcher_whether_to_stream_again() {
        assert_eq!((super::restart_exit_code(false), super::restart_exit_code(true)), (75, 76));
    }

    #[test]
    fn the_pop_out_compiles() {
        i_slint_backend_testing::init_no_event_loop();
        crate::compile::compile("popout.slint", super::POPOUT, Vec::new(), "PreviewPopout").unwrap();
    }

    #[test]
    fn the_app_icon_is_a_picture_a_window_can_use() {
        i_slint_backend_testing::init_no_event_loop();
        let icon = super::app_icon().expect("the icon");
        assert_eq!((icon.size().width, icon.size().height), (256, 256));
        assert!(icon.to_rgba8().is_some(), "an SVG would come back empty, and winit shows nothing for it");
    }

    #[test]
    fn popout_set_frame_and_resize_guards() {
        use slint::ComponentHandle;
        i_slint_backend_testing::init_no_event_loop();
        let p = crate::compile::compile("popout.slint", super::POPOUT, Vec::new(), "PreviewPopout").unwrap().create().unwrap();
        let size = |w, h| p.window().set_size(slint::PhysicalSize::new(w, h));
        let now = || (p.window().size().width, p.window().size().height);
        size(640, 400);
        super::fit_popout(&p, 160, 90, None);
        assert_eq!(now(), (640, 360), "by its width, the stream's shape");
        size(640, 362);
        super::fit_popout(&p, 160, 90, None);
        assert_eq!(now(), (640, 362), "off by less than 4 px stays");
        size(640, 365);
        super::fit_popout(&p, 160, 90, None);
        assert_eq!(now(), (640, 360));
        size(500, 300);
        super::fit_popout(&p, 0, 0, None);
        assert_eq!(now(), (500, 300), "no frame to take the shape of");
    }
}
