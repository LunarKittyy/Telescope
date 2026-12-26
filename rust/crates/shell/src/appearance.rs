//! Appearance: the options that scale or swap a design token (corners, text size, density, contrast, motion, tooltip timing). One value
//! is kept for the whole app, and every window of the app, as it is built or when the person changes it, gets it written to its own
//! Theme, Tips and Motion globals. The look and the card colours have their own calls (Effect::Look, Effect::PluginHues).

use crate::motion::{self, Motion};
use slint_interpreter::{ComponentHandle, ComponentInstance, Value};
use std::sync::Mutex;
use telescope_core::host::{Appearance, ContrastChoice, MotionChoice};

static CURRENT: Mutex<Option<Appearance>> = Mutex::new(None);

/// What the person picked (the defaults until they have).
pub fn current() -> Appearance {
    CURRENT.lock().ok().and_then(|a| *a).unwrap_or_default()
}

/// Remembers a new pick, for the windows made from now on.
pub fn store(appearance: Appearance) {
    if let Ok(mut current) = CURRENT.lock() {
        *current = Some(appearance);
    }
}

/// The motion that follows from a pick: the system's (or TELESCOPE_MOTION's) unless the person chose one.
pub fn motion_of(appearance: &Appearance) -> Motion {
    match appearance.motion {
        MotionChoice::System => motion::current(),
        MotionChoice::Full => Motion::Full,
        MotionChoice::Reduced => Motion::Reduced,
        MotionChoice::Off => Motion::Off,
    }
}

/// Whether the contrast is higher with this pick: the system's setting unless the person chose.
pub fn contrast_of(appearance: &Appearance) -> bool {
    match appearance.contrast {
        ContrastChoice::System => crate::contrast::current(),
        ContrastChoice::On => true,
        ContrastChoice::Off => false,
    }
}

/// Commands in this window wrap at their spaces only (CommandWell).
fn wire_commands(ui: &ComponentInstance) {
    let _ = ui.set_global_callback("CommandWords", "whole", |args| match args {
        [Value::String(command)] => Value::String(telescope_core::text::whole_words(command).into()),
        _ => Value::String(Default::default()),
    });
}

/// Tells a dialog that scrolls by itself where the control is that just got keyboard focus.
pub fn tell_revealed(ui: &ComponentInstance, y: f64, height: f64) {
    let _ = ui.set_global_property("Reveal", "y", Value::Number(y));
    let _ = ui.set_global_property("Reveal", "height", Value::Number(height));
    if let Ok(Value::Number(count)) = ui.get_global_property("Reveal", "count") {
        let _ = ui.set_global_property("Reveal", "count", Value::Number(count + 1.0));
    }
}

/// Writes what is picked into a window's globals.
pub fn apply_to(ui: &ComponentInstance, appearance: &Appearance) {
    let number = |value: f64| Value::Number(value);
    let _ = ui.set_global_property("Theme", "radius", number(appearance.radius()));
    let _ = ui.set_global_property("Theme", "body", number(appearance.body()));
    let _ = ui.set_global_property("Theme", "unit", number(appearance.unit()));
    let _ = ui.set_global_property("Theme", "contrast", Value::Bool(contrast_of(appearance)));
    let _ = ui.set_global_property("Tips", "delay", number(f64::from(appearance.tip_delay_ms)));
    let _ = ui.set_global_property("Tips", "warm", Value::Bool(appearance.tip_warm));
    let look = telescope_core::start::look(appearance.start);
    let _ = ui.set_global_property("StartArt", "look", Value::String(look.map_or("", |l| l.id).into()));
    let _ = ui.set_global_property("StartArt", "bare", Value::Bool(look.is_some_and(|l| l.bare)));
    motion::set(ui, motion_of(appearance));
}

/// A window just built starts as the app is.
pub fn apply(ui: &ComponentInstance) {
    apply_to(ui, &current());
    wire_commands(ui);
}

/// `apply` for a side window that's about to open. Its first picture is the settled one: nothing moves until that's drawn.
pub fn apply_opening(ui: &ComponentInstance) {
    apply(ui);
    let weak = ui.as_weak();
    let first = std::cell::Cell::new(true);
    let pace = Pace::default();
    let noted = ui.window().set_rendering_notifier(move |state, _| {
        if !matches!(state, slint::RenderingState::AfterRendering) {
            return;
        }
        if first.replace(false) {
            let_move(weak.clone());
        }
        if let Some(ui) = weak.upgrade() {
            pace.drawn(ui.window());
        }
    });
    if noted.is_ok() {
        motion::set(ui, Motion::Off);
    } else if UNTOLD.get() {
        keep_still(ui);
    }
}

/// Keeps a window that's being resized from drawing faster than the screen shows it. Pictures of one size wait in a short queue, but a new size starts an
/// empty one, so a fast computer would send many too many and then stand still until the screen has caught up.
#[derive(Default)]
pub struct Pace(std::cell::Cell<Option<slint::PhysicalSize>>);

impl Pace {
    /// A picture is about to be shown: after the first one of a new size the next waits until the screen has taken it (only Wayland can say so).
    pub fn drawn(&self, window: &slint::Window) {
        use slint::winit_030::WinitWindowAccessor;
        let size = window.size();
        if self.0.replace(Some(size)).is_some_and(|last| last != size) {
            window.with_winit_window(|w| w.pre_present_notify());
        }
    }
}

/// Lets a window that has just drawn its first picture move things, once that picture is done.
pub fn let_move(ui: slint::Weak<ComponentInstance>) {
    let_move_after(std::time::Duration::ZERO, ui);
}

thread_local! {
    /// The app's renderer can't tell when a picture is drawn (the processor's can't).
    static UNTOLD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The still opening of the app's window with such a renderer. Its side windows do the same from now on.
pub fn keep_still(ui: &ComponentInstance) {
    UNTOLD.set(true);
    motion::set(ui, Motion::Off);
    let_move_after(std::time::Duration::from_millis(300), ui.as_weak());
}

pub(crate) fn motion_now() -> Motion {
    motion_of(&current())
}

pub(crate) fn untold() -> bool {
    UNTOLD.get()
}

fn let_move_after(time: std::time::Duration, ui: slint::Weak<ComponentInstance>) {
    slint::Timer::single_shot(time, move || {
        if let Some(ui) = ui.upgrade() {
            motion::set(&ui, motion_now());
        }
    });
}
