//! The window in each scene state, drawn offscreen (offscreen.rs). Each scene gets a fresh
//! settings file in a scratch folder, like translation_scenes.use_scratch_profile.

use crate::controls::Control;
use crate::window;
use serde_json::{json, Value};
use slint::ComponentHandle;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use telescope_core::config::ConfigFile;
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_core::services::Services;

/// (scene id, window width) of the main window scenes checked against the reference renders.
pub const SHELL_SCENES: &[(&str, f32)] = &[("shell-wide", 1300.0), ("shell-medium", 900.0), ("shell-narrow", 560.0)];

pub use crate::layout::{WIDTH_THREE_COL, WIDTH_TWO_COL};

/// What a scene draws: the main window, one tab of the settings window (settings_window._SIZE), or a popup on its own,
/// cut out of the window (Qt draws dialogs as windows of their own).
pub enum Page {
    Window,
    /// The main window cut off at the height asked for instead of growing to fit its columns (much quicker to draw, for the site's clips).
    WindowTop,
    Settings(String),
    /// The settings window on a tab with this typed into its search box.
    SettingsSearch { tab: String, query: String },
    /// The type name of the component that frames the popup, and of the one that opens it.
    Dialog { frame: String, owner: String },
    /// A popup the settings window opens on one of its tabs, by running a plugin's settings callback (plugin, section,
    /// callback), cut out like Dialog. `then`: more of the section's callbacks to run after it, with their arguments.
    SettingsDialog { tab: String, call: (String, String, String), then: Vec<(String, Vec<Value>)>, frame: String },
    /// The settings window on a tab after pressing the controls with these accessible labels, one after the other, and with the tooltip of
    /// `hover` up ("" for none).
    SettingsPress { tab: String, press: Vec<String>, hover: String },
    /// A control's right-click menu: the first control with this accessible label that isn't plain text, right-clicked in the
    /// middle, and this much (width, height) of the window from there.
    ControlMenu { label: String, size: (f32, f32) },
    /// A picker's list open: the first combo box or button with this accessible label opened as a click does, and this much (width, height) of the
    /// window from its top left.
    Picker { label: String, size: (f32, f32) },
    /// A control's tooltip: the first control with this accessible label that isn't plain text, hovered in the middle until its tip is up,
    /// and this much (width, height) of the window from `from` (a little above and left of the control, in px) .
    ControlTip { label: String, from: (f32, f32), size: (f32, f32) },
    /// A long list in the main window, or on a settings tab, at the size asked for: the controls pressed (or right-clicked) to open it, and
    /// what the name of its last entry has in it, which `--check` goes to. `few`: the same with one entry, for `--check` to compare how long it takes to open.
    List { tab: Option<String>, open: Vec<(String, bool)>, end: String, few: Option<Box<dyn Fn() -> Setup>> },
    /// One plugin's card alone, the setup's width wide (CARD_WIDTH usually) with CARD_MARGIN around it, as translation_scenes_audio.show_card and
    /// the other card scenes draw a card's panel in a widget of its own.
    Card { plugin: String },
}

