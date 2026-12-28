//! What a window's input says that Slint doesn't act on by itself. Slint's winit backend ignores the pointer leaving while
//! a button is down, so a release that never arrives leaves a drag stuck to the cursor until the next click; the focus
//! rings show only after keys; and a click outside a text box has to take the focus from it. Every window goes through watch().

use i_slint_core::item_tree::{ItemRc, ParentItemTraversalMode};
use i_slint_core::items::{Clip, ContextMenu, Flickable, FocusReason, FocusScope, TextInput};
use i_slint_core::lengths::LogicalRect;
use i_slint_core::window::WindowInner;
use slint::winit_030::winit::event::{ElementState, TouchPhase, WindowEvent};
use slint::winit_030::winit::keyboard::{Key, NamedKey};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, LogicalPosition};
use slint_interpreter::{ComponentInstance, Value};
use std::cell::Cell;

/// What the pointer did, for telling whether a press has lost its release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    Pressed,
    Released,
    /// It moved, and the system says whether a button is down where it can (None on Wayland).
    Moved { button_down: Option<bool> },
    /// It left the window. Wayland sends this during a press only when the press has been taken away, elsewhere it's a drag going past the edge.
    Left { taken: bool },
    /// The window lost the keyboard while the press was on (Alt+Tab, the compositor took over).
    Unfocused,
}

/// How many moves with no button down say a press is lost. macOS sends one of its own just ahead of every release.
const MOVES_TO_LOSE: u8 = if cfg!(target_os = "macos") { 2 } else { 1 };

/// Follows the left button. seen is true for the event that shows a press won't get its release.
#[derive(Default)]
pub struct Press {
    held: Cell<bool>,
    /// Moves in a row that found no button down.
    up_moves: Cell<u8>,
}

impl Press {
    pub fn seen(&self, event: Pointer) -> bool {
        match event {
            Pointer::Moved { button_down: Some(false) } => self.up_moves.set(self.up_moves.get().saturating_add(1)),
            Pointer::Pressed | Pointer::Moved { .. } => self.up_moves.set(0),
            _ => {}
        }
        let lost = self.held.get() && match event {
            Pointer::Moved { button_down } => button_down == Some(false) && self.up_moves.get() >= MOVES_TO_LOSE,
            Pointer::Left { taken } => taken,
            Pointer::Unfocused => true,
            Pointer::Pressed | Pointer::Released => false,
        };
        match event {
            Pointer::Pressed => self.held.set(true),
            Pointer::Released => self.held.set(false),
            _ if lost => self.held.set(false),
            _ => {}
        }
        lost
    }

    pub fn held(&self) -> bool {
        self.held.get()
    }
}

/// Ends whatever the press was holding: every TouchArea under it gets a cancel and lets the mouse go.
pub fn end_press(window: &slint::Window) {
    window.dispatch_event(slint::platform::WindowEvent::PointerExited);
}

/// Tells the window's `Tips` something that happened (where the pointer is, a press, a change). A window that doesn't export `Tips` has no tips to tell,
/// and one that's put away isn't built again for them.
pub fn tips(ui: &ComponentInstance, what: &str, args: &[Value]) {
    if !ui.is_asleep() {
        let _ = ui.invoke_global("Tips", what, args);
    }
}

/// A key that moves the focus: from here on the rings show.
pub fn focus_key(ui: &ComponentInstance) {
    let _ = ui.set_global_property("KeyFocus", "keyboard", Value::Bool(true));
}

/// Before a key: a window whose focused control is gone hears no key at all, so the focus goes home first.
pub fn keep_focus(ui: &ComponentInstance) {
    let inner = WindowInner::from_pub(ui.window());
    let lost = !inner.focus_item.borrow().upgrade().is_some_and(|item| item.is_visible());
    if lost && inner.active_popups().is_empty() {
        let _ = ui.invoke("focus-home", &[]);
    }
}

/// A press at this place in the window: the rings go, and a text box the press is outside of lets go of the focus, so what
/// was typed gets applied. Before the press reaches the window, which may hand the focus on to what was clicked.
pub fn pressed_at(ui: &ComponentInstance, at: LogicalPosition) {
    let _ = ui.set_global_property("KeyFocus", "keyboard", Value::Bool(false));
    if outside_text_box(ui.window(), at) {
        let _ = ui.invoke("focus-home", &[]);
    }
}

