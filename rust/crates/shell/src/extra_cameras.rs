//! Setting up the extra virtual cameras when a second stream needs one:
//! it takes a password, so it asks first, and what wanted a camera in the meantime starts once they're there.

use telescope_core::i18n::Fields;
use crate::window::{with_window, Window};
use slint::ComponentHandle;
use slint_interpreter::{ComponentInstance, Value as SValue};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use telescope_core::i18n::tr;
use telescope_core::output::{SetupAction, SetupResult, SETUP_CANCELLED};
use telescope_core::ui::{Issue, IssueAction, IssueDoes, Until};

const QUESTION: &str = r#"
import { Ask } from "shell/settings.slint";
import { Theme, Motion } from "@ui-kit/ui-kit.slint";
export { Theme, Motion }

export component SlotsQuestion inherits Window {
    in property <string> window-title;
    in property <string> text;
    in property <string> yes;
    callback answered(bool);
    title: window-title;
    width: 460px;
    height: 220px;
    background: Theme.ground;
    Ask {
        width: root.width;
        height: root.height;
        title: root.window-title;
        text: root.text;
        yes: root.yes;
        answered(yes) => { root.answered(yes); }
    }
}
"#;

#[derive(Default)]
pub(crate) struct SlotSetup {
    /// While the question is open or the cameras are being set up: the ids that start after.
    waiting: RefCell<Option<Vec<String>>>,
    /// The person said no, so a camera picked while nothing streams doesn't ask again: its place has a Set up button.
    refused: Cell<bool>,
    question: RefCell<Option<ComponentInstance>>,
    /// While the extra cameras are being removed nothing starts on one: the ids that asked for one meanwhile.
    removing: RefCell<Option<Vec<String>>>,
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

