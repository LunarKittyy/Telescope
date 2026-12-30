//! A window nobody can see is put away: its elements, its compiled document and, when nothing streams, the graphics card. A click reads it back.

use crate::motion;
use crate::window::{app_hooks, Window};
use i_slint_core::platform::Clipboard;
use i_slint_core::window::WindowInner;
use slint::winit_030::WinitWindowAccessor;
use slint::ComponentHandle;
use slint_interpreter::{ComponentInstance, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// A window opened and hidden again and again isn't put away each time.
const AFTER: Duration = Duration::from_secs(10);
/// Shown even if nothing was drawn by then.
pub(crate) const LONGEST: Duration = Duration::from_millis(500);

thread_local! {
    static WAITING: slint::Timer = slint::Timer::default();
    static CURTAIN: slint::Timer = slint::Timer::default();
    /// The window that neither moves nor is seen until it's drawn.
    static STILL: RefCell<Option<slint::Weak<ComponentInstance>>> = const { RefCell::new(None) };
    /// The window or its card couldn't go yet.
    static PUT_OFF: Cell<bool> = const { Cell::new(false) };
    /// The window has been hidden long enough for what only it shows to stop, whether or not something still holds the window itself.
    static AWAY: Cell<bool> = const { Cell::new(false) };
    static UNSEEN: Cell<bool> = const { Cell::new(false) };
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

/// Whether the window has been in the tray for a while.
pub(crate) fn is_away() -> bool {
    AWAY.get()
}

fn note(part: &'static str, since: Instant) {
    NOTED.with(|n| n.borrow_mut().push((part, since.elapsed().as_secs_f64() * 1e3)));
}

/// The window was hidden: it goes in a while unless it's opened first.
pub(crate) fn hidden(window: &Rc<Window>) {
    let Some((after, keep_card)) = setting() else { return };
    let weak = Rc::downgrade(window);
    WAITING.with(|t| t.start(slint::TimerMode::SingleShot, after, move || {
        if let Some(w) = weak.upgrade() {
            put_away(&w, keep_card);
        }
    }));
}

/// Looked at with the window's housekeeping: what couldn't go is tried again once nothing holds it any more. A stream that comes while the
/// window is away opens the card again.
pub(crate) fn look(window: &Window) {
    if window.ui.is_asleep() && window.state.borrow().streams.streaming {
        PUT_OFF.set(true);
    }
    if PUT_OFF.get() && held_by(window).is_none() {
        PUT_OFF.set(false);
        crate::window::with_window(hidden);
    }
}

/// What keeps the hidden window, or the card of one that's away.
fn held_by(window: &Window) -> Option<&'static str> {
    if window.ui.is_asleep() {
        return window.state.borrow().streams.streaming.then_some("the stream");
    }
    if windows_over(window) {
        return Some("another window of Telescope");
    }
    (!WindowInner::from_pub(window.ui.window()).active_popups().is_empty()).then_some("an open dialog or menu")
}

fn windows_over(window: &Window) -> bool {
    window.others_open() || crate::settings::window().is_some_and(|s| s.window().is_visible())
}

fn put_away(window: &Rc<Window>, keep_card: bool) {
    if window.ui.window().is_visible() {
        return;
    }
    AWAY.set(true);
    window.picture_changed();
    if let Some(what) = held_by(window) {
        log::info!("The hidden window stays until {what} is gone");
        PUT_OFF.set(true);
        return;
    }
    let started = Instant::now();
    if !window.ui.is_asleep() {
        crate::settings::put_away();
        drop_unseen(window);
        match sleep(window) {
            Ok(kept) => log::info!("The hidden window was put away in {:.1} ms ({kept} values kept)", started.elapsed().as_secs_f64() * 1e3),
            Err(why) => return log::warn!("The hidden window stays: {why}"),
        }
    }
    // A stream draws on the same card, and so does a native window that outlived the hiding, unless the processor draws that one
    if window.state.borrow().streams.streaming {
        PUT_OFF.set(true);
    } else if !keep_card && (crate::appearance::untold() || !window.ui.window().has_winit_window()) {
        let_card_go(window);
    }
    (app_hooks().release_memory)();
}

fn let_card_go(window: &Window) {
    window.drop_painter();
    window.ui.forget_textures();
    CARD_GOES.get().iter().for_each(|goes| goes());
    i_slint_core::graphics::wgpu_30::telescope_set_card(None);
    crate::preview::forget_lost_card();
    CARD_GONE.set(true);
}

/// A card lost while no window was up is changed for a new one before the next opens. With one up its next frame finds out (`on_a_new_card`).
fn let_lost_card_go(window: &Window) {
    if !windows_over(window) && !window.ui.window().has_winit_window() && window.card_lost() {
        log::warn!("The graphics card was lost while the window was hidden, so a new one is opened");
        window.forget_picture();
        let_card_go(window);
    }
}

/// The graphics card was lost under the open windows: they go and come up again on a card that is opened anew. Whether there was one.
pub fn on_a_new_card(window: &Rc<Window>) -> bool {
    let main = window.ui.window();
    let (shown, minimized) = (main.is_visible(), main.is_minimized());
    if crate::settings::window().is_some_and(|s| !s.window().is_visible()) {
        crate::settings::put_away();
    }
    let over: Vec<ComponentInstance> = window.windows_up().into_iter().chain(crate::settings::window()).collect();
    // The native windows have to go with their hiding, on Windows too: what they draw with belongs to the lost card
    #[cfg(not(target_os = "linux"))]
    std::env::set_var(DROP_ON_HIDE, "1");
    over.iter().chain(shown.then_some(&window.ui)).for_each(|ui| { let _ = ui.hide(); });
    #[cfg(not(target_os = "linux"))]
    std::env::remove_var(DROP_ON_HIDE);
    window.forget_picture();
    let_card_go(window);
    if shown {
        window.show_window();
        if minimized {
            window.ui.window().set_minimized(true);
        }
    } else {
        bring_back(window, Instant::now());
        NOTED.take();
    }
    for ui in &over {
        let _ = ui.show();
        crate::frame::dress(ui);
    }
    window.reattach_children();
    window.paint_preview();
    window.painter_on_card()
}

/// SLINT_DESTROY_WINDOW_ON_HIDE: hiding a window lets go of the native one and all it drew, which on Wayland is the only way to hide one.
const DROP_ON_HIDE: &str = "SLINT_DESTROY_WINDOW_ON_HIDE";

/// At the start of the program, before any thread that could read the environment.
pub fn drop_hidden_windows() {
    #[cfg(target_os = "linux")]
    std::env::set_var(DROP_ON_HIDE, "1");
}

/// The window is about to be hidden. On Windows its native window takes the ones it owns along, so it only goes when none is open. One
/// that's drawn by the processor holds nothing worth it.
pub(crate) fn hiding(window: &Window) {
    if cfg!(windows) && !crate::appearance::untold() && !windows_over(window) {
        drop_native();
    }
}

/// Has the hide that follows let go of the native window on Windows too.
fn drop_native() {
    #[cfg(windows)]
    {
        crate::settings::put_away();
        std::env::set_var(DROP_ON_HIDE, "1");
        slint::Timer::single_shot(Duration::ZERO, || std::env::remove_var(DROP_ON_HIDE));
    }
}

/// A start in the tray made a native window nobody saw, and only hiding one lets go of it. Wayland draws nothing before the hide and Windows
/// is told to keep it out of sight; X11 would show it for a moment, so there it stays until it was open once.
fn drop_unseen(window: &Window) {
    let slint_window = window.ui.window();
    let unseen = UNSEEN.replace(false);
    if !slint_window.has_winit_window() || !(cfg!(windows) && unseen || crate::input::on_wayland(slint_window)) {
        return;
    }
    crate::frame::cloak(&window.ui, true);
    let _ = window.ui.show();
    drop_native();
    let _ = window.ui.hide();
}

/// The program starts in the tray.
pub(crate) fn starts_unseen() {
    UNSEEN.set(true);
}

/// The first native window of a start in the tray only exists to be dropped again: it takes no focus and no place in the taskbar.
#[cfg(windows)]
pub(crate) fn unseen(attributes: slint::winit_030::winit::window::WindowAttributes) -> slint::winit_030::winit::window::WindowAttributes {
    use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
    if UNSEEN.get() { attributes.with_active(false).with_skip_taskbar(true) } else { attributes }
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
    let kept = window.ui.sleep(false).inspect_err(|_| {
        speak(window, true);
        raise();
    })?;
    crate::start_art::forget();
    crate::picture_art::forget();
    Ok(kept)
}

fn speak(window: &Window, on: bool) {
    let _ = window.ui.set_global_property("Spoken", "quiet", Value::Bool(!on));
}

/// Before the window is shown: it's built again if it was put away.
pub(crate) fn wake(window: &Rc<Window>) {
    WAITING.with(|t| t.stop());
    PUT_OFF.set(false);
    drop_unseen(window);
    let_lost_card_go(window);
    let started = Instant::now();
    // What's left of an opening that was hidden again before it was drawn
    NOTED.take();
    SHOWN_AT.set(Some(started));
    bring_back(window, started);
    if AWAY.replace(false) {
        window.picture_changed();
    }
    // Windows tells its contrast to windows, and none was there to hear it
    #[cfg(windows)]
    window.system_contrast(crate::contrast::system());
    if cfg!(windows) && !crate::appearance::untold() && !window.ui.window().has_winit_window() {
        // Its new native window is white until a frame is on it
        STILL.set(Some(window.ui.as_weak()));
    }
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
        crate::frame::open_at_once(&ui, false);
        motion::set(&ui, crate::appearance::motion_now());
    }
}