fn outside_text_box(window: &slint::Window, at: LogicalPosition) -> bool {
    let inner = WindowInner::from_pub(window);
    if !inner.text_input_focused() || !inner.active_popups().is_empty() {
        return false;
    }
    let Some(item) = inner.focus_item.borrow().upgrade() else { return false };
    let size = item.geometry().size;
    let corner = item.map_to_window(i_slint_core::lengths::LogicalPoint::default());
    let (x, y) = (at.x - corner.x, at.y - corner.y);
    !(x >= 0.0 && y >= 0.0 && x < size.width && y < size.height)
}

/// Where the control with the keyboard focus is in the window (x, y, width, height), for tests that follow Tab round.
pub fn focused_box(ui: &ComponentInstance) -> Option<(f32, f32, f32, f32)> {
    let item = WindowInner::from_pub(ui.window()).focus_item.borrow().upgrade()?;
    let (corner, size) = (item.map_to_window(i_slint_core::lengths::LogicalPoint::default()), item.geometry().size);
    Some((corner.x, corner.y, size.width, size.height))
}

/// What a window does itself with a key no plugin took: F6 goes from card to card (Shift+F6 back), and the menu key or Shift+F10 opens the
/// menu a right-click on the focused control would.
pub fn window_key(ui: &ComponentInstance, key: &telescope_core::ui::KeyInput) -> bool {
    use slint::platform::Key;
    let is = |k: Key| key.text == slint::SharedString::from(k).as_str();
    if key.released || key.modal || key.ctrl || key.alt || key.meta {
        return false;
    }
    if is(Key::F6) {
        focus_key(ui);
        next_card(ui, key.shift);
        return true;
    }
    (is(Key::Menu) || is(Key::F10) && key.shift) && open_menu(ui)
}

/// The focus goes to the next card or banner after the one it is in, and past the last one back to the top of the window.
fn next_card(ui: &ComponentInstance, back: bool) {
    use i_slint_core::accessibility::AccessibleStringProperty;
    use i_slint_core::item_tree::ParentItemTraversalMode;
    let inner = WindowInner::from_pub(ui.window());
    let mut cards = Vec::new();
    ItemRc::new_root(inner.component()).visit_descendants(|item| {
        if item.geometry().size.height >= 1.0 && item.accessible_string_property(AccessibleStringProperty::Id).is_some_and(|id| id == "card" || id == "banner") {
            cards.push(item.clone());
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    let inside = || std::iter::successors(inner.focus_item.borrow().upgrade(), |i| i.parent_item(ParentItemTraversalMode::StopAtPopups)).find_map(|i| cards.iter().position(|c| *c == i));
    let at = inside();
    let order: Vec<usize> = if back { (0..at.unwrap_or(cards.len())).rev().collect() } else { (at.map_or(0, |at| at + 1)..cards.len()).collect() };
    for to in order {
        inner.set_focus_item(&cards[to], true, FocusReason::TabNavigation);
        // A card with nothing to use, or one that isn't shown, passes the focus on to the next
        if inside() == Some(to) {
            return;
        }
    }
    let _ = ui.invoke("focus-home", &[]);
    ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::Tab.into() });
}

/// The focus goes to the first control of the card with this title.
pub fn focus_card(ui: &ComponentInstance, title: &str) {
    use i_slint_core::accessibility::AccessibleStringProperty as Is;
    let inner = WindowInner::from_pub(ui.window());
    let card = ItemRc::new_root(inner.component()).visit_descendants(|item| {
        let says = |what: Is, text: &str| item.accessible_string_property(what).is_some_and(|t| t == text);
        if says(Is::Id, "card") && says(Is::Label, title) { std::ops::ControlFlow::Break(item.clone()) } else { std::ops::ControlFlow::Continue(()) }
    });
    if let Some(card) = card {
        inner.set_focus_item(&card, true, FocusReason::TabNavigation);
    }
}

/// Where an item is in its window.
fn place(item: &ItemRc) -> LogicalRect {
    LogicalRect::new(item.map_to_window(item.geometry().origin), item.geometry().size)
}

/// The focus goes to the first control in this part of the window, as Tab would.
pub fn focus_in(ui: &ComponentInstance, area: LogicalRect) {
    let inner = WindowInner::from_pub(ui.window());
    let first = ItemRc::new_root(inner.component()).visit_descendants(|item| {
        let takes_focus = item.downcast::<FocusScope>().is_some_and(|f| f.as_pin_ref().enabled() && f.as_pin_ref().focus_on_tab_navigation()) || item.downcast::<TextInput>().is_some_and(|t| t.as_pin_ref().enabled());
        if takes_focus && item.is_visible() && area.contains(place(item).center()) { std::ops::ControlFlow::Break(item.clone()) } else { std::ops::ControlFlow::Continue(()) }
    });
    if let Some(first) = first {
        focus_key(ui);
        inner.set_focus_item(&first, true, FocusReason::TabNavigation);
    }
}

/// Ctrl+F, the search of the settings from either window.
pub fn is_find(key: &telescope_core::ui::KeyInput) -> bool {
    key.ctrl && !(key.alt || key.shift || key.meta || key.released || key.modal) && key.text.eq_ignore_ascii_case("f")
}

/// Whether nothing around an item that scrolls or clips hides it at this point: a card scrolled away lies behind the status bar.
fn in_sight(item: &ItemRc, at: i_slint_core::lengths::LogicalPoint) -> bool {
    let parents = std::iter::successors(item.parent_item(ParentItemTraversalMode::StopAtPopups), |i| i.parent_item(ParentItemTraversalMode::StopAtPopups));
    parents.filter(|i| i.downcast::<Flickable>().is_some() || i.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip())).all(|i| place(&i).contains(at))
}