thread_local! {
    static EVERY_OPTIONAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While a scene's window is built: the translation scenes' main_window registers every plugin, optional ones as well, where
/// Telescope starts only the optional ones switched on.
pub fn every_optional() -> bool {
    EVERY_OPTIONAL.with(|e| e.get())
}

/// The card scenes' widget: 480 px wide, the card inside it 16 px in from every edge.
pub const CARD_WIDTH: f32 = 480.0;
pub const CARD_MARGIN: f32 = 16.0;

/// Builds a scene's plugins in place of the built-ins.
pub type PluginList = fn(&telescope_core::BusSender) -> Vec<Box<dyn Plugin>>;
/// What a scene does to its window once it's settled.
pub type AfterBuilt = Box<dyn FnOnce(&std::rc::Rc<window::Window>)>;

/// How to put the window in a scene's state.
pub struct Setup {
    /// What the plugins run on (a stand-in link answering what the scene needs); None for the built-ins alone.
    pub services: Option<Arc<Services>>,
    /// telescope_config.json as the window finds it.
    pub config: Value,
    /// Window width, and the height it starts at before growing to fit its columns (text_fit._grow_to_content).
    pub width: f32,
    pub height: f32,
    pub page: Page,
    /// Builds the plugins in place of the built-ins and the services' ones.
    pub plugins: Option<PluginList>,
    /// Called once the window has settled, to do what the Python scene does after building it.
    pub then: Option<AfterBuilt>,
    /// Start every optional plugin, as translation_scenes.main_window registers them all; false for a scene built through
    /// load_plugins (loaded_window), where only the ones switched on start.
    pub every_optional: bool,
}

impl Setup {
    /// The main window at width with this config.
    pub fn window(services: Option<Arc<Services>>, config: Value, width: f32, height: f32) -> Setup {
        Setup { services, config, width, height, page: Page::Window, plugins: None, then: None, every_optional: true }
    }
}

/// One of the scenes: its id and how to build it.
pub struct Scene {
    pub id: String,
    pub build: Box<dyn Fn() -> Setup>,
}

impl Scene {
    pub fn new(id: impl Into<String>, build: impl Fn() -> Setup + 'static) -> Scene {
        Scene { id: id.into(), build: Box::new(build) }
    }
}

/// translation_scenes.main_window's settings: Pixel 8 paired and picked (phone=false: nothing paired).
pub fn main_window_config(phone: bool) -> Value {
    let phones = if phone {
        json!([{"id": "phone-1", "name": "Pixel 8", "token": "token", "ips": [], "active_ip": null}])
    } else {
        json!([])
    };
    let connection = if phone { json!({"selected_phone": "phone-1", "phones": phones}) } else { json!({"phones": phones}) };
    json!({"version": 3, "plugin_configs": {"connection": connection}})
}

/// Builds scenes and writes out/<scale>x/<id>.png for each scale; (pictures written, "<scale>x
/// <id>: why" for the ones that failed).
pub fn render(scenes: &[Scene], scales: &[f32], out: &Path) -> Result<(usize, Vec<String>), String> {
    render_with(scenes, scales, out, false)
}

/// render(), and with `controls` an <id>.json next to each picture that says where its controls are (controls.rs).
pub fn render_with(scenes: &[Scene], scales: &[f32], out: &Path, controls: bool) -> Result<(usize, Vec<String>), String> {
    if !crate::offscreen::install() {
        return Err("a window system was already set up".into());
    }
    let (mut written, mut failed) = (0, Vec::new());
    for &scale in scales {
        let folder = out.join(format!("{scale}x"));
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        for (n, scene) in scenes.iter().enumerate() {
            match render_one(scene, scale) {
                Ok((cut, found)) => match cut.picture.save_png(&folder.join(format!("{}.png", scene.id)))
                    .and_then(|()| if controls { save_controls(&cut, &found, scale, &folder.join(format!("{}.json", scene.id))) } else { Ok(()) }) {
                    Ok(()) => written += 1,
                    Err(e) => failed.push(format!("{scale}x {}: {e}", scene.id)),
                },
                Err(e) => failed.push(format!("{scale}x {}: {e}", scene.id)),
            }
            eprint!("\r{scale}x: {} of {}", n + 1, scenes.len());
        }
        eprintln!();
    }
    Ok((written, failed))
}

/// The controls in a picture, from its own top left in logical pixels.
fn save_controls(cut: &Cut, found: &[Control], scale: f32, path: &Path) -> Result<(), String> {
    let (left, top) = (cut.left as f32 / scale, cut.top as f32 / scale);
    let (width, height) = (cut.picture.width as f32 / scale, cut.picture.height as f32 / scale);
    let moved: Vec<Value> = found.iter().map(|c| Control { x: c.x - left, y: c.y - top, ..c.clone() })
        .filter(|c| (0.0..width).contains(&(c.x + c.width / 2.0)) && (0.0..height).contains(&(c.y + c.height / 2.0)))
        .map(|c| c.json()).collect();
    let all = json!({"language": telescope_core::i18n::language(), "scale": scale, "size": [width, height], "controls": moved});
    std::fs::write(path, serde_json::to_vec_pretty(&all).unwrap_or_default()).map_err(|e| format!("{}: {e}", path.display()))
}

/// A scene's window once it has settled in its state, what of it to draw, and the size asked for.
pub(crate) fn built(scene: &Scene) -> Result<(std::rc::Rc<window::Window>, Page, (f32, f32)), String> {
    let setup = (scene.build)();
    let dir = telescope_core::testing::scratch_dir(&format!("scene-{}", scene.id));
    let path = dir.join(telescope_core::config::CONFIG_FILENAME);
    std::fs::write(&path, serde_json::to_vec_pretty(&setup.config).unwrap_or_default()).map_err(|e| e.to_string())?;
    let services = setup.services.clone();
    let own = setup.plugins;
    EVERY_OPTIONAL.with(|e| e.set(setup.every_optional));
    let w = window::build(ConfigFile::at(path), |bus| {
        if let Some(own) = own {
            return own(bus);
        }
        let mut plugins = crate::plugins::builtins(services.as_deref(), bus);
        if let Some(s) = &services {
            plugins.extend((s.plugins)());
        }
        crate::plugins::in_order(plugins)
    }, setup.services, None);
    EVERY_OPTIONAL.with(|e| e.set(false));
    let w = w?;
    // SCENES_LOOK=classic (or oled, or light) draws every scene in that look; SCENES_CLASSIC=1 is the old way to say classic
    let named = std::env::var("SCENES_LOOK").ok().and_then(|n| telescope_core::host::Look::from_name(&n));
    if let Some(look) = named.or_else(|| std::env::var_os("SCENES_CLASSIC").map(|_| telescope_core::host::Look::Classic)) {
        let _ = w.ui.set_global_property("Theme", "look", slint_interpreter::Value::Number(look.index() as f64));
        crate::settings::set_look(look);
    }
    // SCENES_TEXT=large draws every scene at the largest text and the loosest density
    if std::env::var("SCENES_TEXT").is_ok_and(|t| t == "large") {
        let large = telescope_core::host::Appearance { text: telescope_core::host::TextSize::Large, density: telescope_core::host::Density::Comfortable, ..Default::default() };
        crate::appearance::apply_to(&w.ui, &large);
    }
    settle(&w);
    if let Some(then) = setup.then {
        then(&w);
        settle(&w);
    }
    Ok((w, setup.page, (setup.width, setup.height)))
}

thread_local! {
    /// With `scenes --check`: what walk.rs found wrong in each window, and how many times Tab stops in it.
    static WALKS: std::cell::RefCell<Option<Vec<crate::walk::Walk>>> = const { std::cell::RefCell::new(None) };
}

/// Goes through every scene's window from the keyboard and as a screen reader hears it. Each scene's id with what is wrong in it and what Tab stops at.
pub fn check(scenes: &[Scene]) -> Result<Vec<(String, crate::walk::Walk)>, String> {
    if !crate::offscreen::install() {
        return Err("a window system was already set up".into());
    }
    crate::offscreen::only_lay_out();
    let mut found = Vec::new();
    for scene in scenes {
        WALKS.with(|w| *w.borrow_mut() = Some(Vec::new()));
        let drawn = render_one(scene, 1.0);
        let walk = WALKS.with(|w| w.borrow_mut().take()).and_then(|mut w| w.pop()).ok_or_else(|| format!("{}: {}", scene.id, drawn.err().unwrap_or_default()))?;
        found.push((scene.id.clone(), walk));
    }
    Ok(found)
}

/// Opens what a card's property opens: that is a changed handler, which runs as the window draws.
pub fn open_popups(w: &std::rc::Rc<crate::window::Window>, width: f32, height: f32) {
    for _ in 0..2 {
        crate::offscreen::draw(w.ui.window(), width, height, 1.0);
        settle(w);
        crate::offscreen::skip(Duration::from_millis(400));
    }
}

/// What putting a scene's window away and building it again did to it.
pub enum Hidden {
    /// The same picture and the same controls.
    Same,
    /// The window isn't put away in this state, with why.
    Stays(String),
    /// What isn't as it was; both pictures are in the folder.
    Changed(Vec<String>),
}

/// Puts each scene's main window away as the tray does, builds it again and compares it with how it was.
pub fn check_hidden(scenes: &[Scene], out: &Path) -> Result<Vec<(String, Result<Hidden, String>)>, String> {
    if !crate::offscreen::install() {
        return Err("a window system was already set up".into());
    }
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    Ok(scenes.iter().map(|scene| (scene.id.clone(), hide_one(scene, out))).collect())
}

const LOW: f32 = 520.0;

fn hide_one(scene: &Scene, out: &Path) -> Result<Hidden, String> {
    let (w, page, (width, height)) = built(scene)?;
    // What is still opening gets there before the first picture
    grown(&w, width, height, 1.0);
    (0..4).for_each(|_| crate::offscreen::skip(Duration::from_millis(250)));
    hold_still(&w);
    if let Page::Card { plugin } = &page {
        w.only_card(plugin);
    }
    // A whole window is looked at too low for its cards, with each column scrolled some way down
    let low = matches!(page, Page::Window);
    if low {
        crate::offscreen::draw(w.ui.window(), width, LOW, 1.0);
        for column in 0..6 {
            let position = slint::LogicalPosition::new(width * (column as f32 + 0.5) / 6.0, LOW * 0.6);
            w.ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -170.0 });
        }
        w.ui.window().dispatch_event(slint::platform::WindowEvent::PointerExited);
    }
    let look = || {
        settle(&w);
        let picture = if low { crate::offscreen::draw(w.ui.window(), width, LOW, 1.0) } else { grown(&w, width, height, 1.0) }.ok_or("nothing drawn")?;
        Ok::<_, String>((picture, crate::controls::of(w.ui.window())))
    };
    look()?;
    let (before, controls) = look()?;
    let found = match crate::asleep::there_and_back(&w) {
        Err(why) => Hidden::Stays(why),
        Ok(()) => {
            let (after, now) = look()?;
            let mut changed = Vec::new();
            if (before.width, before.height) != (after.width, after.height) {
                changed.push(format!("{} x {} became {} x {}", before.width, before.height, after.width, after.height));
            } else {
                let other = before.rgba.as_chunks::<4>().0.iter().zip(after.rgba.as_chunks::<4>().0).filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 2)).count();
                changed.extend((other > 0).then(|| format!("{other} pixels")));
            }
            let say = |c: &Control| format!("{} {:?} {:?} at {:.0} {:.0}", c.role, c.text, c.value, c.x, c.y);
            changed.extend(controls.iter().filter(|c| !now.contains(c)).map(|c| format!("gone: {}", say(c))));
            changed.extend(now.iter().filter(|c| !controls.contains(c)).map(|c| format!("new: {}", say(c))));
            if changed.is_empty() {
                Hidden::Same
            } else {
                before.save_png(&out.join(format!("{}-before.png", scene.id)))?;
                after.save_png(&out.join(format!("{}-after.png", scene.id)))?;
                Hidden::Changed(changed)
            }
        }
    };
    w.shut_down();
    window::forget();
    Ok(found)
}

