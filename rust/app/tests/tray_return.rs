// A window put away in the tray against one that was only hidden: what happened meanwhile, and what it was in the middle of, looks the same.
use crate::rig;

use i_slint_backend_testing::ElementHandle;
use rig::Rig;
use serde_json::json;
use slint::wgpu_30::wgpu;
use slint::{ComponentHandle, Model};
use slint_interpreter::{ComponentInstance, Value as SValue};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use telescope_core::event::Event;
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::host::Host;
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_core::ui::{CardSpec, Issue, IssueAction, IssueDoes, SlintSource, UiEvent, UiSpec, Until};
use telescope_shell::{asleep, controls, input, offscreen};

fn show(r: &Rig, title: &str) {
    let actions = vec![IssueAction { label: format!("{title} button"), does: IssueDoes::OpenUrl { url: "copy:x".into() } }];
    let issue = Issue { title: title.into(), text: format!("{title} text"), actions, kind: "err".into(), details: String::new(), tell_dismiss: false };
    r.w.state.borrow_mut().banners.show("start", issue, Until::Cleared);
    r.w.process();
    settle(r);
}

/// Draws while time goes by, as a window on screen does.
fn settle(r: &Rig) {
    for _ in 0..12 {
        if r.w.ui.window().is_visible() {
            let _ = offscreen::draw(r.w.ui.window(), 1300.0, 900.0, 1.0);
        }
        r.skip(150);
    }
}

fn banner_texts(r: &Rig) -> Vec<String> {
    controls::of(r.w.ui.window()).into_iter().map(|c| c.text).filter(|t| t.contains("Zz")).collect()
}

fn up(name: &str) -> Rig {
    let r = Rig::with_tray(name);
    r.w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
    r.w.show_window();
    settle(&r);
    r
}

/// Hides the window, puts it away or not, and shows it again when `meanwhile` is over.
fn while_away(r: &Rig, put_away: bool, meanwhile: impl FnOnce()) {
    r.w.ui.hide().unwrap();
    if put_away {
        r.w.ui.sleep(false).unwrap();
        assert!(r.w.ui.is_asleep());
    }
    meanwhile();
    r.w.show_window();
    settle(r);
}

#[test]
fn a_banner_that_changed_meanwhile_shows_what_it_says_now() {
    let texts = |put_away: bool| {
        let r = up(if put_away { "return-banner" } else { "return-banner-stayed" });
        show(&r, "Zz old problem");
        while_away(&r, put_away, || show(&r, "Zz new problem"));
        let changed = banner_texts(&r);
        while_away(&r, put_away, || {
            r.w.state.borrow_mut().banners.clear(Some("start"), None);
            r.w.process();
            settle(&r);
        });
        let gone = banner_texts(&r);
        show(&r, "Zz third problem");
        let third = banner_texts(&r);
        r.w.shut_down();
        (changed, gone, third)
    };
    let away = texts(true);
    assert!(away.0.iter().any(|t| t.contains("Zz new problem button")) && !away.0.iter().any(|t| t.contains("old")), "{:?}", away.0);
    assert_eq!(away, texts(false));
}

#[test]
fn the_keyboard_is_where_it_was() {
    let r = up("return-focus");
    for text in std::iter::repeat_n(slint::SharedString::from(slint::platform::Key::Tab), 4) {
        r.w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
        r.w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
    }
    let before = input::focused_box(&r.w.ui);
    assert!(before.is_some());
    while_away(&r, true, || ());
    assert_eq!(input::focused_box(&r.w.ui), before);
    r.w.shut_down();
}

const PROBE: &str = r#"
    export component Probe inherits Window {
        width: 300px; height: 200px;
        property <length> pos: 0px;
        animate pos { duration: 200ms; }
        public function go() { pos = 100px; }
        public function read() -> length { return pos; }
        in property <[{name: string, rev: int}]> rows;
        in-out property <image> picture;
        callback told(string);
        VerticalLayout {
            for r in rows: Rectangle {
                height: 30px;
                property <bool> open;
                property <int> rev: r.rev;
                changed rev => { root.told(r.name); }
                init => { if (r.name == "b") { open = true; } }
                accessible-role: button;
                accessible-label: r.name + (open ? " open" : "");
                TouchArea { clicked => { open = !open; } }
            }
        }
    }"#;