    fn cancel(&self) {
        *self.waiting.borrow_mut() = None;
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
        }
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
    }

    /// The same for a camera that was only picked: asked for once.
    pub(crate) fn ask_once_for_slots(self: &Rc<Self>) {
        if !self.streams.slots.refused.get() {
            self.set_up_slots(None);
        }
    }

    /// Whether this virtual camera is set up to stream to.
    pub(crate) fn slot_is_ready(&self, slot: u32) -> bool {
        // One that's going away isn't ready, and a stream only for the joined picture needs none
        slot == 0 || telescope_core::output::goes_nowhere(slot)
            || self.streams.slots.removing.borrow().is_none() && self.services.as_ref().is_some_and(|s| s.outputs.slots().iter().any(|x| x.slot == slot))
    }

    /// The question about more virtual cameras, while it's open.
    pub fn slots_question(&self) -> Option<ComponentInstance> {
        self.streams.slots.question.borrow().as_ref().map(|q| q.clone_strong())
    }

    fn ask_slots(self: &Rc<Self>) {
        let outputs = self.services.as_ref().map(|s| s.outputs.clone());
        let label = |slot| outputs.as_ref().map_or_else(String::new, |o| o.slot_label(slot));
        let last = outputs.as_ref().map_or(1, |o| o.max_slots().saturating_sub(1));
        let names = tr("{first} to {last}").field("first", label(1)).field("last", label(last));
        let asks = if cfg!(target_os = "linux") { tr("Your password is needed.") } else { tr("Windows asks for permission.") };
        let text = format!("{} {asks}", tr("To stream several cameras at the same time, Telescope adds more virtual cameras ({names}).").field("names", &names));
        let built = crate::compile::compile("slots-question.slint", QUESTION, Vec::new(), "SlotsQuestion").and_then(|d| crate::parent::make(&self.ui, || d.create()).map_err(|e| e.to_string()));
        let ui = match built {
            Ok(ui) => ui,
            Err(e) => {
                log::error!("The question about more virtual cameras didn't build: {e}");
                return self.streams.slots.cancel();
            }
        };
        // It is a window of its own, with a Theme of its own: it starts in the look the app is in, and later changes reach it (Effect::Look)
        for name in ["look", "own-hues"] {
            if let Ok(value) = self.ui.get_global_property("Theme", name) {
                let _ = ui.set_global_property("Theme", name, value);
            }
        }
        crate::appearance::apply_opening(&ui);
        let string = |t: &str| SValue::String(t.into());
        let _ = ui.set_property("window-title", string(&tr("Set up more virtual cameras")));
        let _ = ui.set_property("text", string(&text));
        let _ = ui.set_property("yes", string(&tr("OK")));
        let weak = Rc::downgrade(self);
        let _ = ui.set_callback("answered", move |args| {
            let yes = args.first() == Some(&SValue::Bool(true));
            if let Some(w) = weak.upgrade() {
                // After the callback returns: the window it came from goes
                slint::Timer::single_shot(std::time::Duration::ZERO, move || w.slots_answered(yes));
            }
            SValue::Void
        });
        let weak = Rc::downgrade(self);
        ui.window().on_close_requested(move || {
            if let Some(w) = weak.upgrade() {
                slint::Timer::single_shot(std::time::Duration::ZERO, move || w.slots_answered(false));
            }
            slint::CloseRequestResponse::HideWindow
        });
        crate::input::watch(&ui, |_, _| slint::winit_030::EventResult::Propagate);
        let _ = ui.show();
        crate::frame::dress(&ui);
        crate::parent::attach(&ui, &self.ui);
        // Windows opens an owned window in the corner
        let place = crate::screen::Placement::new(crate::screen::Limits::new((460.0, 220.0)));
        crate::screen::centre_over(&ui, &self.ui, &place);
        *self.streams.slots.question.borrow_mut() = Some(ui);
    }

    /// Nothing that waited for the extra cameras starts, now or with a banner's action of today when it's added some other day.
    fn slots_refused(&self) {
        self.streams.slots.refused.set(true);
        self.streams.flow.borrow_mut().slots_refused();
        for id in self.streams.slots.finish() {
            self.streams.flow.borrow_mut().forget_before(&id);
        }
    }

    fn slots_answered(self: &Rc<Self>, yes: bool) {
        let Some(question) = self.streams.slots.question.borrow_mut().take() else { return };
        let _ = question.hide();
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

    fn on_slots_ready(self: &Rc<Self>, result: SetupResult) {
        let focus = self.streams.flow.borrow().sessions.focus.clone();
        if let Some(focus) = focus {
            self.show_status(&focus);
        }
        if result.ok {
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
    use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
    use telescope_core::host::Look;
    use telescope_core::plugin::Plugin;

    fn look_of(ui: &ComponentInstance) -> SValue {
        ui.get_global_property("Theme", "look").unwrap()
    }

    #[test]
    fn the_question_opens_in_the_look_the_app_is_in_and_follows_a_change() {
        i_slint_backend_testing::init_no_event_loop();
        let dir = telescope_core::testing::scratch_dir("slots-question-look");
        let w = crate::window::build(ConfigFile::at(dir.join(CONFIG_FILENAME)), |_| Vec::<Box<dyn Plugin>>::new(), None, None).unwrap();
        w.state.borrow_mut().effects.push(crate::shell::Effect::Look(Look::Light));
        w.process();
        w.set_up_slots(Some("b"));
        let question = w.slots_question().expect("the question is up");
        assert_eq!(look_of(&question), SValue::Number(Look::Light.index() as f64), "it starts in the app's look");
        w.state.borrow_mut().effects.push(crate::shell::Effect::Look(Look::Oled));
        w.process();
        assert_eq!(look_of(&question), SValue::Number(Look::Oled.index() as f64), "and takes a later change");
        w.slots_answered(false);
    }

    #[test]
    fn the_question_follows_the_motion_setting_like_every_other_window() {
        i_slint_backend_testing::init_no_event_loop();
        let dir = telescope_core::testing::scratch_dir("slots-question-motion");
        let w = crate::window::build(ConfigFile::at(dir.join(CONFIG_FILENAME)), |_| Vec::<Box<dyn Plugin>>::new(), None, None).unwrap();
        w.set_up_slots(Some("b"));
        let question = w.slots_question().expect("the question is up");
        let reduced = question.get_global_property("Motion", "reduced").expect("its Motion is reachable");
        assert_eq!(reduced, SValue::Bool(crate::motion::current() != crate::motion::Motion::Full), "it starts in the mode the app is in");
        w.slots_answered(false);
    }

    #[test]
    fn whoever_asks_while_the_cameras_are_set_up_waits_behind_the_first() {
        let setup = SlotSetup::default();
        assert!(setup.want(Some("b")), "the first one asks");
        assert!(!setup.want(Some("c")));
        assert_eq!(setup.finish(), ["b", "c"]);
        assert!(setup.want(Some("d")), "and after that it can ask again");
        setup.cancel();
        assert!(setup.want(Some("e")));
    }
}