/// The controls of a scene's window, which is walked through too when that was asked for.
fn looked_at(ui: &slint_interpreter::ComponentInstance) -> Vec<Control> {
    // Nobody asks where they are when the window is walked through, which only needs it laid out
    let controls = if WALKS.with(|w| w.borrow().is_some()) {
        crate::controls::lay_out(ui.window());
        Vec::new()
    } else {
        crate::controls::of(ui.window())
    };
    WALKS.with(|w| if let Some(walks) = w.borrow_mut().as_mut() {
        // What is still opening gets there first and nothing moves after that, so a quick computer and a slow one find the same
        (0..4).for_each(|_| crate::offscreen::skip(Duration::from_millis(250)));
        let _still = crate::offscreen::freeze_clock();
        walks.push(crate::walk::walk(ui));
    });
    controls
}

/// What a scene is drawn as, and where its top left is in the window it was cut out of, in pixels.
struct Cut {
    picture: crate::offscreen::Picture,
    left: u32,
    top: u32,
}

impl From<crate::offscreen::Picture> for Cut {
    fn from(picture: crate::offscreen::Picture) -> Self {
        Self { picture, left: 0, top: 0 }
    }
}

fn render_one(scene: &Scene, scale: f32) -> Result<(Cut, Vec<Control>), String> {
    let (w, page, (width, height)) = built(scene)?;
    // The controls of a window other than the main one, read before it closes
    let mut elsewhere = None;
    let mut opened = Duration::ZERO;
    let picture = match &page {
        Page::Window => grown(&w, width, height, scale).map(Cut::from),
        Page::WindowTop => crate::offscreen::draw(w.ui.window(), width, height, scale).map(Cut::from),
        Page::Card { plugin } => {
            if !w.only_card(plugin) {
                return Err(format!("{plugin} has no card"));
            }
            settle(&w);
            // One column at this width; the column keeps room for its scrollbar, so widen the window by what the card lacks
            grown(&w, width, height, scale).ok_or("nothing drawn")?;
            let lack = w.card_rect(plugin).map_or(0.0, |(_, _, cw, _)| width - 2.0 * CARD_MARGIN - cw);
            grown(&w, width + lack, height, scale).and_then(|p| {
                let (x, y, cw, ch) = w.card_rect(plugin)?;
                let m = CARD_MARGIN;
                crop(&p, (x - m) * scale, (y - m) * scale, (cw + 2.0 * m) * scale, (ch + 2.0 * m) * scale)
            })
        }
        Page::Dialog { frame, owner } => grown(&w, width, height, scale).and_then(|p| {
            if owner == "ConnectionCard" || owner == "PhonePicker" { cut_out_centred(&w.ui, &p, frame, scale) } else { cut_out(&w.ui, &p, frame, scale) }
        }),
        Page::ControlMenu { label, size } => {
            use slint::platform::{PointerEventButton, WindowEvent};
            let shown = grown(&w, width, height, scale).ok_or("nothing drawn")?;
            let control = control_called(&w.ui, label)?;
            let (at, middle) = (control.absolute_position(), control.size());
            let position = slint::LogicalPosition::new(at.x + middle.width / 2.0, at.y + middle.height / 2.0);
            let button = PointerEventButton::Right;
            w.ui.window().dispatch_event(WindowEvent::PointerMoved { position });
            w.ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
            w.ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
            settle(&w);
            if i_slint_core::window::WindowInner::from_pub(w.ui.window()).active_popups().is_empty() {
                return Err(format!("{label} opened no menu"));
            }
            crate::offscreen::draw(w.ui.window(), width, shown.height as f32 / scale, scale)
                .and_then(|p| crop(&p, position.x * scale, position.y * scale, size.0 * scale, size.1 * scale))
        }
        Page::Picker { label, size } => {
            use i_slint_backend_testing::{AccessibleRole, ElementHandle};
            let shown = grown(&w, width, height, scale).ok_or("nothing drawn")?;
            let control = ElementHandle::find_by_accessible_label(&w.ui, &telescope_core::i18n::tr(label)).find(|e| matches!(e.accessible_role(), Some(AccessibleRole::Combobox | AccessibleRole::Button)))
                .ok_or_else(|| format!("no picker called {label}"))?;
            control.invoke_accessible_default_action();
            crate::offscreen::skip(Duration::from_millis(400));
            settle(&w);
            crate::offscreen::draw(w.ui.window(), width, shown.height as f32 / scale, scale)
                .and_then(|p| crop(&p, 0.0, 0.0, size.0 * scale, size.1 * scale))
        }
        Page::ControlTip { label, from, size } => {
            use slint::platform::WindowEvent;
            let shown = grown(&w, width, height, scale).ok_or("nothing drawn")?;
            let control = control_called(&w.ui, label)?;
            let (at, middle) = (control.absolute_position(), control.size());
            let position = slint::LogicalPosition::new(at.x + middle.width / 2.0, at.y + middle.height / 2.0);
            w.ui.window().dispatch_event(WindowEvent::PointerMoved { position });
            crate::offscreen::skip(Duration::from_millis(700));
            settle(&w);
            crate::offscreen::draw(w.ui.window(), width, shown.height as f32 / scale, scale)
                .and_then(|p| crop(&p, (at.x - from.0) * scale, (at.y - from.1) * scale, size.0 * scale, size.1 * scale))
        }
        Page::SettingsDialog { tab, call, then, frame } => {
            // Opened as the window opens it, so what plugins say to their sections reaches it
            crate::settings::open(&w, tab);
            let settings = crate::settings::current().ok_or("no settings window")?;
            settings.call(&call.0, &call.1, &call.2);
            for (callback, args) in then {
                let args: Vec<_> = args.iter().map(crate::slint_source::from_json).collect();
                settings.call_with(&call.0, &call.1, callback, &args);
            }
            settle(&w);
            // The popup opens from a changed handler, which runs as the window draws
            crate::offscreen::draw(settings.ui.window(), width, height, scale);
            let picture = crate::offscreen::draw(settings.ui.window(), width, height, scale)
                .and_then(|p| if frame.is_empty() { Some(p.into()) } else { cut_out(&settings.ui, &p, frame, scale) });
            elsewhere = Some(looked_at(&settings.ui));
            crate::settings::forget();
            picture
        }
        Page::SettingsPress { tab, press, hover } => {
            use i_slint_backend_testing::{AccessibleRole, ElementHandle};
            crate::settings::open(&w, tab);
            let settings = crate::settings::current().ok_or("no settings window")?;
            settle(&w);
            crate::offscreen::draw(settings.ui.window(), width, height, scale);
            let control = |label: &str| ElementHandle::find_by_accessible_label(&settings.ui, &said(label)).find(|e| e.accessible_role() != Some(AccessibleRole::Text))
                .ok_or_else(|| format!("no control called {label}"));
            for label in press {
                control(label)?.invoke_accessible_default_action();
                // What it opens may wait for a menu to go, and is drawn once before it settles
                for _ in 0..3 {
                    crate::offscreen::skip(Duration::from_millis(200));
                    settle(&w);
                    crate::offscreen::draw(settings.ui.window(), width, height, scale);
                }
            }
            if !hover.is_empty() {
                // In the popup that lies on top, if one is open
                let hover = said(hover);
                let at = crate::controls::of(settings.ui.window()).into_iter().rev().filter(|c| c.role != "text" && c.text == hover).max_by_key(|c| c.layer)
                    .ok_or_else(|| format!("no control called {hover}"))?;
                let position = slint::LogicalPosition::new(at.x + at.width / 2.0, at.y + at.height / 2.0);
                settings.ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
                crate::offscreen::skip(Duration::from_millis(700));
                settle(&w);
            }
            let picture = crate::offscreen::draw(settings.ui.window(), width, height, scale).map(Cut::from);
            elsewhere = Some(looked_at(&settings.ui));
            crate::settings::forget();
            picture
        }
        Page::SettingsSearch { tab, query } => {
            crate::settings::open(&w, tab);
            let settings = crate::settings::current().ok_or("no settings window")?;
            let typed = crate::slint_source::from_json(&json!(query));
            let _ = settings.ui.set_property("query", typed.clone());
            let _ = settings.ui.invoke("query-changed", &[typed]);
            settle(&w);
            let picture = crate::offscreen::draw(settings.ui.window(), width, height, scale).map(Cut::from);
            elsewhere = Some(looked_at(&settings.ui));
            crate::settings::forget();
            picture
        }
        Page::List { tab, open, end, .. } => {
            let (ui, took) = open_list(&w, tab.as_deref(), open, end, (width, height, scale))?;
            opened = took;
            let picture = crate::offscreen::draw(ui.window(), width, height, scale).map(Cut::from);
            // Before the walk, whose Tab closes a menu
            let troubles = if WALKS.with(|w| w.borrow().is_some()) { crate::walk::reach(&ui, end) } else { Vec::new() };
            elsewhere = Some(looked_at(&ui));
            WALKS.with(|walks| if let Some(walk) = walks.borrow_mut().as_mut().and_then(|w| w.last_mut()) {
                walk.troubles.extend(troubles);
            });
            crate::settings::forget();
            picture
        }
        Page::Settings(tab) => {
            // Opened as the window opens it, so its sections hear "shown" and look at the system
            crate::settings::open(&w, tab);
            let settings = crate::settings::current().ok_or("no settings window")?;
            settle(&w);
            let picture = crate::offscreen::draw(settings.ui.window(), width, height, scale).map(Cut::from);
            elsewhere = Some(looked_at(&settings.ui));
            crate::settings::forget();
            picture
        }
    };
    let controls = elsewhere.unwrap_or_else(|| looked_at(&w.ui));
    w.shut_down();
    window::forget();
    if let (Page::List { few: Some(few), .. }, true) = (page, WALKS.with(|w| w.borrow().is_some())) {
        too_slow(scene, &Scene { id: "few".into(), build: few }, opened)?;
    }
    picture.map(|p| (p, controls)).ok_or_else(|| "nothing drawn".into())
}

