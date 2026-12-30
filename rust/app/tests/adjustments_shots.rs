// The Adjustments chip, its list, the falling behind banner and the Automatic adjustments card in the real window, with the checks that the
// chip never pushes Start out or widens the window: ADJUST_SHOTS=dir cargo nextest run -p telescope-app adjustments_shots:: saves each as NAME.png.
use crate::rig;

use i_slint_backend_testing::ElementHandle;
use rig::{Listener, Rig};
use serde_json::json;
use slint::ComponentHandle;
use slint_interpreter::Value;
use std::path::PathBuf;
use telescope_core::effort::{EffortSnapshot, MOST};
use telescope_core::event::Event;
use telescope_core::host::{Appearance, TextSize};
use telescope_core::plugin::Plugin;
use telescope_core::stats::{DropReason, Hub, NamedTiming, Snapshot, Timing};
use telescope_setup::adjustments::AdjustmentsPlugin;
use telescope_shell::offscreen;

const LOOKS: [(&str, f64); 2] = [("dark", 0.0), ("light", 3.0)];

fn out() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var("ADJUST_SHOTS").ok()?);
    std::fs::create_dir_all(&dir).unwrap();
    Some(dir)
}

fn rig() -> Rig {
    let r = Rig::seeded("adjustments-shots", json!({"plugins": {"on": ["adjustments"]}}), |_, heard| {
        vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(AdjustmentsPlugin::new(std::sync::Arc::new(telescope_media::FfmpegMedia)))]
    });
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 700.0));
    r.w.ui.show().unwrap();
    r.w.process();
    r.start();
    r.worker(0).running("Telescope", (1920, 1080), 30);
    r.pump();
    r
}

fn timing(name: &str, ms: f32) -> NamedTiming {
    NamedTiming { name: name.into(), timing: Timing { mean_ms: ms, max_ms: ms * 1.5, count: 30 } }
}

/// A stream that has run for a while: `shed` of its 30 frames a second thinned out, and `items` automatic adjustments in effect.
fn snapshot(items: usize, shed: u64, level: u8) -> Snapshot {
    let hub = Hub::new();
    let stats = hub.register("pixel", 0);
    stats.set_target_fps(30);
    let began = telescope_core::time::monotonic_ns();
    let mut last = hub.snapshot_at(began, None, None);
    for second in 1..=8u64 {
        stats.received(30, 250_000);
        stats.decoded(30);
        stats.dropped(DropReason::Paced, shed);
        for _ in 0..(30 - shed) {
            stats.delivered();
        }
        last = hub.snapshot_at(began + second * 1_000_000_000, None, None);
    }
    if items >= 1 || level > 0 {
        last.app.effort = EffortSnapshot { level, auto_level: level, auto: true, ..Default::default() };
    }
    last.app.balance.on_card = items < 2;
    last.sources[0].plugins = vec![timing("background", 11.0), timing("framing", 3.5)];
    last.app.models = vec![timing("mask", 8.0), timing("people", 6.5)];
    last
}

fn feed(r: &Rig, snap: Snapshot) {
    r.emit(Event::StatsUpdated { snapshot: snap });
    for _ in 0..30 {
        r.tick(40);
        r.w.process();
    }
}

/// The phone reporting that it lowered its frame rate for heat, the third kind of adjustment in the shots.
fn phone_hot(r: &Rig, on: bool) {
    let id = r.streaming().remove(0);
    r.phone_says(&id, rig::state_with(json!({"heat_fps": if on { 20 } else { 0 }})));
    r.pump();
}

fn dress(r: &Rig, look: f64, large: bool) {
    let appearance = Appearance { text: if large { TextSize::Large } else { TextSize::Normal }, ..Default::default() };
    telescope_shell::appearance::apply_to(&r.w.ui, &appearance);
    r.w.ui.set_global_property("Theme", "look", Value::Number(look)).unwrap();
}

fn narrowest(r: &Rig) -> f32 {
    match r.w.ui.get_property("narrowest") {
        Ok(Value::Number(n)) => n as f32,
        other => panic!("narrowest is {other:?}"),
    }
}

fn settle(r: &Rig, width: f32) {
    r.w.ui.window().set_size(slint::LogicalSize::new(width, 700.0));
    for _ in 0..24 {
        r.tick(50);
        offscreen::redraw(r.w.ui.window());
        r.w.process();
    }
}