fn probe() -> slint_interpreter::ComponentDefinition {
    telescope_shell::compile::compile("return-probe.slint", PROBE, Vec::new(), "Probe").unwrap()
}

fn row(name: &str, rev: i32) -> SValue {
    SValue::Struct(slint_interpreter::Struct::from_iter([("name".to_string(), SValue::String(name.into())), ("rev".to_string(), SValue::Number(rev.into()))]))
}

fn labels(ui: &ComponentInstance) -> Vec<String> {
    controls::of(ui.window()).into_iter().map(|c| c.text).filter(|t| !t.is_empty()).collect()
}

#[test]
fn rows_that_moved_meanwhile_keep_what_was_theirs_and_hear_what_changed() {
    let _r = up("return-rows");
    let what_shows = |put_away: bool| {
        let ui = probe().create().unwrap();
        let heard = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let to = heard.clone();
        ui.set_callback("told", move |args| {
            to.borrow_mut().push(args[0].clone());
            SValue::Void
        }).unwrap();
        let rows = std::rc::Rc::new(slint::VecModel::from(vec![row("a", 1), row("b", 1), row("c", 1)]));
        ui.set_property("rows", SValue::Model(rows.clone().into())).unwrap();
        ui.show().unwrap();
        offscreen::draw(ui.window(), 300.0, 200.0, 1.0).unwrap();
        // The first is opened by hand
        let (position, button) = (slint::LogicalPosition::new(10.0, 10.0), slint::platform::PointerEventButton::Left);
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
        offscreen::skip(Duration::from_millis(50));
        ui.hide().unwrap();
        if put_away {
            ui.sleep(false).unwrap();
        }
        rows.insert(0, row("new", 1));
        rows.set_row_data(3, row("c", 2));
        rows.remove(2);
        if put_away {
            ui.wake(Some(probe())).unwrap();
        }
        ui.show().unwrap();
        offscreen::draw(ui.window(), 300.0, 200.0, 1.0).unwrap();
        offscreen::skip(Duration::from_millis(50));
        let shows = (labels(&ui), heard.borrow().clone(), rows.row_count());
        ui.hide().unwrap();
        shows
    };
    assert_eq!(what_shows(true), what_shows(false));
}

#[test]
fn a_value_still_moving_when_the_window_was_hidden_arrives() {
    let _r = up("return-animated");
    let ui = probe().create().unwrap();
    ui.show().unwrap();
    offscreen::skip(Duration::from_millis(50));
    ui.invoke("go", &[]).unwrap();
    ui.hide().unwrap();
    offscreen::skip(Duration::from_secs(10));
    ui.sleep(false).unwrap();
    ui.wake(Some(probe())).unwrap();
    assert_eq!(ui.invoke("read", &[]).unwrap(), SValue::Number(100.0));
}

#[test]
fn a_picture_on_the_graphics_card_goes_with_the_card() {
    let _r = up("return-picture");
    let Some(gpu) = telescope_media::gpu::Gpu::shared() else {
        eprintln!("no graphics card here");
        return;
    };
    let grey = Frame::new(64, 36, PixelFormat::Rgba, vec![128; 64 * 36 * 4]);
    let texture = telescope_media::gpu::CardPreview::new(gpu, 64).paint(&grey, 64, 36, None).expect("painted on the card");
    let ui = probe().create().unwrap();
    ui.set_property("picture", SValue::Image(slint::Image::try_from(texture).unwrap())).unwrap();
    let width = || match ui.get_property("picture").unwrap() {
        SValue::Image(i) => i.size().width,
        other => panic!("{other:?}"),
    };
    ui.sleep(false).unwrap();
    assert_eq!(width(), 64, "a stream may still draw on it");
    ui.forget_textures();
    assert_eq!(width(), 0);
    ui.wake(Some(probe())).unwrap();
    assert_eq!(width(), 0, "nor in what the elements get back");
}

