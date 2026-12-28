//! Setting up the extra virtual cameras when a second stream needs one:
//! it takes a password, so it asks first, and what wanted a camera in the meantime starts once they're there.

use telescope_core::i18n::Fields;
use crate::window::{with_window, Window};
use slint_interpreter::Value as SValue;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use telescope_core::i18n::tr;
use telescope_core::output::{SetupAction, SetupResult, SETUP_CANCELLED};
use telescope_core::ui::{Issue, IssueAction, IssueDoes, Until};

/// What the system asks before virtual cameras are added.
pub(crate) fn system_asks() -> String {
    if cfg!(target_os = "linux") { tr("Your password is needed.") } else { tr("Windows asks for permission.") }
}

#[derive(Default)]
pub(crate) struct SlotSetup {
    /// While the question is open or the cameras are being set up: the ids that start after.
    waiting: RefCell<Option<Vec<String>>>,
    /// The person said no, so a camera picked while nothing streams doesn't ask again: its place has a Set up button.
    refused: Cell<bool>,
    /// The question is up in the window.
    asking: Cell<bool>,
    /// Why they couldn't be set up last time, which the places in the Cameras window say since they cover the banner.
    pub(crate) failed: RefCell<Option<String>>,
    /// While the extra cameras are being removed nothing starts on one: the ids that asked for one meanwhile.
    removing: RefCell<Option<Vec<String>>>,
    /// What was asked of a virtual camera that isn't there yet and changed nothing so far, the last thing for each: done once it is.
    after: RefCell<Vec<(u32, Rc<dyn Fn(&Rc<Window>)>)>>,
}

impl SlotSetup {
    /// An extra camera is wanted, by source_id if that starts after; true when that's the first and it's time to ask.
    fn want(&self, source_id: Option<&str>) -> bool {
        let mut waiting = self.waiting.borrow_mut();
        match waiting.as_mut() {
            Some(ids) => {
                ids.extend(source_id.map(String::from));
                false
            }
            None => {
                *waiting = Some(source_id.map(String::from).into_iter().collect());
                true
            }
        }
    }

    /// The question is open or the setup runs.
    pub(crate) fn setting_up(&self) -> bool {
        self.waiting.borrow().is_some()
    }

    /// source_id isn't started once the cameras are ready. Whether it was to.
    pub(crate) fn forget(&self, source_id: &str) -> bool {
        let mut waited = false;
        for queue in [&self.waiting, &self.removing] {
            if let Some(ids) = queue.borrow_mut().as_mut() {
                waited |= ids.iter().any(|id| id == source_id);
                ids.retain(|id| id != source_id);
            }
        }
        waited
    }

    /// Everything was stopped: the setup or removal goes on, and nothing starts after it.
    pub(crate) fn forget_all(&self) {
        for queue in [&self.waiting, &self.removing] {
            if let Some(ids) = queue.borrow_mut().as_mut() {
                ids.clear();
            }
        }
    }

    fn finish(&self) -> Vec<String> {
        self.waiting.borrow_mut().take().unwrap_or_default()
    }
}

impl Window {
    /// Sets up the extra cameras (asking first), and starts source_id after if there is one. Already under way: it goes after the others.
    pub(crate) fn set_up_slots(self: &Rc<Self>, source_id: Option<&str>) {
        if let Some(after) = self.streams.slots.removing.borrow_mut().as_mut() {
            return after.extend(source_id.map(String::from));
        }
        if self.streams.slots.want(source_id) {
            self.ask_slots();
        } else if self.asks_for_slots() {
            self.show_question(false);
        }
    }

    /// The same for a change in the Cameras window that has to wait for this virtual camera.
    pub(crate) fn once_set_up(self: &Rc<Self>, slot: u32, does: impl Fn(&Rc<Window>) + 'static) {
        let mut after = self.streams.slots.after.borrow_mut();
        after.retain(|(other, _)| *other != slot);
        after.push((slot, Rc::new(does)));
        drop(after);
        self.set_up_slots(None);
    }

    /// The extra cameras are about to be removed, off this thread; `extras_removed` ends it.
    pub(crate) fn removing_extras(&self) {
        self.streams.slots.removing.borrow_mut().get_or_insert_default();
    }

    /// They are gone, or weren't removed after all: what asked for one meanwhile starts, or asks for them again.
    pub(crate) fn extras_removed(self: &Rc<Self>) {
        let after = self.streams.slots.removing.borrow_mut().take().unwrap_or_default();
        self.with_flow(move |flow, host| {
            flow.announce_idle_outputs(host, &[]);
            after.iter().for_each(|id| flow.start_next_to(host, id));
        });
        // Each asks for them again
        let waited = std::mem::take(&mut *self.streams.slots.after.borrow_mut());
        waited.into_iter().for_each(|(_, does)| does(self));
    }