/// The top `tall` logical px of the window at `width`, 2x.
fn shot(r: &Rig, dir: &Option<PathBuf>, name: &str, width: f32, tall: f32) {
    settle(r, width);
    let Some(dir) = dir else { return };
    let pic = offscreen::draw(r.w.ui.window(), width, 700.0, 2.0).expect("a picture");
    let (cw, ch) = (pic.width as usize, (tall * 2.0) as usize);
    let rgba = pic.rgba[..cw * ch * 4].to_vec();
    offscreen::Picture { width: cw as u32, height: ch as u32, rgba }.save_png(&dir.join(format!("{name}.png"))).unwrap();
    r.w.ui.window().dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
}

/// Where Start streaming ends, which has to stay inside the window.
fn start_right(r: &Rig) -> f32 {
    right_of(&start_button(r))
}

fn start_button(r: &Rig) -> ElementHandle {
    ElementHandle::find_by_element_id(&r.w.ui, "TelescopeWindow::start-button").next().expect("the start button")
}

fn right_of(e: &ElementHandle) -> f32 {
    e.absolute_position().x + e.size().width
}

/// The chip's button, found by its tooltip's name.
fn chip(r: &Rig) -> Option<ElementHandle> {
    ElementHandle::find_by_element_type_name(&r.w.ui, "Button").find(|e| e.accessible_description().is_some_and(|d| d.starts_with("Automatic adjustments")))
}

#[test]
fn the_chip_at_every_width_and_text_size_never_pushes_start_out_or_widens_the_window() {
    let dir = out();
    let r = rig();
    for (look_name, look) in LOOKS {
        for (size, large) in [("", false), ("-large", true)] {
            dress(&r, look, large);
            feed(&r, snapshot(0, 0, 0));
            settle(&r, 1380.0);
            let bare_narrowest = narrowest(&r);
            shot(&r, &dir, &format!("chip-0-wide-{look_name}{size}"), 1380.0, 40.0);
            shot(&r, &dir, &format!("chip-0-narrowest-{look_name}{size}"), bare_narrowest, 40.0);
            feed(&r, snapshot(1, 0, 2));
            shot(&r, &dir, &format!("chip-1-wide-{look_name}{size}"), 1380.0, 40.0);
            feed(&r, snapshot(2, 0, 2));
            shot(&r, &dir, &format!("chip-2-wide-{look_name}{size}"), 1380.0, 40.0);
            phone_hot(&r, true);
            feed(&r, snapshot(3, 0, 2));
            let wide_chip = chip(&r).expect("the chip").size().width;
            shot(&r, &dir, &format!("chip-3-wide-{look_name}{size}"), 1380.0, 40.0);
            let least = narrowest(&r);
            assert!(least <= bare_narrowest + 0.5, "{look_name}{size}: the chip raises the least width from {bare_narrowest} to {least}");
            for width in [least, least + 80.0, 700.0, 900.0, 1100.0, 1380.0] {
                settle(&r, width);
                assert!(start_right(&r) <= width + 0.5, "{look_name}{size} at {width}: Start ends at {}", start_right(&r));
            }
            shot(&r, &dir, &format!("chip-3-narrowest-{look_name}{size}"), least, 40.0);
            let narrow_chip = chip(&r).expect("the chip").size().width;
            assert!(narrow_chip < wide_chip, "{look_name}{size}: the chip shrinks when narrow ({narrow_chip} against {wide_chip})");
            phone_hot(&r, false);
        }
    }
}

#[test]
fn the_list_and_the_banner() {
    let dir = out();
    let r = rig();
    for (look_name, look) in LOOKS {
        dress(&r, look, false);
        phone_hot(&r, true);
        // Frames shed with the effects as light as they go, with the list closed
        feed(&r, snapshot(3, 6, MOST));
        shot(&r, &dir, &format!("banner-{look_name}"), 1100.0, 200.0);
        feed(&r, snapshot(3, 0, 2));
        settle(&r, 1100.0);
        chip(&r).expect("the chip").invoke_accessible_default_action();
        for _ in 0..30 {
            r.tick(40);
            r.w.process();
        }
        shot(&r, &dir, &format!("list-open-{look_name}"), 1100.0, 420.0);
        // Esc closes it
        r.w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() });
        r.w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: slint::platform::Key::Escape.into() });
        for _ in 0..20 {
            r.tick(40);
            r.w.process();
        }
        phone_hot(&r, false);
        feed(&r, snapshot(0, 0, 0));
    }
}

