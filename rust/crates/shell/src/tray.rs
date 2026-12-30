//! The tray icon: Show, the plugins' tray actions and Quit, a click that
//! shows or hides the window, a tooltip that says what's streaming, and closing to the tray while something streams or
//! a plugin keeps Telescope there.

use crate::shell::Effect;
use crate::window::{with_window, Window};
use slint::ComponentHandle;
use slint_interpreter::Value;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;
use telescope_core::event::Event;
use telescope_core::i18n::tr;
use telescope_core::system::TrayItem;

const SHOW: &str = "show";
const QUIT: &str = "quit";

/// A raise that came before Slint's backend existed, kept for the window to honour once the event loop is up.
static RAISE_WAITING: AtomicBool = AtomicBool::new(false);

/// A second start asked for the window (Python's _sig_raise); any thread.
pub fn raise() {
    raise_with(|| slint::invoke_from_event_loop(|| with_window(|w| w.show_window())).is_ok());
}

/// raise() with how to reach the event loop; a request it can't reach is kept for take_raise.
fn raise_with(send: impl FnOnce() -> bool) {
    log::info!("Another start asked this window to show itself");
    if !send() {
        RAISE_WAITING.store(true, Ordering::SeqCst);
    }
}

/// Whether a raise is waiting from before the event loop could take it; asking clears it.
pub fn take_raise() -> bool {
    RAISE_WAITING.swap(false, Ordering::SeqCst)
}

/// How far run() is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Opening,
    Running,
    Ended,
}

pub(crate) struct Run(Mutex<Stage>, Condvar);

/// This process's run().
pub(crate) static RUN: Run = Run::new();

impl Run {
    const fn new() -> Run {
        Run(Mutex::new(Stage::Opening), Condvar::new())
    }

    pub(crate) fn reached(&self, stage: Stage) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = stage;
        self.1.notify_all();
    }

    /// Asks a running window to quit and waits for its end, at most this long. There's nothing to wait for before the event loop is up.
    fn quit_and_wait(&self, ask: impl FnOnce(), wait: Duration) {
        if *self.0.lock().unwrap_or_else(|e| e.into_inner()) == Stage::Running {
            ask();
            let stage = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self.1.wait_timeout_while(stage, wait, |stage| *stage == Stage::Running);
        }
    }
}

/// Whether the window is still on its way up.
pub fn opening() -> bool {
    *RUN.0.lock().unwrap_or_else(|e| e.into_inner()) == Stage::Opening
}

/// The plugin whose shutdown is running, for the log of a quit that gets stuck.
static CLOSING: Mutex<String> = Mutex::new(String::new());

pub(crate) fn closing(plugin: &str) {
    *CLOSING.lock().unwrap_or_else(|e| e.into_inner()) = plugin.to_string();
}