/// Lets the window work until something with this in its name is in it, however slow the computer is. Gives up after a minute, and what comes next says what is missing.
fn wait_for(w: &std::rc::Rc<window::Window>, ui: &slint_interpreter::ComponentInstance, name: &str) {
    let start = Instant::now();
    settle(w);
    while !crate::walk::has(ui, name) && start.elapsed() < Duration::from_secs(60) {
        settle(w);
    }
}

/// Opens a Page::List whose last entry has `end` in its name, and says how long that took without the waiting in between.
fn open_list(w: &std::rc::Rc<window::Window>, tab: Option<&str>, open: &[(String, bool)], end: &str, (width, height, scale): (f32, f32, f32)) -> Result<(slint_interpreter::ComponentInstance, Duration), String> {
    let mut took = Duration::ZERO;
    let mut timed = |step: &mut dyn FnMut() -> Result<(), String>| {
        let start = Instant::now();
        let done = step();
        took += start.elapsed();
        done
    };
    if let (Some(tab), true) = (tab, crate::settings::current().is_none()) {
        // The first time it may be compiled, which has nothing to do with the list
        crate::settings::open(w, tab);
        crate::settings::forget();
        timed(&mut || {
            crate::settings::open(w, tab);
            Ok(())
        })?;
    }
    let ui = match tab {
        Some(_) => crate::settings::current().ok_or("no settings window")?.ui.clone_strong(),
        None => w.ui.clone_strong(),
    };
    settle(w);
    // Reading the controls lays everything out, drawn or not
    let mut show = || {
        crate::offscreen::draw(ui.window(), width, height, scale);
        crate::controls::of(ui.window());
        Ok(())
    };
    timed(&mut show)?;
    for (i, (label, right)) in open.iter().enumerate() {
        wait_for(w, &ui, &said(label));
        timed(&mut || press_named(&ui, label, *right))?;
        wait_for(w, &ui, &open.get(i + 1).map_or(end.to_string(), |(next, _)| said(next)));
        timed(&mut show)?;
        crate::offscreen::skip(Duration::from_millis(400));
    }
    Ok((ui, took))
}