#[test]
fn a_cameras_name_that_doesnt_fit_in_the_list_is_in_a_tooltip() {
    use telescope_core::host::HostUi;
    let dir = out();
    let r = rig();
    feed(&r, snapshot(3, 0, 2));
    settle(&r, 1100.0);
    chip(&r).expect("the chip").invoke_accessible_default_action();
    let long = "The camera on the tall tripod behind the door in the upstairs room that looks onto the garden";
    for name in ["Pixel", long] {
        let rows = json!([{"key": "a/", "here": true, "heading": true, "name": name, "icon": "phone", "why": "Streaming", "kind": "status_dim"},
                          {"key": "a/effort", "here": true, "name": "Lighter effects", "why": "The computer is busy", "tip": "Less work."}]);
        telescope_shell::host::Ctx { state: &mut r.w.state.borrow_mut(), me: "adjustments".into() }.set_ui_props("header", &json!({"rows": rows}));
        r.w.process();
        r.skip(600);
        assert_eq!(r.tip_over(name), name == long, "{name}");
    }
    if let Some(dir) = dir {
        r.skip(400);
        offscreen::draw(r.w.ui.window(), 1100.0, 420.0, 3.0).expect("a picture").save_png(&dir.join("heading-tooltip.png")).unwrap();
    }
}

#[test]
fn the_settings_card() {
    let dir = out();
    let r = rig();
    for (look_name, look) in LOOKS {
        dress(&r, look, false);
        telescope_shell::settings::open(&r.w, "video");
        let settings = telescope_shell::settings::current().expect("the settings window");
        assert!(settings.show_tab("video"));
        settings.ui.window().set_size(slint::LogicalSize::new(940.0, 520.0));
        settings.ui.set_global_property("Theme", "look", Value::Number(look)).unwrap();
        for _ in 0..20 {
            offscreen::pump();
            r.tick(40);
            r.w.process();
        }
        let labels = ["Lighter effects", "Framing by face", "Effects off a busy graphics card", "Dynamic bitrate"];
        for label in labels {
            assert!(ElementHandle::find_by_accessible_label(&settings.ui, label).next().is_some(), "{label} is on the card");
        }
        if let Some(dir) = &dir {
            let pic = offscreen::draw(settings.ui.window(), 940.0, 520.0, 1.5).expect("a picture");
            pic.save_png(&dir.join(format!("settings-video-{look_name}.png"))).unwrap();
        }
    }
}

/// The Automatic adjustments card with the "Framing by face" switch in it, at the settings window's usual and narrowest widths and the largest text.
#[test]
fn the_framing_by_face_switch_in_settings() {
    let dir = out();
    let r = rig();
    for (look_name, look) in LOOKS {
        for (size, large) in [("", false), ("-large", true)] {
            dress(&r, look, large);
            telescope_shell::settings::open(&r.w, "video");
            let settings = telescope_shell::settings::current().expect("the settings window");
            assert!(settings.show_tab("video"));
            settings.ui.set_global_property("Theme", "look", Value::Number(look)).unwrap();
            telescope_shell::appearance::apply_to(&settings.ui, &Appearance { text: if large { TextSize::Large } else { TextSize::Normal }, ..Default::default() });
            for (width_name, width) in [("usual", 940.0), ("narrowest", 560.0)] {
                // Tall enough for the whole tab, so the card is on the picture whatever is above it
                settings.ui.window().set_size(slint::LogicalSize::new(width, 2600.0));
                for _ in 0..20 {
                    offscreen::pump();
                    r.tick(40);
                    r.w.process();
                }
                let find = |label: &str| ElementHandle::find_by_accessible_label(&settings.ui, label).next().unwrap_or_else(|| panic!("no {label}"));
                let (first, last) = (find("Lighter effects"), find("Dynamic bitrate"));
                let switch = find("Framing by face");
                let (top, bottom) = (first.absolute_position().y, last.absolute_position().y + last.size().height);
                assert!(switch.absolute_position().y > top && switch.absolute_position().y < bottom, "{look_name}{size} {width_name}: the switch sits among the others");
                assert!(switch.absolute_position().x + switch.size().width <= width + 0.5, "{look_name}{size} {width_name}: the switch stays inside the window");
                if let Some(dir) = &dir {
                    let pic = offscreen::draw(settings.ui.window(), width, 2600.0, 1.5).expect("a picture");
                    let (from, to) = (((top - 90.0).max(0.0) * 1.5) as usize, (((bottom + 40.0) * 1.5) as usize).min(pic.height as usize));
                    let row = pic.width as usize * 4;
                    let rgba = pic.rgba[from * row..to * row].to_vec();
                    offscreen::Picture { width: pic.width, height: (to - from) as u32, rgba }.save_png(&dir.join(format!("heads-settings-{width_name}-{look_name}{size}.png"))).unwrap();
                }
            }
        }
    }
}