#[test]
fn a_stream_that_began_meanwhile_is_just_there() {
    const PICTURE: [u8; 3] = [200, 30, 120];
    use telescope_core::host::{Appearance, MotionChoice};
    use telescope_shell::appearance;
    let r = Rig::built_tray("return-start", |_, _| vec![Box::new(telescope_shell::plugins::preview::Preview::default()) as Box<dyn Plugin>]);
    appearance::store(Appearance { motion: MotionChoice::Full, start: "warp", ..Default::default() });
    appearance::apply(&r.w.ui);
    r.w.show_window();
    let there = || {
        let drawn = offscreen::draw(r.w.ui.window(), 700.0, 500.0, 1.0).unwrap();
        drawn.rgba.as_chunks::<4>().0.iter().filter(|p| p[..3] == PICTURE).count()
    };
    let set = |name: &str, value: SValue| r.w.ui.set_property(&r.w.card_property("preview", name).expect("the preview card"), value).unwrap();
    set("start-step", SValue::Number(2.0));
    let _ = there();
    r.w.show_first_picture(&PICTURE.repeat(160 * 90), 160, 90);
    let opening = there();
    r.skip(1500);
    let _ = there();
    r.skip(1500);
    let whole = there();
    assert!(whole > 50_000 && opening < whole / 2, "seen from the start it opens: {opening} of {whole}");
    set("has-frame", SValue::Bool(false));
    let _ = there();
    r.skip(100);
    let _ = there();
    let draws = || telescope_shell::start_art::wants_picture(0).is_some();
    assert!(draws());
    r.w.ui.hide().unwrap();
    r.w.report_shown();
    r.skip(10_100);
    assert!(r.w.ui.is_asleep() && !draws(), "what the start drew with went along");
    set("has-frame", SValue::Bool(true));
    r.w.show_window();
    for at in 0..5 {
        assert_eq!(there(), whole, "{at} pictures after the click");
        // As the window's renderer says after a frame: from the first on it moves again
        asleep::drawn(|| ());
        r.skip(100);
    }
    appearance::store(Appearance::default());
    r.w.shut_down();
}

struct Lines(Mutex<Vec<String>>);

impl log::Log for Lines {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        if r.target().starts_with("telescope_shell::asleep") {
            self.0.lock().unwrap().push(r.args().to_string());
        }
    }
    fn flush(&self) {}
}

static LINES: Lines = Lines(Mutex::new(Vec::new()));

#[test]
fn an_open_dialog_is_waited_for_and_not_asked_again_and_again() {
    log::set_logger(&LINES).unwrap();
    log::set_max_level(log::LevelFilter::Info);
    let r = up("return-dialog");
    r.w.start_housekeeping();
    r.w.open_cameras();
    r.skip(500);
    r.w.ui.hide().unwrap();
    r.w.report_shown();
    for _ in 0..30 {
        r.skip(10_100);
    }
    let lines = std::mem::take(&mut *LINES.0.lock().unwrap());
    assert!(!r.w.ui.is_asleep() && lines.len() <= 1, "{lines:?}");
    r.w.ui.invoke("close-cameras", &[]).unwrap();
    for _ in 0..3 {
        r.skip(10_100);
    }
    assert!(r.w.ui.is_asleep(), "it goes once the dialog is closed");
    r.w.shut_down();
}

static CARDS_GONE: AtomicUsize = AtomicUsize::new(0);

#[test]
fn a_stream_that_came_and_went_meanwhile_leaves_no_card_open() {
    asleep::when_card_goes(|| {
        CARDS_GONE.fetch_add(1, Ordering::Relaxed);
    });
    let r = up("return-card");
    r.w.start_housekeeping();
    let gone = |after_ms: u64| {
        r.skip(after_ms);
        r.skip(after_ms);
        CARDS_GONE.load(Ordering::Relaxed)
    };
    r.w.ui.hide().unwrap();
    r.w.report_shown();
    assert_eq!(gone(10_100), 1);
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.worker(0).running("Virtual camera", (1920, 1080), 30);
    r.pump();
    assert_eq!(gone(10_100), 1, "not while it streams");
    r.stop(None);
    r.pump();
    assert_eq!(gone(10_100), 2);
    assert_eq!(gone(10_100), 2, "and once is enough");
    r.w.shut_down();
}