/// How many times longer a long list may take to open than the same list with one entry. They take up to about 3 times as long.
const LONGEST: u32 = 12;

/// Notes it when a list took far longer to open than the same one with one entry, on the same computer a moment later. Both are timed
/// again before that, since the computer may have been busy with something else during the first.
fn too_slow(scene: &Scene, few: &Scene, opened: Duration) -> Result<(), String> {
    if opened <= time_to_open(few)? * LONGEST {
        return Ok(());
    }
    let (opened, one) = (time_to_open(scene)?, time_to_open(few)?);
    if opened > one * LONGEST {
        WALKS.with(|walks| if let Some(walk) = walks.borrow_mut().as_mut().and_then(|w| w.last_mut()) {
            walk.troubles.push(format!("it takes {opened:.0?} to open, and {one:.0?} with one entry"));
        });
    }
    Ok(())
}

/// How long a scene's Page::List takes to open, in a window of its own.
fn time_to_open(scene: &Scene) -> Result<Duration, String> {
    let (w, page, (width, height)) = built(scene)?;
    let Page::List { tab, open, end, .. } = &page else { return Err(format!("{} isn't a list", scene.id)) };
    let (_ui, took) = open_list(&w, tab.as_deref(), open, end, (width, height, 1.0))?;
    crate::settings::forget();
    w.shut_down();
    window::forget();
    Ok(took)
}