    /// The same for a camera that was only picked: asked for once.
    pub(crate) fn ask_once_for_slots(self: &Rc<Self>) {
        if !self.streams.slots.refused.get() {
            self.set_up_slots(None);
        }
    }

    /// Whether this virtual camera is set up to stream to.
    pub(crate) fn slot_is_ready(&self, slot: u32) -> bool {
        // One that's going away isn't ready. A stream only for the joined picture needs none, nor does any where the system has none (macOS)
        slot == 0 || telescope_core::output::goes_nowhere(slot) || self.services.as_ref().is_some_and(|s| !s.outputs.available())
            || self.streams.slots.removing.borrow().is_none() && self.services.as_ref().is_some_and(|s| s.outputs.slots().iter().any(|x| x.slot == slot))
    }

    /// Whether the question about more virtual cameras is up.
    pub fn asks_for_slots(&self) -> bool {
        self.streams.slots.asking.get()
    }

    pub(crate) fn wire_slots(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let _ = self.ui.set_callback("slots-answered", move |args| {
            let yes = args.first() == Some(&SValue::Bool(true));
            if let Some(w) = weak.upgrade() {
                // After the callback returns: a camera may start in the window it came from
                slint::Timer::single_shot(std::time::Duration::ZERO, move || w.slots_answered(yes));
            }
            SValue::Void
        });
    }

    fn ask_slots(self: &Rc<Self>) {
        let outputs = self.services.as_ref().map(|s| s.outputs.clone());
        let label = |slot| outputs.as_ref().map_or_else(String::new, |o| o.slot_label(slot));
        let last = outputs.as_ref().map_or(1, |o| o.max_slots().saturating_sub(1));
        let names = tr("{first} to {last}").field("first", label(1)).field("last", label(last));
        let text = format!("{} {}", tr("To stream several cameras at the same time, Telescope adds more virtual cameras ({names}).").field("names", &names), system_asks());
        let _ = self.ui.set_property("slots-text", SValue::String(text.into()));
        self.streams.slots.asking.set(true);
        self.show_question(true);
    }