/// Opens the menu a right click on the control with the focus would, under the control. False when it has none.
fn open_menu(ui: &ComponentInstance) -> bool {
    let inner = WindowInner::from_pub(ui.window());
    let Some(focused) = inner.focus_item.borrow().upgrade() else { return false };
    let control = place(&i_slint_core::accessibility::nearest_accessible_item(focused));
    let mut found = None;
    ItemRc::new_root(inner.component()).visit_descendants(|item| {
        if let Some(menu) = item.downcast::<ContextMenu>().filter(|m| m.as_pin_ref().enabled()) {
            let area = place(item);
            if area.contains(control.center()) && in_sight(item, control.center()) && found.as_ref().is_none_or(|(least, _)| area.area() <= *least) {
                found = Some((area.area(), (menu, control.max_y() - area.min_y())));
            }
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    let Some((_, (menu, below))) = found else { return false };
    focus_key(ui);
    menu.as_pin_ref().show.call(&(LogicalPosition::new(0.0, below),));
    true
}

/// Whether Wayland carries this window, where leaving during a press means the press is gone.
pub(crate) fn on_wayland(window: &slint::Window) -> bool {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    window.with_winit_window(|w| w.window_handle().is_ok_and(|h| matches!(h.as_raw(), RawWindowHandle::Wayland(_)))).unwrap_or(false)
}

/// Whether the system has a mouse button down, where it can be asked.
#[cfg(windows)]
pub(crate) fn button_down(_window: &slint::Window) -> Option<bool> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    // Both, since these are the physical buttons and the system can have them swapped
    // SAFETY: takes a key code and answers a number
    let down = |key: i32| unsafe { GetAsyncKeyState(key) } < 0;
    Some(down(VK_LBUTTON.0 as i32) || down(VK_RBUTTON.0 as i32))
}

#[cfg(target_os = "macos")]
pub(crate) fn button_down(_window: &slint::Window) -> Option<bool> {
    Some(mac_button_down())
}

/// Whether macOS has the left or right button down, in any program. Asking needs no permission.
#[cfg(target_os = "macos")]
fn mac_button_down() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    }
    // State 0 is the combined state of the session; buttons 0 and 1 are left and right
    // SAFETY: both arguments are values the API defines and it only reads
    unsafe { CGEventSourceButtonState(0, 0) || CGEventSourceButtonState(0, 1) }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn button_down(window: &slint::Window) -> Option<bool> {
    use slint::winit_030::winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use x11_dl::xlib;
    thread_local! {
        static XLIB: Option<xlib::Xlib> = xlib::Xlib::open().ok();
    }
    window.with_winit_window(|w| {
        let RawWindowHandle::Xlib(handle) = w.window_handle().ok()?.as_raw() else { return None };
        let RawDisplayHandle::Xlib(display) = w.display_handle().ok()?.as_raw() else { return None };
        let display = display.display?.as_ptr() as *mut xlib::Display;
        XLIB.with(|x| {
            let x = x.as_ref()?;
            let (mut root, mut child, mut root_x, mut root_y, mut win_x, mut win_y, mut mask) = (0, 0, 0, 0, 0, 0, 0);
            // SAFETY: the display and window are winit's, alive while `window` is borrowed, and every out-pointer is a local of its type
            let same_screen = unsafe { (x.XQueryPointer)(display, handle.window, &mut root, &mut child, &mut root_x, &mut root_y, &mut win_x, &mut win_y, &mut mask) };
            (same_screen != 0).then_some(mask & (xlib::Button1Mask | xlib::Button2Mask | xlib::Button3Mask) != 0)
        })
    }).flatten()
}

thread_local! {
    /// When a window was last touched (a pointer, a key, a focus or size change).
    static TOUCHED: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    /// Whether the main window's timer is on its slow idle pace, so the first touch can speed it up at once.
    static LAZY: Cell<bool> = const { Cell::new(false) };
}

/// How long after a touch the window's timer stays quick, for what a touch sets going (a pop-out opening, a pick).
const AFTER_TOUCH: std::time::Duration = std::time::Duration::from_secs(2);

/// A window was touched: its timer goes to the quick pace now if it was on the slow one.
pub fn touch() {
    TOUCHED.set(Some(std::time::Instant::now()));
    if LAZY.replace(false) {
        let _ = slint::invoke_from_event_loop(|| crate::window::with_window(|w| w.sync_preview_visibility()));
    }
}

pub(crate) fn touched_lately() -> bool {
    TOUCHED.get().is_some_and(|at| at.elapsed() < AFTER_TOUCH)
}

pub(crate) fn set_lazy(lazy: bool) {
    LAZY.set(lazy);
}

/// Watches a window's input, then gives each event to `then` (a window has one winit filter, so the others hang off this).
pub fn watch(ui: &ComponentInstance, mut then: impl FnMut(&slint::Window, &WindowEvent) -> EventResult + 'static) {
    set_room(ui, ui.window().size().to_logical(ui.window().scale_factor()));
    let weak = ui.as_weak();
    let press = Press::default();
    let cursor = Cell::new(LogicalPosition::default());
    let refused = Cell::new(false);
    ui.window().on_winit_window_event(move |window, event| {
        if matches!(event, WindowEvent::MouseInput { .. } | WindowEvent::CursorMoved { .. } | WindowEvent::CursorEntered { .. } | WindowEvent::MouseWheel { .. }
            | WindowEvent::KeyboardInput { .. } | WindowEvent::Touch(_) | WindowEvent::Focused(_) | WindowEvent::Resized(_)) {
            touch();
        }
        if matches!(event, WindowEvent::RedrawRequested) {
            weak.upgrade().iter().for_each(crate::asleep::drawing);
        }
        match event {
            WindowEvent::KeyboardInput { .. } => { weak.upgrade().inspect(|ui| crate::steady::of(ui).acted()); }
            WindowEvent::Touch(touch) => {
                let down = matches!(touch.phase, TouchPhase::Started | TouchPhase::Moved);
                weak.upgrade().inspect(|ui| crate::steady::of(ui).pressed(down));
            }
            _ => {}
        }
        let steady = weak.upgrade().map(|ui| (crate::steady::of(&ui), ui));
        if let Some((steady, ui)) = steady.filter(|_| matches!(event, WindowEvent::RedrawRequested | WindowEvent::CursorMoved { .. } | WindowEvent::CursorLeft { .. }
            | WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } | WindowEvent::Resized(_))) {
            steady.keep(&ui);
            match event {
                WindowEvent::CursorMoved { position, .. } => {
                    let at = position.to_logical::<f32>(window.scale_factor() as f64);
                    steady.pointer_at(Some(LogicalPosition::new(at.x, at.y)));
                }
                WindowEvent::CursorLeft { .. } => {
                    steady.pointer_at(None);
                    steady.keep(&ui);
                }
                WindowEvent::MouseInput { state: ElementState::Pressed, .. } if steady.refuses() => {
                    refused.set(true);
                    return EventResult::PreventDefault;
                }
                WindowEvent::MouseInput { state: ElementState::Released, .. } if refused.take() => return EventResult::PreventDefault,
                WindowEvent::MouseInput { state, .. } => steady.pressed(*state == ElementState::Pressed),
                WindowEvent::MouseWheel { .. } | WindowEvent::Resized(_) => steady.person_moved(&ui),
                _ => {}
            }
        }
        let pointer = match event {
            WindowEvent::MouseInput { state: ElementState::Pressed, .. } => {
                if let Some(ui) = weak.upgrade() {
                    pressed_at(&ui, cursor.get());
                    tips(&ui, "cool", &[]);
                }
                Some(Pointer::Pressed)
            }
            WindowEvent::MouseInput { state: ElementState::Released, .. } => Some(Pointer::Released),
            WindowEvent::CursorMoved { position, .. } => {
                let at = position.to_logical::<f32>(window.scale_factor() as f64);
                cursor.set(LogicalPosition::new(at.x, at.y));
                if let Some(ui) = weak.upgrade() {
                    tips(&ui, "moved", &[Value::Number(at.x as f64), Value::Number(at.y as f64)]);
                }
                Some(Pointer::Moved { button_down: if press.held() { button_down(window) } else { None } })
            }
            WindowEvent::CursorLeft { .. } => {
                // Past a lost press Slint has its pressed flag up and skips this, so it's said here
                if !press.held() {
                    window.dispatch_event(slint::platform::WindowEvent::PointerExited);
                }
                Some(Pointer::Left { taken: on_wayland(window) })
            }
            WindowEvent::MouseWheel { .. } => {
                if let Some(ui) = weak.upgrade() {
                    tips(&ui, "cool", &[]);
                }
                None
            }
            WindowEvent::Focused(false) => {
                // The window's own timer is what notices that none of Telescope's windows is in front
                visibility_changed();
                Some(Pointer::Unfocused)
            }
            WindowEvent::Focused(true) => {
                visibility_changed();
                None
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if matches!(&event.logical_key, Key::Named(NamedKey::Tab | NamedKey::ArrowUp | NamedKey::ArrowDown | NamedKey::ArrowLeft | NamedKey::ArrowRight)) {
                    if let Some(ui) = weak.upgrade() {
                        focus_key(&ui);
                    }
                }
                None
            }
            WindowEvent::Resized(size) => {
                visibility_changed();
                if let Some(ui) = weak.upgrade() {
                    set_room(&ui, slint::PhysicalSize::new(size.width, size.height).to_logical(window.scale_factor()));
                }
                None
            }
            _ => None,
        };
        if pointer.is_some_and(|p| press.seen(p)) {
            end_press(window);
            weak.upgrade().inspect(|ui| crate::steady::of(ui).pressed(false));
        }
        then(window, event)
    });
}