/// Takes the pointer out of the window.
pub fn point_away(ui: &slint_interpreter::ComponentInstance) {
    ui.window().dispatch_event(slint::platform::WindowEvent::PointerExited);
}

/// Presses the control with this name in the window or the popup open over it, as a click does, or right-clicks it.
pub fn press_named(ui: &slint_interpreter::ComponentInstance, label: &str, right: bool) -> Result<(), String> {
    use slint::platform::{PointerEventButton, WindowEvent};
    let label = said(label);
    // The first with that name, in the popup if one is open
    let look = || crate::controls::of(ui.window()).into_iter().rev().filter(|c| c.role != "text" && c.text == label).max_by_key(|c| c.layer);
    // At the end of a long menu it takes the wheel first
    let found = look().or_else(|| crate::walk::wheel_to(ui, &label).then(look).flatten());
    let control = found.ok_or_else(|| format!("no control called {label}"))?;
    let position = slint::LogicalPosition::new(control.x + control.width / 2.0, control.y + control.height / 2.0);
    let button = if right { PointerEventButton::Right } else { PointerEventButton::Left };
    for event in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
        ui.window().dispatch_event(event);
    }
    Ok(())
}

/// The window as it is a moment into a stream (for the site's clips): the start button says Stop, the status bar says Live with a frame rate and throughput.
pub fn show_live(w: &std::rc::Rc<window::Window>, fps: &str, net: &str) {
    w.show_streaming(1);
    w.set("status", telescope_core::i18n::tr("Live"));
    w.set("status-kind", "status_ok");
    w.set("fps", fps);
    w.set("net", net);
}

/// The cards and the active cards as they are while several cameras stream, with this one shown.
pub fn show_several_cameras(w: &std::rc::Rc<window::Window>, shown: &str) {
    let _ = w.ui.set_property("several-cameras", slint_interpreter::Value::Bool(true));
    w.set("on-camera", shown);
}

/// A right click on the button with the count of active cards, or the pointer on the menu that opened over it.
pub fn on_active_cards(w: &std::rc::Rc<window::Window>, right_click: bool, size: (f32, f32)) {
    // Drawn at its size once, for everything to be in its place
    let _ = crate::offscreen::draw(w.ui.window(), size.0, size.1, 1.0);
    use slint::platform::{PointerEventButton, WindowEvent};
    let Ok(slint_interpreter::Value::String(count)) = w.ui.get_property("on-count") else { return };
    let Some(button) = crate::controls::of(w.ui.window()).into_iter().rfind(|c| c.text == count.as_str()) else { return };
    let position = slint::LogicalPosition::new(button.x + 30.0, button.y + if right_click { 10.0 } else { -25.0 });
    w.ui.window().dispatch_event(WindowEvent::PointerMoved { position });
    if right_click {
        w.ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Right });
        w.ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Right });
    }
}

/// Turns the window's motion off, so a picture is never caught mid-spring and the same settings always draw the same pixels.
pub fn hold_still(w: &std::rc::Rc<window::Window>) {
    let _ = w.ui.set_global_property("Motion", "off", slint_interpreter::Value::Bool(true));
}

/// Lets what plugins started on their threads come back: runs the event loop's jobs until none came for a while.
pub(crate) fn settle(w: &std::rc::Rc<window::Window>) {
    const A_WHILE: Duration = Duration::from_millis(150);
    // Where threads can be seen at rest, only one that looks again every few milliseconds needs any longer
    const AT_REST: Duration = Duration::from_millis(25);
    let start = Instant::now();
    let (mut quiet, mut rest) = (start, start);
    while start.elapsed() < Duration::from_secs(3) && quiet.elapsed() < A_WHILE && rest.elapsed() < AT_REST {
        if crate::offscreen::pump() {
            quiet = Instant::now();
            rest = quiet;
        } else if crate::offscreen::all_asleep(AT_REST) {
            w.process();
            // Nothing comes any more, unless that started something
            if !crate::offscreen::pump() && crate::offscreen::all_asleep(AT_REST) {
                break;
            }
        } else if crate::offscreen::others_at_work() != Some(false) {
            rest = Instant::now();
        }
        w.process();
        std::thread::sleep(Duration::from_millis(3));
    }
    // What moves on by the clock gets as far either way
    crate::offscreen::skip(A_WHILE.saturating_sub(quiet.elapsed()));
    w.process();
}

/// Renders the reference scenes into out/<scale>x; how many it wrote.
pub fn render_all(out: &Path, scale: f32) -> Result<usize, String> {
    let mut scenes: Vec<Scene> = SHELL_SCENES.iter()
        .map(|&(id, width)| Scene::new(id, move || Setup::window(None, json!({}), width, 900.0)))
        .collect();
    scenes.push(Scene::new("shell-settings-plugins", || Setup {
        page: Page::Settings("plugins".into()),
        plugins: Some(stand_ins),
        ..Setup::window(None, json!({}), 940.0, 680.0)
    }));
    let (n, failed) = render(&scenes, &[scale], out)?;
    match failed.first() {
        Some(e) => Err(e.clone()),
        None => Ok(n),
    }
}

/// The Python app's built-in plugins as they describe themselves (data/builtins.json), standing in for the ones
/// not ported yet; the ported ones are the real thing.
pub fn stand_ins(bus: &telescope_core::BusSender) -> Vec<Box<dyn Plugin>> {
    let infos: Vec<PluginInfo> = serde_json::from_str(include_str!("../data/builtins.json")).unwrap_or_default();
    let mut real = crate::plugins::builtins(None, bus);
    infos.into_iter().map(|info| {
        match real.iter().position(|p| p.info().name == info.name) {
            Some(i) => real.remove(i),
            None => Box::new(StandIn(info)) as Box<dyn Plugin>,
        }
    }).collect()
}

struct StandIn(PluginInfo);