#[test]
fn a_return_keeps_nothing_of_the_graphics_card_for_later() {
    let r = up("return-timer");
    r.w.ui.hide().unwrap();
    r.w.report_shown();
    r.skip(10_100);
    assert!(r.w.ui.is_asleep());
    r.w.show_window();
    let card = std::rc::Rc::new(());
    let held = card.clone();
    asleep::drawn(move || drop(held));
    r.skip(100);
    assert_eq!(std::rc::Rc::strong_count(&card), 1);
    r.w.shut_down();
}

struct CardPainter;

impl telescope_shell::preview::TexturePainter for CardPainter {
    fn paint(&mut self, _: &Frame, _: u32, _: u32, _: Option<&telescope_core::preview::TintSpec>) -> Option<wgpu::Texture> {
        None
    }
}

static CARD_PAINTERS: AtomicUsize = AtomicUsize::new(0);

/// Slint draws no window on a software card, which is all a computer without a graphics card has. It crashed on a texture from there.
#[test]
fn a_window_the_processor_draws_gets_no_painter_on_a_card() {
    let r = up("return-no-card");
    telescope_shell::preview::use_gpu_painter(std::sync::Arc::new(|_, _| {
        CARD_PAINTERS.fetch_add(1, Ordering::Relaxed);
        Box::new(CardPainter)
    }));
    telescope_shell::appearance::keep_still(&r.w.ui);
    r.w.ui.hide().unwrap();
    r.w.report_shown();
    r.skip(10_100);
    assert!(r.w.ui.is_asleep());
    r.w.show_window();
    settle(&r);
    assert_eq!(CARD_PAINTERS.load(Ordering::Relaxed), 0);
    r.w.shut_down();
}

const STUBBORN: &str = r#"
    import { Card, Switch } from "@ui-kit/ui-kit.slint";
    export component Stubborn inherits Card {
        in property <bool> on;
        callback picked(bool);
        title: "Stubborn";
        Switch { label: "Zz stubborn"; checked: root.on; toggled(on) => { root.picked(on); } }
    }"#;

/// A card that says no to every click on its switch, half a second later.
struct Stubborn;

impl Plugin for Stubborn {
    fn info(&self) -> PluginInfo {
        PluginInfo { name: "stubborn".into(), title: "Stubborn".into(), ..Default::default() }
    }
    fn card(&mut self) -> Option<CardSpec> {
        Some(CardSpec { ui: UiSpec { source: SlintSource::Text(STUBBORN.into()), component: "Stubborn".into(), props: json!({"on": false}) }, region: "left".into() })
    }
    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        if event.callback == "picked" {
            host.schedule(500, "answer");
        }
    }
    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        if matches!(event, Event::TimerFired { token, .. } if token == "answer") {
            host.set_ui_props("card", &json!({"on": false}));
        }
    }
}

#[test]
fn a_refused_change_jumps_back_after_a_return_too() {
    let r = Rig::built_tray("return-refused", |_, _| vec![Box::new(Stubborn) as Box<dyn Plugin>]);
    r.w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
    r.w.show_window();
    settle(&r);
    let switch = || ElementHandle::find_by_accessible_label(&r.w.ui, "Zz stubborn").next().expect("the switch");
    let pick = || {
        switch().invoke_accessible_default_action();
        r.w.process();
        assert_eq!(switch().accessible_checked(), Some(true), "what was picked shows until the card answers");
    };
    for back in 0..3 {
        pick();
        settle(&r);
        assert_eq!(switch().accessible_checked(), Some(false), "after {back} returns");
        while_away(&r, true, || ());
    }
    pick();
    while_away(&r, true, || r.skip(1000));
    assert_eq!(switch().accessible_checked(), Some(false), "refused while the window was away");
    pick();
    settle(&r);
    assert_eq!(switch().accessible_checked(), Some(false), "and once more after that");
    r.w.shut_down();
}