/// A resize or a focus change may be a minimise or a restore, which the main window's timer would otherwise only notice on its slow
/// tick. Asked after the event, when Slint has taken it in.
pub(crate) fn visibility_changed() {
    let _ = slint::invoke_from_event_loop(|| crate::window::with_window(|w| w.visibility_changed()));
}

/// The window's size as the kit's dialogs and lists see it; a window that says so itself in its document keeps saying the same.
fn set_room(ui: &ComponentInstance, size: slint::LogicalSize) {
    let _ = ui.set_global_property("WindowBox", "width", Value::Number(size.width as f64));
    let _ = ui.set_global_property("WindowBox", "height", Value::Number(size.height as f64));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_ends_on_its_release() {
        let p = Press::default();
        assert!(!p.seen(Pointer::Pressed) && p.held());
        assert!(!p.seen(Pointer::Moved { button_down: None }));
        assert!(!p.seen(Pointer::Moved { button_down: Some(true) }));
        assert!(!p.seen(Pointer::Released) && !p.held());
    }

    #[test]
    fn a_move_with_no_button_down_ends_a_press() {
        let p = Press::default();
        p.seen(Pointer::Pressed);
        if MOVES_TO_LOSE == 2 {
            assert!(!p.seen(Pointer::Moved { button_down: Some(false) }));
        }
        assert!(p.seen(Pointer::Moved { button_down: Some(false) }));
        assert!(!p.held());
        assert!(!p.seen(Pointer::Moved { button_down: Some(false) }), "once is enough");
    }

    #[test]
    fn leaving_ends_a_press_only_where_it_means_the_press_was_taken() {
        let p = Press::default();
        p.seen(Pointer::Pressed);
        assert!(!p.seen(Pointer::Left { taken: false }), "a drag past the window's edge carries on");
        assert!(p.held());
        assert!(p.seen(Pointer::Left { taken: true }));
    }

    // winit's mouseUp sends a move before the release, when the button is already up
    #[cfg(target_os = "macos")]
    #[test]
    fn the_move_ahead_of_a_release_keeps_the_press() {
        let p = Press::default();
        for _ in 0..2 {
            p.seen(Pointer::Pressed);
            assert!(!p.seen(Pointer::Moved { button_down: Some(false) }) && p.held());
            assert!(!p.seen(Pointer::Released) && !p.held());
        }
    }

    // The call into CoreGraphics itself; nobody holds a button where the tests run
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_says_no_button_is_held() {
        assert!(!mac_button_down());
    }

    #[test]
    fn losing_the_window_ends_a_press() {
        let p = Press::default();
        assert!(!p.seen(Pointer::Unfocused), "nothing to end");
        p.seen(Pointer::Pressed);
        assert!(p.seen(Pointer::Unfocused));
    }
}