    /// Puts the question up, or just the window it is in. Later, since a start that asks still holds the streams, which a window coming up looks at.
    fn show_question(self: &Rc<Self>, open: bool) {
        let weak = Rc::downgrade(self);
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let Some(w) = weak.upgrade().filter(|w| w.asks_for_slots()) else { return };
            w.show_if_away();
            if let Some(Err(e)) = open.then(|| w.ui.invoke("ask-slots", &[])) {
                log::error!("The question about more virtual cameras didn't open: {e}");
                w.streams.slots.asking.set(false);
                w.slots_refused();
            }
        });
    }

    /// Nothing that waited for the extra cameras starts, now or with a banner's action of today when it's added some other day.
    fn slots_refused(&self) {
        self.streams.slots.refused.set(true);
        self.streams.slots.after.borrow_mut().clear();
        self.streams.flow.borrow_mut().slots_refused();
        for id in self.streams.slots.finish() {
            self.streams.flow.borrow_mut().forget_before(&id);
        }
    }

    fn slots_answered(self: &Rc<Self>, yes: bool) {
        if !self.streams.slots.asking.replace(false) {
            return;
        }
        let Some(outputs) = self.services.as_ref().map(|s| s.outputs.clone()).filter(|_| yes) else {
            return self.slots_refused();
        };
        self.set_status(&tr("Setting up more virtual cameras…"), "dim");
        std::thread::spawn(move || {
            let run = || outputs.set_up(SetupAction::AddSlots, &|_| {});
            // Still reports back, so the next camera picked can try again
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|_| {
                log::error!("Setting up more virtual cameras failed");
                SetupResult { ok: false, message: tr("Couldn't add more virtual cameras"), command: None }
            });
            let _ = slint::invoke_from_event_loop(move || with_window(|w| w.on_slots_ready(result)));
        });
    }

    /// For the scenes: more virtual cameras couldn't be set up.
    pub(crate) fn pretend_slots_failed(self: &Rc<Self>) {
        let message = format!("{} {}", tr("Close {apps} and try again.").field("apps", "OBS"), tr("The v4l2loopback on this computer can only change its cameras while nothing uses them."));
        self.on_slots_ready(SetupResult { ok: false, message, command: None });
    }

    fn on_slots_ready(self: &Rc<Self>, result: SetupResult) {
        let focus = self.streams.flow.borrow().sessions.focus.clone();
        match focus {
            Some(focus) => self.show_status(&focus),
            None => self.set_status(&tr("Not streaming"), "dim"),
        }
        *self.streams.slots.failed.borrow_mut() = (!result.ok && result.message != SETUP_CANCELLED).then(|| result.message.clone());
        if result.ok {
            // First, so what starts now goes where its camera is by then
            let waited = std::mem::take(&mut *self.streams.slots.after.borrow_mut());
            waited.into_iter().filter(|(slot, _)| self.slot_is_ready(*slot)).for_each(|(_, does)| does(self));
            let waiting = self.streams.slots.finish();
            self.state.borrow_mut().banners.clear(Some("vcam"), None);
            self.with_flow(move |flow, host| flow.slots_ready(host, waiting));
            return;
        }
        self.slots_refused();
        if result.message != SETUP_CANCELLED {
            let command = result.command.unwrap_or_default();
            let actions = (!command.is_empty()).then(|| IssueAction { label: tr("Copy command"), does: IssueDoes::OpenUrl { url: crate::host::copy_url(&command) } });
            self.state.borrow_mut().banners.show("vcam", Issue {
                title: tr("Couldn't add more virtual cameras"), text: result.message, actions: actions.into_iter().collect(),
                kind: "warn".into(), details: command, tell_dismiss: false,
            }, Until::Connected);
        }
        self.process();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::ComponentHandle;
    use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
    use telescope_core::plugin::Plugin;

    fn window(name: &str) -> Rc<Window> {
        i_slint_backend_testing::init_no_event_loop();
        let dir = telescope_core::testing::scratch_dir(name);
        crate::window::build(ConfigFile::at(dir.join(CONFIG_FILENAME)), |_| Vec::<Box<dyn Plugin>>::new(), None, None).unwrap()
    }

    #[test]
    fn a_question_that_comes_while_the_window_is_in_the_tray_brings_it_up() {
        let w = window("slots-question-tray");
        let later = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
        assert!(!w.ui.window().is_visible());
        w.set_up_slots(Some("b"));
        later();
        assert!(w.ui.window().is_visible() && w.asks_for_slots());
        let _ = w.ui.hide();
        w.set_up_slots(Some("c"));
        later();
        assert!(w.ui.window().is_visible(), "and again for the next camera, which waits for the same answer");
        w.slots_answered(false);
        assert!(!w.asks_for_slots());
    }

    /// The question is in the window as a dialog, named once, and a no by Escape leaves nothing behind.
    #[test]
    fn the_question_is_a_dialog_of_the_window_and_escape_is_a_no() {
        let w = window("slots-question-dialog");
        w.ui.window().set_size(slint::LogicalSize::new(700.0, 500.0));
        w.ui.show().unwrap();
        let title = tr("Set up more virtual cameras");
        let named = || i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w.ui, &title).count();
        assert_eq!(named(), 0);
        w.set_up_slots(Some("b"));
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(500));
        assert_eq!(named(), 1);
        for text in [tr("OK"), tr("Cancel")] {
            assert_eq!(i_slint_backend_testing::ElementHandle::find_by_accessible_label(&w.ui, &text).count(), 1, "{text}");
        }
        w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(500));
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(500));
        assert!(named() == 0 && !w.asks_for_slots() && w.streams.slots.refused.get());
    }

    /// Shift+Tab goes from the title round to the last button, OK, and from there to Cancel.
    #[test]
    fn shift_tab_walks_the_question_backwards() {
        let w = window("slots-question-back");
        w.ui.window().set_size(slint::LogicalSize::new(700.0, 500.0));
        w.ui.show().unwrap();
        w.set_up_slots(Some("b"));
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(500));
        for key in [slint::platform::Key::Backtab, slint::platform::Key::Backtab, slint::platform::Key::Return] {
            w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.into() });
            w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: key.into() });
        }
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(500));
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(500));
        assert!(!w.asks_for_slots() && w.streams.slots.refused.get());
    }

    #[test]
    fn whoever_asks_while_the_cameras_are_set_up_waits_behind_the_first() {
        let setup = SlotSetup::default();
        assert!(setup.want(Some("b")), "the first one asks");
        assert!(!setup.want(Some("c")));
        assert_eq!(setup.finish(), ["b", "c"]);
        assert!(setup.want(Some("d")), "and after that it can ask again");
        setup.finish();
        assert!(setup.want(Some("e")));
    }
}