/// Auto framing following faces (the "Framing by face" row) next to the lighter effects it comes with, in every look, text size and width, and the switch under Automatic adjustments.
#[test]
fn the_framing_by_face_row_and_its_switch() {
    let dir = out();
    let r = rig();
    for (look_name, look) in LOOKS {
        for (size, large) in [("", false), ("-large", true)] {
            dress(&r, look, large);
            let mut snap = snapshot(1, 0, 1);
            snap.app.effort.heads = true;
            feed(&r, snap.clone());
            settle(&r, 1380.0);
            let bare = narrowest(&r);
            for width in [bare, 1100.0] {
                settle(&r, width);
                assert!(start_right(&r) <= width + 0.5, "{look_name}{size} at {width}: Start ends at {}", start_right(&r));
                chip(&r).expect("the chip").invoke_accessible_default_action();
                for _ in 0..30 {
                    r.tick(40);
                    r.w.process();
                }
                assert!(ElementHandle::find_by_accessible_label(&r.w.ui, "Framing by face").next().is_some(), "{look_name}{size} at {width}: the row is in the list");
                let name = if width == bare { "narrowest" } else { "wide" };
                shot(&r, &dir, &format!("heads-list-{name}-{look_name}{size}"), width, 420.0);
                r.w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() });
                r.w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: slint::platform::Key::Escape.into() });
                for _ in 0..20 {
                    r.tick(40);
                    r.w.process();
                }
            }
            snap.app.effort.heads = false;
            feed(&r, snap);
            assert!(ElementHandle::find_by_accessible_label(&r.w.ui, "Framing by face").next().is_none(), "{look_name}{size}: the row goes when faces aren't followed");
            feed(&r, snapshot(0, 0, 0));
        }
    }
}

/// Where an element with this accessible name is.
fn x_of(r: &Rig, label: &str) -> f32 {
    ElementHandle::find_by_accessible_label(&r.w.ui, label).next().unwrap_or_else(|| panic!("no {label}")).absolute_position().x
}

#[test]
fn the_chip_comes_and_goes_without_moving_what_is_beside_it() {
    let r = rig();
    settle(&r, 1380.0);
    let (start, gear) = (start_right(&r), x_of(&r, "Settings"));
    for (items, level) in [(1, 2), (0, 0), (3, 2)] {
        r.emit(Event::StatsUpdated { snapshot: snapshot(items, 0, level) });
        // One loop turn at a time: nothing next to the chip moves on the way in or out
        for step in 0..40 {
            r.tick(16);
            r.w.process();
            // Under half a pixel: layout sums can land a hair off the same spot
            let now = (start_right(&r), x_of(&r, "Settings"));
            assert!((now.0 - start).abs() < 0.5 && (now.1 - gear).abs() < 0.5, "{items} items, step {step}: {now:?} vs {:?}", (start, gear));
        }
    }
}

struct NoTunnels;

impl telescope_link::connection::Tunnels for NoTunnels {
    fn acquire(&self, _: &str, _: u16) -> Option<u16> {
        None
    }
    fn release(&self, _: &str, _: u16) {}
}

/// A window with everything that can sit in the header bar but `without`, a source with a long name picked and streaming.
fn full_bar(without: &'static str) -> Rig {
    let r = Rig::seeded("top-bar", json!({"plugins": {"on": ["adjustments", "mcp", "on_air"]}}), move |link, heard| {
        link.pair("pixel", "The phone on the tripod by the window");
        let mut plugins = vec![
            Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>,
            Box::new(telescope_link::plugin::ConnectionPlugin::new(link.clone(), telescope_link::shared::Shared::new(std::sync::Arc::new(NoTunnels)))),
            Box::new(telescope_shell::plugins::presets::PresetsPlugin::new()),
            Box::new(telescope_system::mcp::McpPlugin::new(telescope_system::mcp::McpHandle::default())),
            Box::new(telescope_effects::on_air_plugin::OnAirPlugin::new(std::sync::Arc::new(telescope_link::web::SystemWeb))),
            Box::new(AdjustmentsPlugin::new(std::sync::Arc::new(telescope_media::FfmpegMedia))),
            Box::new(telescope_system::updates_plugin::UpdatesPlugin::new(std::sync::Arc::new(telescope_system::updates_plugin::RealBackend::default()), "dev")),
        ];
        plugins.retain(|p| p.info().name != without);
        plugins
    });
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 700.0));
    r.w.ui.show().unwrap();
    r.w.process();
    // The picker's list, as if the long name were an added source
    let name = slint_interpreter::Value::String("The phone on the tripod by the window".into());
    for i in 0..9 {
        let _ = r.w.ui.set_property(&format!("h{i}-names"), Value::Model(slint::ModelRc::new(slint::VecModel::from(vec![name.clone()]))));
        let _ = r.w.ui.set_property(&format!("h{i}-current"), Value::Number(0.0));
    }
    r
}