impl Plugin for StandIn {
    fn info(&self) -> PluginInfo {
        self.0.clone()
    }
}

/// The part of picture the last open element of type frame covers, in a dialog centred on the window (WindowBox).
fn cut_out_centred(ui: &slint_interpreter::ComponentInstance, picture: &crate::offscreen::Picture, frame: &str, scale: f32) -> Option<Cut> {
    use i_slint_backend_testing::ElementHandle;
    let found = ElementHandle::find_by_element_type_name(ui, frame).last()?;
    let size = found.size();
    let side = |name: &str| match ui.get_global_property("WindowBox", name) { Ok(slint_interpreter::Value::Number(n)) => n as f32, _ => 0.0 };
    let (x, y) = (((side("width") - size.width) / 2.0).max(8.0), ((side("height") - size.height) / 2.0).max(8.0));
    crop(picture, x * scale, y * scale, size.width * scale, size.height * scale)
}

/// The part of picture the last open element of type frame covers, in a popup that covers the window.
fn cut_out(ui: &slint_interpreter::ComponentInstance, picture: &crate::offscreen::Picture, frame: &str, scale: f32) -> Option<Cut> {
    use i_slint_backend_testing::ElementHandle;
    let found = ElementHandle::find_by_element_type_name(ui, frame).last()?;
    let (pos, size) = (found.absolute_position(), found.size());
    crop(picture, pos.x * scale, pos.y * scale, size.width * scale, size.height * scale)
}

/// The control with this name, not the text or the search's mark that carries the same one.
fn control_called(ui: &slint_interpreter::ComponentInstance, label: &str) -> Result<i_slint_backend_testing::ElementHandle, String> {
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    ElementHandle::find_by_accessible_label(ui, &said(label)).find(|e| !matches!(e.accessible_role(), None | Some(AccessibleRole::None | AccessibleRole::Text)))
        .ok_or_else(|| format!("no control called {label}"))
}

/// The part of picture in this rectangle, in its pixels (clamped to the picture).
fn crop(picture: &crate::offscreen::Picture, x: f32, y: f32, w: f32, h: f32) -> Option<Cut> {
    let px = |v: f32| v.round().max(0.0) as u32;
    let (x, y) = (px(x).min(picture.width), px(y).min(picture.height));
    let (width, height) = (px(w).min(picture.width - x), px(h).min(picture.height - y));
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for row in y..y + height {
        let start = ((row * picture.width + x) * 4) as usize;
        rgba.extend_from_slice(&picture.rgba[start..start + (width * 4) as usize]);
    }
    Some(Cut { picture: crate::offscreen::Picture { width, height, rgba }, left: x, top: y })
}

/// text_fit._grow_to_content: the window at width, as tall as its columns need (height at least).
fn grown(w: &window::Window, width: f32, height: f32, scale: f32) -> Option<crate::offscreen::Picture> {
    crate::offscreen::draw(w.ui.window(), width, height, scale)?;
    let content = match w.ui.get_property("content-height") {
        Ok(slint_interpreter::Value::Number(h)) => h as f32,
        _ => 0.0,
    };
    let height = (60.0 + 32.0 + content + 40.0).max(height);
    crate::offscreen::draw(w.ui.window(), width, height, scale)
}

/// A control's `label` in the language the scenes are drawn in, part by part ("Protocol: SRT").
fn said(label: &str) -> String {
    label.split(": ").map(telescope_core::i18n::tr).collect::<Vec<_>>().join(": ")
}

/// Puts `text` in the field called `label` as typing would, in a window drawn at `size` first so the field is there; whether
/// there was one.
pub fn fill_field(w: &std::rc::Rc<window::Window>, label: &str, text: &str, size: (f32, f32)) -> bool {
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    settle(w);
    crate::offscreen::draw(w.ui.window(), size.0, size.1, 1.0);
    let Some(field) = ElementHandle::find_by_accessible_label(&w.ui, &said(label)).find(|e| e.accessible_role() == Some(AccessibleRole::TextInput)) else {
        return false;
    };
    field.set_accessible_value(text);
    settle(w);
    true
}

/// Clicks the middle of the control called `label`, in a window drawn at `size` first so it is there; whether there was one.
pub fn click(w: &std::rc::Rc<window::Window>, label: &str, size: (f32, f32)) -> bool {
    use i_slint_backend_testing::{AccessibleRole, ElementHandle};
    use slint::platform::{PointerEventButton, WindowEvent};
    settle(w);
    crate::offscreen::draw(w.ui.window(), size.0, size.1, 1.0);
    let Some(control) = ElementHandle::find_by_accessible_label(&w.ui, &said(label)).find(|e| e.accessible_role() != Some(AccessibleRole::Text)) else {
        return false;
    };
    let (at, middle) = (control.absolute_position(), control.size());
    let position = slint::LogicalPosition::new(at.x + middle.width / 2.0, at.y + middle.height / 2.0);
    let button = PointerEventButton::Left;
    w.ui.window().dispatch_event(WindowEvent::PointerMoved { position });
    w.ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    w.ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    w.ui.window().dispatch_event(WindowEvent::PointerExited);
    settle(w);
    true
}