/// What quitting is at: a plugin's name, or "" before and after them.
pub fn closing_at() -> String {
    CLOSING.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The system is ending Telescope (a logout, a shutdown): quits as the tray's Quit does and waits for it. For any thread but the window's.
pub fn quit_and_wait(wait: Duration) {
    RUN.quit_and_wait(|| {
        let _ = slint::invoke_from_event_loop(|| with_window(|w| w.quit("The system is ending Telescope")));
    }, wait);
}

/// Starts this copy again, from any thread (win.restart_app()).
pub fn restart() {
    let _ = slint::invoke_from_event_loop(|| with_window(|w| {
        w.restart_app();
    }));
}

/// The tray's tooltip for what's streaming (_show_tray_state).
pub fn tooltip(streaming: bool, camera_on: bool, mic: (bool, bool)) -> String {
    let mic = match mic {
        (true, true) => Some("muted"),
        (true, false) => Some("on"),
        _ => None,
    };
    match (streaming, camera_on, mic) {
        (false, _, _) => "Telescope".into(),
        (true, true, None) => tr("Telescope: streaming the camera"),
        (true, true, Some("on")) => tr("Telescope: streaming the camera and mic"),
        (true, true, Some(_)) => tr("Telescope: streaming the camera, mic muted"),
        (true, false, Some("muted")) => tr("Telescope: streaming the mic, camera off (muted)"),
        (true, false, _) => tr("Telescope: streaming the mic, camera off"),
    }
}

impl Window {
    /// Whether the desktop shows the tray icon right now, which can change while Telescope runs.
    pub(crate) fn has_tray(&self) -> bool {
        self.services.as_ref().and_then(|s| s.tray.as_ref()).is_some_and(|tray| tray.lock().unwrap().shown())
    }

    fn with_tray(&self, f: impl FnOnce(&mut dyn telescope_core::system::Tray)) {
        if let Some(tray) = self.services.as_ref().and_then(|s| s.tray.as_ref()) {
            f(tray.lock().unwrap().as_mut());
        }
    }

    pub(crate) fn watch_tray(&self) -> bool {
        let weak = self.ui.as_weak();
        let wake = std::sync::Arc::new(move || {
            let _ = weak.upgrade_in_event_loop(|_| with_window(|w| w.poll_tray()));
        });
        let mut wakes = false;
        self.with_tray(|t| {
            wakes = t.set_wake(wake.clone());
        });
        if wakes {
            wake();
        }
        wakes
    }

    /// Show, every plugin's tray actions in registration order, then Quit.
    pub fn refresh_tray_menu(&self) {
        let item = |id: String, title: String| TrayItem { id, title, checkable: false, checked: false, visible: true, enabled: true };
        let mut items = vec![item(SHOW.into(), tr("Show"))];
        for slot in self.state.borrow().slots.iter().filter(|s| s.stopped.is_none()) {
            items.extend(slot.tray.iter().map(|a| TrayItem {
                id: format!("{}/{}", slot.info.name, a.id),
                title: a.title.clone(),
                checkable: a.checkable,
                checked: a.checked,
                visible: a.visible,
                enabled: true,
            }));
        }
        items.push(item(String::new(), String::new())); // a line above Quit
        items.push(item(QUIT.into(), tr("Quit")));
        self.with_tray(|t| t.set_items(&items));
    }

    pub fn refresh_tray_tip(&self) {
        let tip = {
            let st = self.state.borrow();
            let (streaming, camera_on) = (st.streams.streaming, !st.streams.camera_off);
            let mic = (streaming && st.mic.0).then_some(st.mic.1);
            (tooltip(streaming, camera_on, st.mic), streaming && camera_on, mic)
        };
        self.with_tray(|t| {
            t.set_tooltip(&tip.0);
            t.set_state(tip.1, tip.2);
        });
    }

    /// What was clicked in the tray since last asked: the icon toggles the window, the menu does what it says.
    pub fn poll_tray(self: &Rc<Self>) {
        if take_raise() {
            self.show_window();
        }
        loop {
            // The next one is only asked for once this one is done, so what it muted on arrival stays muted until then
            let mut click = None;
            self.with_tray(|t| click = t.poll_click());
            let Some(click) = click else { break };
            match click.as_str() {
                "" if self.ui.window().is_visible() => self.hide_window(),
                "" | SHOW => self.show_window(),
                QUIT => self.quit("The user quit from the tray"),
                id => {
                    let Some((plugin, action)) = id.split_once('/') else { continue };
                    let at = self.state.borrow().index(plugin);
                    if let Some(i) = at {
                        self.state.borrow_mut().call(i, |p, host| p.on_tray_action(host, action));
                    }
                    self.process();
                }
            }
        }
        self.refresh_tray_tip();
    }

    /// _tray_show: up, not minimized, in front.
    pub fn show_window(self: &Rc<Self>) {
        use slint::winit_030::WinitWindowAccessor;
        // After a start in the tray its marker is armed now: the first surface is made by the next line
        telescope_core::gpu_marker::rearm();
        if !self.ui.window().is_visible() {
            crate::asleep::wake(self);
        }
        let _ = self.ui.show();
        crate::frame::dress(&self.ui);
        self.ui.window().set_minimized(false);
        self.ui.window().with_winit_window(|w| w.focus_window());
        self.keep_on_screen();
        self.report_shown();
        self.reattach_children();
        self.housekeeping();
    }

    /// The windows open under this one go back under it: on Wayland they left it when its toplevel went with the window's hiding.
    pub(crate) fn reattach_children(&self) {
        if let Some(settings) = crate::settings::window() {
            crate::parent::attach(&settings, &self.ui);
        }
        for (_, _, open) in self.plugin_windows.borrow().iter() {
            crate::parent::attach(open, &self.ui);
        }
    }

    /// As it first opens: a window bigger than the screen's work area is cut down to it and one sticking out is moved in.
    fn keep_on_screen(&self) {
        if self.fitted.replace(true) {
            return;
        }
        crate::screen::keep_inside(&self.ui, &self.place);
    }

    /// Fits the window as for a screen that is not there (tests): a work area of this many physical pixels at this scale, the frame adding `frame`.
    /// Gives the inside it comes to, in physical pixels at that scale.
    pub fn fit_to_work_area(&self, area: (u32, u32), scale: f64, frame: (u32, u32)) -> (u32, u32) {
        crate::screen::fit_by_hand(&self.ui, &self.place, crate::screen::Area { x: 0, y: 0, width: area.0, height: area.1 }, scale, frame)
    }

    fn hide_window(&self) {
        crate::asleep::hiding(self);
        let _ = self.ui.hide();
        self.sync_preview_visibility();
        self.report_shown();
    }

    /// toggle_window: away if it's up and in front (into the tray, or minimized without one), else up.
    pub(crate) fn toggle_window(self: &Rc<Self>) {
        let w = self.ui.window();
        if w.is_visible() && !w.is_minimized() && self.state.borrow().window_active {
            if self.has_tray() {
                self.hide_window();
            } else {
                w.set_minimized(true);
                self.report_shown();
            }
        } else {
            self.show_again();
        }
    }

    fn show_again(self: &Rc<Self>) {
        let w = self.ui.window();
        if w.is_visible() && crate::input::on_wayland(w) {
            // Wayland has no call to bring a minimized window back and turns down a raise nobody clicked for: a window put up
            // again is a new one, which comes up in front, as from the tray
            let _ = self.ui.hide();
        }
        self.show_window();
    }

    /// The window has something to ask: up from the tray, or from being minimized.
    pub(crate) fn show_if_away(self: &Rc<Self>) {
        let w = self.ui.window();
        if !w.is_visible() || w.is_minimized() {
            self.show_again();
        }
    }

    /// start_hidden, for --minimized: in the tray, or minimized where there's none.
    pub fn start_hidden(self: &Rc<Self>) {
        if !self.has_tray() {
            let _ = self.ui.show();
            crate::frame::dress(&self.ui);
            self.ui.window().set_minimized(true);
            // A Mac makes the window once the event loop runs, not minimized
            #[cfg(target_os = "macos")]
            crate::screen::when_made(&self.ui, |w| Some(w.set_minimized(true)), |_, ()| ());
        } else {
            crate::asleep::starts_unseen();
        }
        self.report_shown();
        self.housekeeping();
    }

    /// _report_shown: the plugins hear whether the window is on screen (the tray and minimized both count as not).
    /// Whether that changed.
    pub fn report_shown(&self) -> bool {
        let w = self.ui.window();
        let shown = w.is_visible() && !w.is_minimized();
        let changed = {
            let mut st = self.state.borrow_mut();
            let changed = st.shown != Some(shown);
            st.shown = Some(shown);
            st.sync_idle();
            changed
        };
        if changed {
            if !shown {
                // A tip or bubble left up would keep its two heartbeat timers running for a window nobody sees
                crate::input::tips(&self.ui, "dismiss", &[]);
                let _ = self.ui.set_global_property("Peeks", "shown", slint_interpreter::Value::Bool(false));
            }
            self.state.borrow_mut().bus.emit(Event::WindowShown { shown });
            if !w.is_visible() && self.has_tray() {
                crate::window::with_window(crate::asleep::hidden);
            }
        }
        changed
    }

    pub(crate) fn wire_quit_question(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let _ = self.ui.set_callback("quit-answered", move |args| {
            if let Some(w) = weak.upgrade().filter(|_| args.first() == Some(&Value::Bool(true))) {
                w.quit("The user closed the window and chose to quit");
            }
            Value::Void
        });
    }

    /// Asks in the window, brought up if it's away. Later, since that can't be done inside its own close request.
    fn ask_to_quit(self: &Rc<Self>, streams: bool) {
        let text = if streams { tr("Quitting stops the stream to your apps.") } else { tr("Telescope can't start streaming while it's closed.") };
        let weak = Rc::downgrade(self);
        slint::Timer::single_shot(Duration::ZERO, move || {
            let Some(w) = weak.upgrade() else { return };
            w.show_if_away();
            let _ = w.ui.set_property("quit-text", Value::String(text.into()));
            if let Err(e) = w.ui.invoke("ask-quit", &[]) {
                log::error!("The question about quitting didn't open: {e}");
                w.quit("The user closed the window");
            }
        });
    }

    /// closeEvent: into the tray while something streams or a plugin keeps Telescope there (saying so the first time).
    /// Without a tray that asks before quitting. Else quit.
    pub fn close_requested(self: &Rc<Self>) -> slint::CloseRequestResponse {
        let (streams, keep) = {
            let st = self.state.borrow();
            (st.streams.streaming || st.streams.starting, st.streams.streaming || st.keep_in_tray)
        };
        let tray = self.has_tray();
        if !tray && (streams || keep) {
            self.ask_to_quit(streams);
            return slint::CloseRequestResponse::KeepWindowShown;
        }
        if !(tray && keep) {
            self.quit("The user closed the window");
            return slint::CloseRequestResponse::HideWindow;
        }
        let first = !std::mem::replace(&mut self.state.borrow_mut().tray_close_notified, true);
        if first {
            let streaming = self.state.borrow().streams.streaming;
            let body = if streaming { tr("Streaming continues in the background.") } else { tr("Streaming starts automatically when needed.") }
                + " " + &tr("Right-click the tray icon to quit.");
            self.state.borrow_mut().effects.push(Effect::Notify { title: tr("Telescope is still running"), body, urgent: false });
        }
        crate::asleep::hiding(self);
        // Hidden after this returns; the plugins hear it then
        let weak = Rc::downgrade(self);
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(w) = weak.upgrade() {
                w.sync_preview_visibility();
                w.report_shown();
                w.process();
            }
        });
        self.process();
        slint::CloseRequestResponse::HideWindow
    }

    /// _tray_quit: the event loop ends and run() shuts everything down.
    pub(crate) fn quit(&self, reason: &str) {
        log::info!("Quitting: {reason}");
        telescope_core::diagnostics::events().add("QUIT", reason);
        self.state.borrow_mut().tray_close_notified = true;
        self.end_event_loop();
    }

    /// The one way the window ends its event loop. on_closing runs first, so a launch queued behind the quit isn't told it was shown.
    pub(crate) fn end_event_loop(&self) {
        self.quitting.set(true);
        if let Some(closing) = self.opts.as_ref().and_then(|o| o.on_closing) {
            closing();
        }
        let _ = slint::quit_event_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_ending_telescope_waits_for_a_running_window_but_never_long() {
        let run = std::sync::Arc::new(Run::new());
        run.quit_and_wait(|| panic!("no event loop to ask yet"), Duration::from_secs(60));
        run.reached(Stage::Running);
        let started = std::time::Instant::now();
        run.quit_and_wait(|| (), Duration::from_millis(50));
        assert!(started.elapsed() >= Duration::from_millis(50), "a stuck window is given its time and left");
        let shut_down = std::sync::Arc::new(AtomicBool::new(false));
        let window = (run.clone(), shut_down.clone());
        run.quit_and_wait(move || drop(std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            window.1.store(true, Ordering::SeqCst);
            window.0.reached(Stage::Ended);
        })), Duration::from_secs(60));
        assert!(shut_down.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(30));
        run.quit_and_wait(|| panic!("it has quit already"), Duration::from_secs(60));
    }

    #[test]
    fn the_tray_tip_says_what_streams() {
        assert_eq!(tooltip(false, true, (true, false)), "Telescope");
        assert_eq!(tooltip(true, true, (false, false)), "Telescope: streaming the camera");
        assert_eq!(tooltip(true, true, (true, false)), "Telescope: streaming the camera and mic");
        assert_eq!(tooltip(true, true, (true, true)), "Telescope: streaming the camera, mic muted");
        assert_eq!(tooltip(true, false, (true, true)), "Telescope: streaming the mic, camera off (muted)");
        assert_eq!(tooltip(true, false, (true, false)), "Telescope: streaming the mic, camera off");
    }

    #[test]
    fn a_raise_before_the_event_loop_is_kept() {
        assert!(!take_raise());
        raise_with(|| false);
        assert!(take_raise());
        assert!(!take_raise(), "taken once");
        raise_with(|| true);
        assert!(!take_raise(), "one that went through isn't kept");
    }
}
