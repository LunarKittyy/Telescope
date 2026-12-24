//! A window nobody can see is put away: its elements, its compiled document and, when nothing streams, the graphics card. A click reads it back.

use crate::motion;
use crate::window::{app_hooks, Window};
use i_slint_core::platform::Clipboard;
use i_slint_core::window::WindowInner;
use slint::winit_030::WinitWindowAccessor;
use slint::ComponentHandle;
use slint_interpreter::{ComponentInstance, Value};
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// A window opened and hidden again and again isn't put away each time.
const AFTER: Duration = Duration::from_secs(10);
/// Shown even if nothing was drawn by then.
const LONGEST: Duration = Duration::from_millis(500);

thread_local! {
    static WAITING: slint::Timer = slint::Timer::default();
    static CURTAIN: slint::Timer = slint::Timer::default();
    /// The window that neither moves nor is seen until it's drawn.
    static STILL: RefCell<Option<slint::Weak<ComponentInstance>>> = const { RefCell::new(None) };
    static CARD_GONE: Cell<bool> = const { Cell::new(false) };
    static SHOWN_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    static NOTED: RefCell<Vec<(&'static str, f64)>> = const { RefCell::new(Vec::new()) };
}

static CARD_GOES: OnceLock<fn()> = OnceLock::new();

/// What the binary lets go of along with the window's card.
pub fn when_card_goes(then: fn()) {
    let _ = CARD_GOES.set(then);
}

/// TELESCOPE_PUT_AWAY: `off` keeps a hidden window whole, a number is the wait in milliseconds, `keep-card` leaves the card open.
fn setting() -> Option<(Duration, bool)> {
    match std::env::var("TELESCOPE_PUT_AWAY").as_deref() {
        Ok("off") => None,
        Ok("keep-card") => Some((AFTER, true)),
        Ok(ms) => Some((ms.parse().map_or(AFTER, Duration::from_millis), false)),
        Err(_) => Some((AFTER, false)),
    }
}

fn note(part: &'static str, since: Instant) {
    NOTED.with(|n| n.borrow_mut().push((part, since.elapsed().as_secs_f64() * 1e3)));
}

/// The window was hidden: it goes in a while unless it's opened first. What can't go yet (the card of a stream, a window under an open
/// Settings) is tried again until it can.
pub(crate) fn hidden(window: &Rc<Window>) {
    let Some((after, keep_card)) = setting() else { return };
    let weak = Rc::downgrade(window);
    WAITING.with(|t| t.start(slint::TimerMode::Repeated, after, move || {
        if weak.upgrade().is_none_or(|w| put_away(&w, keep_card)) {
            WAITING.with(|t| t.stop());
        }
    }));
}

/// Whether there's nothing left to put away.
fn put_away(window: &Rc<Window>, keep_card: bool) -> bool {
    let settings_open = crate::settings::window().is_some_and(|s| s.window().is_visible());
    if window.ui.window().is_visible() {
        return true;
    }
    if settings_open || window.others_open() {
        return false;
    }
    let started = Instant::now();
    let already = window.ui.is_asleep();
    let streaming = window.state.borrow().streams.streaming;
    if already && streaming {
        return false;
    }
    crate::settings::put_away();
    // A start in the tray made a native window nobody saw, and only hiding one lets go of it. Nothing is drawn before the hide
    if window.ui.window().with_winit_window(|_| ()).is_some() && crate::input::on_wayland(window.ui.window()) {
        let _ = window.ui.show();
        let _ = window.ui.hide();
    }
    match sleep(window) {
        Ok(_) if already => {}
        Ok(kept) => log::info!("The hidden window was put away in {:.1} ms ({kept} values kept, {} KB of the zone left)", started.elapsed().as_secs_f64() * 1e3, telescope_core::zone::held() >> 10),
        Err(why) => {
            log::info!("The hidden window stays: {why}");
            return false;
        }
    }
    // Where hiding keeps the native window (Windows, X11) its renderer would keep the card and all it drew
    if let Err(why) = renderer(window, |r| r.telescope_let_go()) {
        log::warn!("The hidden window keeps its graphics memory: {why}");
    }
    telescope_core::zone::trim();
    // A stream draws on the same card, so it goes once nothing streams
    if !keep_card && !streaming && !CARD_GONE.get() {
        window.drop_painter();
        CARD_GOES.get().iter().for_each(|goes| goes());
        i_slint_core::graphics::wgpu_30::telescope_set_card(None);
        CARD_GONE.set(true);
    }
    (app_hooks().release_memory)();
    keep_card || !streaming
}

/// Drops the window's elements. Its voice is off until it's back, or a screen reader would hear every status in it as news, and so is its
/// motion until it's drawn, or the picture and the texts would fade in again.
fn sleep(window: &Window) -> Result<usize, String> {
    if window.ui.is_asleep() {
        return Ok(0);
    }
    speak(window, false);
    motion::set(&window.ui, motion::Motion::Off);
    STILL.set(Some(window.ui.as_weak()));
    window.ui.sleep(false).inspect_err(|_| {
        speak(window, true);
        raise();
    })
}

fn speak(window: &Window, on: bool) {
    let _ = window.ui.set_global_property("Spoken", "quiet", Value::Bool(!on));
}

/// Before the window is shown: it's built again if it was put away.
pub(crate) fn wake(window: &Rc<Window>) {
    WAITING.with(|t| t.stop());
    let started = Instant::now();
    // What's left of an opening that was hidden again before it was drawn
    NOTED.take();
    SHOWN_AT.set(Some(started));
    bring_back(window, started);
    if is_still(&window.ui) {
        crate::frame::cloak(&window.ui, true);
        raise_after(LONGEST);
    }
}

fn is_still(ui: &ComponentInstance) -> bool {
    STILL.with_borrow(|s| s.as_ref().and_then(slint::Weak::upgrade)).is_some_and(|s| std::ptr::eq(s.window(), ui.window()))
}

/// Lets a window that was put away be seen and move again.
fn raise() {
    if let Some(ui) = STILL.take().and_then(|ui| ui.upgrade()) {
        crate::frame::cloak(&ui, false);
        motion::set(&ui, crate::appearance::motion_now());
    }
}

fn raise_after(time: Duration) {
    CURTAIN.with(|t| t.start(slint::TimerMode::SingleShot, time, raise));
}

/// The window is about to be drawn. With a renderer that doesn't tell when it has, the end of this turn of the event loop is when.
pub(crate) fn drawing(ui: &ComponentInstance) {
    if crate::appearance::untold() && is_still(ui) {
        slint::Timer::single_shot(Duration::ZERO, drawn);
    }
}

/// Before another window opens over a hidden one: that one works with this one's elements and card.
pub(crate) fn ready(window: &Rc<Window>) {
    if !window.ui.window().is_visible() && (window.ui.is_asleep() || CARD_GONE.get()) {
        bring_back(window, Instant::now());
        NOTED.take();
        hidden(window);
    }
}

/// A function of the window was called while it's put away (copying a text): it's built out of sight and goes again after the usual wait.
pub(crate) fn wanted(window: &Rc<Window>) {
    if window.state.try_borrow().is_ok() {
        build(window);
        hidden(window);
    }
}

/// The clipboard without the text box a window that is there uses for it.
pub(crate) fn clipboard(window: &Window) -> Option<String> {
    let inner = WindowInner::from_pub(window.ui.window());
    inner.context().platform().clipboard_text(Clipboard::DefaultClipboard).filter(|t| !t.is_empty())
}

pub(crate) fn copy(window: &Window, text: &str) {
    WindowInner::from_pub(window.ui.window()).context().platform().set_clipboard_text(text, Clipboard::DefaultClipboard);
}

fn build(window: &Rc<Window>) {
    match window.compile_again().and_then(|def| telescope_core::zone::with(|| window.ui.wake(Some(def)))) {
        Ok(times) => log::debug!("Building the window again: {times:?}"),
        Err(why) => log::error!("The window couldn't be built again: {why}"),
    }
    speak(window, true);
}

/// The window put away and built again on the spot, for scenes and tests. Why not when it's in a state that has to stay.
pub fn there_and_back(window: &Rc<Window>) -> Result<(), String> {
    let _ = window.ui.hide();
    crate::settings::put_away();
    sleep(window)?;
    build(window);
    if window.ui.is_asleep() { Err("it couldn't be built again".into()) } else { Ok(()) }
}

fn renderer<T>(window: &Window, then: impl FnOnce(&dyn i_slint_core::renderer::Renderer) -> T) -> T {
    then(WindowInner::from_pub(window.ui.window()).window_adapter().renderer())
}

/// A native window that outlived the hiding is drawn on again, on the card the preview uses. A new one gets its surface as it's made.
fn open_surface(window: &Window) -> Result<(), slint::PlatformError> {
    let slint_window = window.ui.window();
    if !slint_window.has_winit_window() {
        return Ok(());
    }
    let native = std::pin::pin!(slint_window.winit_window()).poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
    match native {
        std::task::Poll::Ready(native) => renderer(window, |r| r.telescope_open(Box::new(native?), slint_window.size())),
        std::task::Poll::Pending => Ok(()),
    }
}

fn bring_back(window: &Rc<Window>, started: Instant) {
    let card_gone = CARD_GONE.replace(false);
    let early_card = card_gone.then(crate::preview::begin_wgpu_backend).flatten();
    if window.ui.is_asleep() {
        build(window);
        note("built", started);
    }
    if card_gone {
        match crate::preview::reopen_wgpu(early_card) {
            Some(painter) => window.use_painter(painter),
            None => window.use_default_painter(),
        }
    }
    if let Err(why) = open_surface(window) {
        log::error!("The window has nothing to draw on: {why}");
    }
    note("card", started);
}

/// A frame was drawn: the first after a click goes in the log with where the time went.
pub fn drawn() {
    if STILL.with_borrow(Option::is_some) {
        raise_after(Duration::ZERO);
    }
    if let Some(at) = SHOWN_AT.take() {
        let parts = NOTED.take().iter().map(|(part, ms)| format!(", {part} at {ms:.1}")).collect::<String>();
        log::info!("The window was drawn {:.1} ms after it was asked for{parts}", at.elapsed().as_secs_f64() * 1e3);
    }
}

#[cfg(test)]
mod tests {
    use slint::{ComponentHandle, Model};
    use slint_interpreter::Value;

    const WINDOW: &str = r#"
        component Row inherits Rectangle {
            in property <string> name;
            in-out property <bool> open: false;
            callback flip();
            flip => { open = !open; }
        }
        export global Look { in-out property <string> mode: "dark"; }
        export component Probe inherits Window {
            width: 200px; height: 100px;
            in property <string> status: "ready";
            in-out property <bool> dialog;
            in property <[string]> names;
            out property <string> shown: status + " / " + Look.mode;
            in-out property <length> at <=> view.viewport-y;
            in-out property <string> typed <=> field.text;
            out property <int> clicks;
            callback told(string);
            in property <string> answer;
            callback typed-anew();
            changed typed => { typed-anew(); }
            public function press() { clicks += 1; told(status); }
            public function flip-second() { flipped = true; }
            in-out property <bool> flipped;
            view := Flickable {
                viewport-height: 900px;
                VerticalLayout { for n in names: Row { name: n; } }
            }
            if dialog: Rectangle { field2 := TextInput { text: "x"; } }
            field := TextInput { }
        }"#;

    #[test]
    fn a_window_put_away_comes_back_as_it_was_with_what_changed_meanwhile() {
        i_slint_backend_testing::init_no_event_loop();
        let def = || crate::compile::compile("asleep-probe.slint", WINDOW, Vec::new(), "Probe").unwrap();
        let ui = def().create().unwrap();
        let heard = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let to = heard.clone();
        ui.set_callback("told", move |args| {
            to.borrow_mut().push(args[0].clone());
            Value::Void
        }).unwrap();
        let text = |s: &str| Value::String(s.into());
        // Set by a change handler of the window that is just being built again
        let (weak, answered) = (ui.as_weak(), std::rc::Rc::new(std::cell::Cell::new(0)));
        let times = answered.clone();
        ui.set_callback("typed-anew", move |_| {
            let ui = weak.upgrade().unwrap();
            assert!(ui.get_property("status").is_ok());
            ui.set_property("answer", Value::String("heard".into())).unwrap();
            times.set(times.get() + 1);
            Value::Void
        }).unwrap();
        let names = slint::ModelRc::new(slint::VecModel::from(vec![text("one"), text("two")]));
        ui.set_property("names", Value::Model(names.clone())).unwrap();
        ui.set_property("at", Value::Number(-120.0)).unwrap();
        ui.set_property("typed", text("half a name")).unwrap();
        ui.set_property("dialog", Value::Bool(true)).unwrap();
        ui.invoke("press", &[]).unwrap();
        ui.show().unwrap();
        assert!(ui.sleep(false).is_err(), "not while it is shown");
        ui.hide().unwrap();

        assert!(ui.sleep(false).unwrap() > 0);
        assert!(ui.is_asleep());
        assert_eq!(ui.get_property("typed").unwrap(), text("half a name"));
        ui.set_property("status", text("streaming")).unwrap();
        ui.set_global_property("Look", "mode", text("light")).unwrap();
        names.as_any().downcast_ref::<slint::VecModel<Value>>().unwrap().push(text("three"));
        assert!(ui.set_property("nothing-like-it", Value::Void).is_err());

        ui.wake(Some(def())).unwrap();
        assert!(!ui.is_asleep());
        assert!(answered.get() > 0, "the handler runs while the window is built");
        assert_eq!(ui.get_property("answer").unwrap(), text("heard"));
        for (name, value) in [("typed", text("half a name")), ("at", Value::Number(-120.0)), ("dialog", Value::Bool(true)), ("clicks", Value::Number(1.0)), ("shown", text("streaming / light"))] {
            assert_eq!(ui.get_property(name).unwrap(), value, "{name}");
        }
        let Value::Model(back) = ui.get_property("names").unwrap() else { panic!("a list") };
        assert_eq!(back.row_count(), 3);
        ui.invoke("press", &[]).unwrap();
        assert_eq!(*heard.borrow(), [text("ready"), text("streaming")], "its callbacks still arrive");
        ui.set_property("status", text("over")).unwrap();
        assert_eq!(ui.get_property("shown").unwrap(), text("over / light"), "and it still follows what it's told");

        ui.sleep(false).unwrap();
        ui.invoke("press", &[]).unwrap();
        assert!(ui.is_asleep() && heard.borrow().len() == 2, "nobody said how to build it");
        let weak = ui.as_weak();
        ui.when_wanted(move || { weak.unwrap().wake(Some(def())).unwrap(); });
        ui.invoke("press", &[]).unwrap();
        assert!(!ui.is_asleep());
        assert_eq!(heard.borrow().last(), Some(&text("over")), "a call builds it and arrives");
    }
}