/// Opens the Card order dialog and moves cards as a drop would: 1 sends the first left card to the top of the right column, 2 puts every card on the left column.
pub fn arrange_card_order(w: &std::rc::Rc<window::Window>, how: u8) {
    use slint::Model;
    use slint_interpreter::Value as V;
    w.open_card_order();
    let mut rows: Vec<(String, f64)> = Vec::new();
    if let Ok(V::Model(m)) = w.ui.get_property("order-rows") {
        for i in 0..m.row_count() {
            if let Some(V::Struct(r)) = m.row_data(i) {
                if let (Some(V::String(n)), Some(V::Number(side))) = (r.get_field("name"), r.get_field("side")) {
                    rows.push((n.to_string(), *side));
                }
            }
        }
    }
    let to = |name: &str, side: f64, at: f64| {
        let _ = w.ui.invoke("order-moved", &[V::String(name.into()), V::Number(side), V::Number(at)]);
    };
    match how {
        1 => {
            if let Some((name, _)) = rows.iter().find(|r| r.1 == 0.0) {
                to(name, 1.0, 0.0);
            }
        }
        2 => {
            for (name, _) in rows.iter().filter(|r| r.1 == 1.0) {
                to(name, 0.0, 99.0);
            }
        }
        _ => {}
    }
}

/// Puts a drawn picture on the preview, as a running stream would.
pub fn show_picture(w: &window::Window) {
    let Some(preview) = w.pieces.iter().find(|r| r.plugin == "preview" && r.ui == "card") else { return };
    let mut pixels = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(960, 540);
    for (i, pixel) in pixels.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((i % 960) as i32, (i / 960) as i32);
        let person = (x - 480).pow(2) + (y - 200).pow(2) < 95 * 95 || (x - 480).pow(2) + (y - 560).pow(2) * 2 < 230 * 230;
        let light = (y * 60 / 540) as u8;
        *pixel = if person { slint::Rgb8Pixel::new(214 - light, 176 - light, 148 - light) } else { slint::Rgb8Pixel::new(120 - light, 138 - light, 160 - light) };
    }
    let _ = w.ui.set_property(&format!("{}-frame", preview.id), slint_interpreter::Value::Image(slint::Image::from_rgb8(pixels)));
    let _ = w.ui.set_property(&format!("{}-has-frame", preview.id), slint_interpreter::Value::Bool(true));
}

const COLOURS: [[u8; 3]; 9] = [[92, 122, 150], [150, 118, 88], [104, 140, 104], [140, 100, 130], [96, 134, 140], [146, 136, 92], [120, 112, 152], [152, 104, 100], [110, 118, 126]];

/// The row of tiles with streams of these names, each with a drawn picture; those past the four virtual cameras are sent on or in One picture.
pub fn pretend_tiles(w: &std::rc::Rc<window::Window>, names: &[&str]) {
    w.pretend_tiles(names, &COLOURS);
}

/// The window while the camera is off for all of these, each tile with the wait screen (its size and RGB pixels) that goes out.
pub fn cover_all_cameras(w: &std::rc::Rc<window::Window>, names: &[&str], (width, height, pixels): (u32, u32, &[u8])) {
    show_live(w, "30", "7.8 Mbps");
    show_several_cameras(w, names[0]);
    w.show_streaming(names.len());
    w.set_status("", "ok"); // it says the camera is off instead
    let picture = slint::Image::from_rgb8(slint::SharedPixelBuffer::clone_from_slice(pixels, width, height));
    w.pretend_tiles_with(names, vec![picture; names.len()], (&telescope_core::i18n::tr("Camera off"), "status_dim"));
}

/// Opens the Cameras window; 1 opens the second place's list, 2 has the first two places stream a drawn picture, 3 the first seven, 6 asks about more
/// virtual cameras. 7 asks that without it.
pub fn arrange_cameras(w: &std::rc::Rc<window::Window>, how: u8) {
    use slint_interpreter::Value as V;
    if how != 7 {
        w.open_cameras();
    }
    match how {
        1 => {
            let _ = w.ui.invoke("camera-pick", &[V::Number(1.0)]);
        }
        2 => w.pretend_cameras_run(&COLOURS[..2]),
        3 => w.pretend_cameras_run(&COLOURS[..7]),
        4 => {
            let _ = w.ui.invoke("camera-pick", &[V::Number(0.0)]);
        }
        6 | 7 => w.set_up_slots(None),
        8 => w.pretend_slots_failed(),
        _ => {}
    }
}

/// The Cameras window with the joined picture's editor up, after what a person did in it: (callback, arguments), then a click on the picture
/// this far across and down.
pub fn edit_picture(w: &std::rc::Rc<window::Window>, plugin: &str, did: &[(&str, Vec<Value>)], click: Option<(f64, f64)>) {
    w.open_picture_editor();
    for (callback, args) in did {
        w.call_ui_with(plugin, "editor", callback, args);
    }
    let (width, height) = (800.0, 450.0);
    if let Some((u, v)) = click {
        for kind in ["down", "up"] {
            w.call_ui_with(plugin, "editor", "pointer", &[json!(kind), json!(u * width), json!(v * height), json!(width), json!(height), json!(false), json!(false), json!(false), json!(false)]);
        }
    }
    settle(w);
}

/// Whether every layout in the picture editor's list has its small picture.
pub fn layouts_drawn(w: &std::rc::Rc<window::Window>, plugin: &str) -> bool {
    match w.ui_property(plugin, "editor", "thumbs") {
        Some(slint_interpreter::Value::Image(sheet)) => sheet.to_rgba8().is_some_and(|p| p.as_slice().iter().all(|p| p.a == 255)),
        _ => false,
    }
}

/// Puts a banner up, as a plugin's show_issue does.
pub fn show_banner(w: &std::rc::Rc<window::Window>, key: &str, issue: telescope_core::ui::Issue) {
    w.state.borrow_mut().banners.show(key, issue, telescope_core::ui::Until::Cleared);
    w.show_banners();
}

/// Switches a plugin off in the Plugins tab, so the tab's restart bar comes up.
pub fn switch_plugin_off(w: &std::rc::Rc<window::Window>, name: &str) {
    use slint_interpreter::Value as V;
    crate::settings::open(w, "plugins");
    if let Some(settings) = crate::settings::current() {
        let _ = settings.ui.invoke("plugin-switched", &[V::String(name.into()), V::Bool(false)]);
    }
}