fn raise_after(time: Duration) {
    CURTAIN.with(|t| t.start(slint::TimerMode::SingleShot, time, raise));
}

/// The window is about to be drawn. With a renderer that doesn't tell when it has, the end of this turn of the event loop is when.
pub(crate) fn drawing(ui: &ComponentInstance) {
    if crate::appearance::untold() && is_still(ui) {
        slint::Timer::single_shot(Duration::ZERO, || drawn(|| ()));
    }
}

/// Before another window opens over a hidden one: that one works with this one's elements and card.
pub(crate) fn ready(window: &Rc<Window>) {
    if !window.ui.window().is_visible() {
        let_lost_card_go(window);
    }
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
    match window.compile_again().and_then(|def| window.ui.wake(Some(def))) {
        Ok(times) => log::debug!("Building the window again: {times:?}"),
        Err(why) => log::error!("The window couldn't be built again: {why}"),
    }
    // It was built as it had been and then told what is new, which isn't happening now
    crate::start_art::forget();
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

fn bring_back(window: &Rc<Window>, started: Instant) {
    let card_gone = CARD_GONE.replace(false);
    // A window the processor draws can't show a picture painted on a card
    let reopens = card_gone && !crate::appearance::untold();
    let early_card = reopens.then(crate::preview::begin_wgpu_backend).flatten();
    if window.ui.is_asleep() {
        build(window);
        note("built", started);
    }
    if card_gone {
        match reopens.then(|| crate::preview::reopen_wgpu(early_card)).flatten() {
            Some(painter) => window.use_painter(painter),
            None => window.use_default_painter(),
        }
    }
    note("card", started);
}

/// A frame was drawn, and `until_shown` waits for it to be on the screen. The first after a click goes in the log with where the time went.
pub fn drawn(until_shown: impl FnOnce() + 'static) {
    if let Some(ui) = STILL.with_borrow(|s| s.as_ref().and_then(slint::Weak::upgrade)) {
        crate::frame::open_at_once(&ui, true);
        if crate::frame::is_unmapped(&ui) {
            // Windows throws away what a new native window is given before it's on the screen, so the next frame is the first one it shows
            crate::frame::cloak(&ui, true);
            return raise_after(LONGEST);
        }
        // Taken out as it runs: the timer keeps its closure, and the graphics card would stay open with it
        let until_shown = Cell::new(Some(until_shown));
        CURTAIN.with(|t| t.start(slint::TimerMode::SingleShot, Duration::ZERO, move || {
            until_shown.take().into_iter().for_each(|wait| wait());
            raise();
        }));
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