/// One step of dragging the window's edge: the size, the change handlers it sets off and the layout after them.
fn resize(r: &Rig, width: f32) {
    r.w.ui.window().set_size(slint::LogicalSize::new(width, 700.0));
    offscreen::pump();
}

fn called(r: &Rig, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(&r.w.ui, label).next().unwrap_or_else(|| panic!("no {label}"))
}

fn width_of(r: &Rig, label: &str) -> f32 {
    called(r, label).size().width
}

/// A widget whose plugin is off leaves the least width by its own size and the 8 px gap it had, whatever the Plugins button needs.
#[test]
fn the_least_width_drops_with_every_widget_that_is_switched_off() {
    let least = |without: &'static str| {
        let r = full_bar(without);
        for i in 0..9 {
            let _ = r.w.ui.set_property(&format!("h{i}-shown"), Value::Bool(true));
        }
        // Large enough that every bar here needs more than the window's own least width
        let appearance = Appearance { text: TextSize::Large, density: telescope_core::host::Density::Comfortable, ..Default::default() };
        telescope_shell::appearance::apply_to(&r.w.ui, &appearance);
        settle(&r, 700.0);
        (narrowest(&r), if without.is_empty() { width_of(&r, "On air") } else { 0.0 })
    };
    let (full, on_air) = least("");
    let (fewer, _) = least("on_air");
    assert!(fewer > 560.0, "{fewer} is the bar's");
    assert!(fewer <= full - on_air - 9.0 + 0.5, "{full} with the {on_air} wide sign, {fewer} without");
}

/// Sources, Settings, Plugins and Cameras.
fn four_buttons(r: &Rig) -> [ElementHandle; 4] {
    use telescope_core::i18n::tr;
    // The last of a name: in some languages the picker before Sources has the same one
    [tr("Sources"), tr("Settings"), tr("Plugins"), tr("Cameras")].map(|word| ElementHandle::find_by_accessible_label(&r.w.ui, &word).last().unwrap_or_else(|| panic!("no {word}")))
}

/// Whether the four buttons show their words, which is all four or none.
fn words(four: &[ElementHandle; 4]) -> bool {
    assert!(four.iter().all(|e| e.is_valid()), "a button was made anew");
    let shown = four.each_ref().map(|e| e.size().width > 36.5);
    assert!(shown.iter().all(|s| *s == shown[0]), "the four go together: {shown:?}");
    shown[0]
}

telescope_core::shares!(start_stays_whole_in_a_narrow_window_in_every_language: a, b, c, d, e, f, g, h, i, j, k, l);

fn start_stays_whole_in_a_narrow_window_in_every_language(share: telescope_core::testing::Share) {
    use telescope_core::i18n::{self, tr};
    let dir = out();
    let locale = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../locale");
    i18n::use_folder(&locale);
    let mut languages = vec!["en".to_string()];
    languages.extend(std::fs::read_dir(&locale).unwrap().filter_map(|f| f.ok()?.file_name().to_str()?.strip_suffix(".po").map(String::from)));
    languages.sort(); // every share has to deal from the same order
    for lang in share.of(languages) {
        i18n::load(Some(&lang));
        let r = full_bar("");
        let set = |name: &str, on: bool| {
            let _ = r.w.ui.set_property(name, Value::Bool(on));
        };
        let text = |name: &str, text: String| r.w.ui.set_property(name, Value::String(text.into())).unwrap();
        let check = |state: &str, most: f32, start: &str| {
            settle(&r, 1380.0);
            let picker_wide = width_of(&r, &tr("Source"));
            assert!((picker_wide - 260.0).abs() < 0.5 && width_of(&r, &tr("Presets")) > 40.0, "{lang} {state}: the bar is as before at 1380");
            let least = narrowest(&r);
            assert!(least <= most, "{lang} {state}: the window can't go under {least}");
            let four = four_buttons(&r);
            // The words on Sources, Settings, Plugins and Cameras go first, once, while the name and Start are still whole
            let mut first_at = None;
            // Looked up once: going through the whole window for each at every width was most of the time
            let (presets, name, start_streaming) = (called(&r, &tr("Presets")), called(&r, &tr("Source")), start_button(&r));
            let started = called(&r, start);
            let same_buttons = |width: f32| assert!([&presets, &name, &start_streaming].iter().all(|e| e.is_valid()), "{lang} {state} at {width}: a button was made anew");
            for width in (901..=1700).rev().step_by(10).map(|w| w as f32) {
                resize(&r, width);
                if !words(&four) {
                    first_at.get_or_insert(width);
                    continue;
                }
                assert!(first_at.is_none(), "{lang} {state} at {width}: the first words are back after {first_at:?}");
                same_buttons(width);
                assert!((name.size().width - 260.0).abs() < 0.5 && presets.size().width > 40.0, "{lang} {state} at {width}: they go before the name and Presets");
                assert!(started.size().width >= 176.0 && right_of(&start_streaming) <= width - 7.5, "{lang} {state} at {width}: and before Start");
            }
            // Dragged back and forth over that edge, a quarter of a pixel at a time, it is one edge, each side stays as it is and the least width is one
            let edge = first_at.unwrap_or_else(|| panic!("{lang} {state}: the first words never go"));
            let steps: Vec<f32> = (0..=44).map(|i| edge - 1.0 + i as f32 / 4.0).collect();
            for way in [steps.clone(), steps.into_iter().rev().collect()] {
                let seen: Vec<(bool, f32)> = way.iter().map(|w| {
                    resize(&r, *w);
                    let now = (words(&four), narrowest(&r));
                    offscreen::pump();
                    assert_eq!(words(&four), now.0, "{lang} {state} at {w}: it flips by itself");
                    now
                }).collect();
                assert_eq!(seen.windows(2).filter(|s| s[0].0 != s[1].0).count(), 1, "{lang} {state} around {edge}: {seen:?}");
                assert!(seen.iter().all(|s| (s.1 - seen[0].1).abs() < 0.5), "{lang} {state} around {edge}: the words change the least width, {seen:?}");
            }
            // Every pixel from wide to the least: the words go once and stay gone, and the name is the last to give way
            let mut icons_at = None;
            for width in ((least.ceil() as u32)..=1000).rev().map(|w| w as f32) {
                resize(&r, width);
                same_buttons(width);
                assert!(width >= 900.0 || !words(&four), "{lang} {state} at {width}: the first words are gone where Start gets its short form");
                let (presets, name) = (presets.size().width, name.size().width);
                assert!(right_of(&start_streaming) <= width - 7.5, "{lang} {state} at {width}: Start ends at {}", right_of(&start_streaming));
                if presets <= 36.5 {
                    icons_at.get_or_insert(width);
                } else {
                    assert!(icons_at.is_none(), "{lang} {state} at {width}: the word is back after {icons_at:?}");
                    assert!(name >= 147.5, "{lang} {state} at {width}: the name is {name} beside a word");
                }
            }
            if !["en", "de"].contains(&lang.as_str()) {
                return;
            }
            for (look_name, look) in LOOKS {
                dress(&r, look, false);
                for width in [560.0, 640.0, 720.0, 800.0, least] {
                    if width >= least {
                        shot(&r, &dir, &format!("bar-{state}-{lang}-{look_name}-{width:.0}"), width, 60.0);
                    }
                }
            }
            shot(&r, &dir, &format!("bar-{state}-{lang}-wide"), 1380.0, 60.0);
            dress(&r, 0.0, false);
        };
        r.pump();
        check("idle", 560.0, &tr("Start streaming"));
        r.start();
        r.pump();
        text("start-text", tr("Stop streaming"));
        check("streaming", 600.0, &tr("Stop streaming"));
        feed(&r, snapshot(3, 0, 2));
        for i in 0..9 {
            set(&format!("h{i}-shown"), true);
        }
        text("start-text", tr("Stop all streams"));
        text("start-short", tr("Stop all"));
        // Every button the bar can hold at once: wider than half a small screen, but Start is still whole
        check("everything", 920.0, &tr("Stop all streams"));
    }
    i18n::load(Some("en"));
}
