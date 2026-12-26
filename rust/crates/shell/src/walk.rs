//! What a window is like for someone who can't see it or can't use a mouse: the names a screen reader gets, and where Tab goes.
//! `scenes --check` and app/tests/accessibility.rs run it over the app, so a new card is checked without anyone listing it.

use i_slint_core::accessibility::{accessible_descendents, nearest_accessible_item, AccessibleStringProperty as Says, SupportedAccessibilityAction as Does};
use i_slint_core::item_tree::{ItemRc, ParentItemTraversalMode};
use i_slint_core::items::{AccessibleRole, WindowItem};
use i_slint_core::window::WindowInner;
use slint_interpreter::{ComponentHandle, ComponentInstance};
use std::collections::BTreeMap;
use std::ops::ControlFlow;

/// Tab never needs more presses than this to come round.
const MOST_STOPS: usize = 1500;
/// How often a window is gone round again because a control in it was switched on or off meanwhile.
const MOST_ROUNDS: usize = 5;

/// What walking through a window found.
#[derive(Default, Debug)]
pub struct Walk {
    /// Everything that is wrong, one line each.
    pub troubles: Vec<String>,
    /// What Tab stops at, in order, as a screen reader names it.
    pub stops: Vec<String>,
}

fn says(item: &ItemRc, what: Says) -> String {
    item.accessible_string_property(what).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn off(item: &ItemRc) -> bool {
    says(item, Says::Enabled) == "false"
}

/// Something a person uses, by what it calls itself or by what it does.
fn is_control(item: &ItemRc) -> bool {
    use AccessibleRole::*;
    matches!(item.accessible_role(), Button | Checkbox | Combobox | Slider | Spinbox | Tab | TextInput | Switch | ListItem | RadioButton)
        || item.supported_accessibility_actions().intersects(Does::Default | Does::Increment | Does::SetValue)
}

/// Used with the arrow keys from the control beside it, which its id or the id of its list says.
fn by_arrows(item: &ItemRc) -> bool {
    says(item, Says::Id) == "by-arrows" || parents(item).find(|p| p.is_accessible()).is_some_and(|p| says(&p, Says::Id) == "by-arrows")
}

/// Picked with the arrow keys once Tab is on one of its group, so not a stop of its own.
fn is_option(role: AccessibleRole) -> bool {
    matches!(role, AccessibleRole::RadioButton | AccessibleRole::Tab | AccessibleRole::ListItem)
}

fn parents(item: &ItemRc) -> impl Iterator<Item = ItemRc> {
    std::iter::successors(item.parent_item(ParentItemTraversalMode::StopAtPopups), |i| i.parent_item(ParentItemTraversalMode::StopAtPopups))
}

/// The names of what a control is in, from the outside in: its card, its row.
fn place(item: &ItemRc) -> String {
    let mut names: Vec<String> = parents(item).filter(|p| p.accessible_role() != AccessibleRole::None).map(|p| says(&p, Says::Label)).filter(|n| !n.is_empty()).collect();
    names.reverse();
    names.join(" > ")
}

fn called(item: &ItemRc) -> String {
    let place = place(item);
    format!("{}{:?} \"{}\"", if place.is_empty() { String::new() } else { format!("{place} > ") }, item.accessible_role(), says(item, Says::Label))
}

/// What a bare value says on its own: On, Off, a number, a dash.
fn only_a_value(label: &str) -> bool {
    let l = label.to_lowercase();
    ["on", "off", "yes", "no", "true", "false", "auto", "none", "-", ""].contains(&l.as_str()) || l.chars().all(|c| c.is_ascii_digit() || " .,%+-\u{b0}\u{d7}".contains(c))
}

/// Where it is in its window: left, top, width, height.
fn place_of(item: &ItemRc) -> (f32, f32, f32, f32) {
    let geometry = item.geometry();
    let at = item.map_to_window(geometry.origin);
    (at.x, at.y, geometry.size.width, geometry.size.height)
}

fn on_one_line(a: &ItemRc, b: &ItemRc) -> bool {
    let (a, b) = (place_of(a), place_of(b));
    a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

/// The window, or the popup that is open over it.
fn top(ui: &ComponentInstance) -> ItemRc {
    let inner = WindowInner::from_pub(ui.window());
    ItemRc::new_root(inner.active_popups().last().map_or_else(|| inner.component(), |p| p.component.clone()))
}

/// Every accessible item in there.
fn heard(top: &ItemRc) -> Vec<ItemRc> {
    let mut found = Vec::new();
    top.visit_descendants(|item| {
        let size = item.geometry().size;
        if item.is_accessible() && item.is_visible() && size.width >= 1.0 && size.height >= 1.0 {
            found.push(item.clone());
        }
        ControlFlow::<()>::Continue(())
    });
    found
}

/// What is wrong with what a screen reader is told.
fn names(all: &[ItemRc]) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut texts: BTreeMap<String, Vec<&ItemRc>> = BTreeMap::new();
    for text in all.iter().filter(|i| i.accessible_role() == AccessibleRole::Text) {
        texts.entry(says(text, Says::Label).to_lowercase()).or_default().push(text);
    }
    for item in all {
        let (role, label, value) = (item.accessible_role(), says(item, Says::Label), says(item, Says::Value));
        let me = called(item);
        let mut wrong = |what: &str| found.push(format!("{me}: {what}"));
        if role == AccessibleRole::Image && label.is_empty() {
            wrong("a picture with nothing to say is announced (give it accessible-role: none)");
        }
        // A text inside something that already says it is heard twice
        if role == AccessibleRole::Text && !label.is_empty() {
            if let Some(around) = parents(item).find(|p| p.is_accessible()).filter(|p| says(p, Says::Label) == label || says(p, Says::Value) == label) {
                wrong(&format!("{} says the same", called(&around)));
            }
        }
        if !is_control(item) {
            // Orca takes the hint for the name then, and reads it again as the hint
            if label.is_empty() && !says(item, Says::Description).is_empty() {
                wrong("a hint without a name is heard twice (make it the name)");
            }
            continue;
        }
        let role_word = format!("{role:?}").to_lowercase();
        if role == AccessibleRole::None {
            wrong("it can be used and has no role");
        }
        if label.is_empty() {
            wrong("no name");
        } else if only_a_value(&label) && role != AccessibleRole::ListItem {
            wrong("the name is only a value");
        } else if label.starts_with(':') {
            wrong("its group has no name");
        } else if label.to_lowercase().ends_with(&format!(" {role_word}")) {
            wrong("its name says its role, which is heard twice");
        } else if !by_arrows(item) {
            *seen.entry(format!("{me} {}", says(item, Says::Description))).or_default() += 1;
        }
        if matches!(role, AccessibleRole::Switch | AccessibleRole::Checkbox | AccessibleRole::RadioButton) && (says(item, Says::Checkable) != "true" || says(item, Says::Checked).is_empty()) {
            wrong("on or off isn't exposed");
        }
        if role == AccessibleRole::Slider && value.is_empty() {
            wrong("a slider with no value to speak");
        }
        // Without one a screen reader is told +-1.8e308
        if role == AccessibleRole::Slider && (says(item, Says::ValueMinimum).is_empty() || says(item, Says::ValueMaximum).is_empty()) {
            wrong("a slider with no range");
        }
        if says(item, Says::Description) == label && !label.is_empty() {
            wrong("its description is its name again");
        }
        // The control says the name itself, so a text beside it that says it too is heard twice
        let around = |i: &ItemRc| parents(i).find(|p| p.is_accessible());
        if texts.get(&label.to_lowercase()).is_some_and(|same| same.iter().any(|t| on_one_line(t, item) && around(t) == around(item))) {
            wrong("a text beside it says the same, so the name is heard twice");
        }
    }
    found.extend(seen.into_iter().filter(|(_, n)| *n > 1).map(|(me, n)| format!("{me}: {n} of them in one place, which one is it?")));
    found
}

/// Presses a key in the window as a person would.
pub fn press(ui: &ComponentInstance, text: impl Into<slint::SharedString>) {
    use slint::platform::WindowEvent;
    let text = text.into();
    crate::input::focus_key(ui);
    ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window().dispatch_event(WindowEvent::KeyReleased { text });
    slint::platform::update_timers_and_animations();
}

/// What a screen reader would name as focused: a list's current row for a list.
pub fn focused(ui: &ComponentInstance) -> Option<ItemRc> {
    let inner = WindowInner::from_pub(ui.window());
    let item = nearest_accessible_item(inner.focus_item.borrow().upgrade()?);
    let row = says(&item, Says::DelegateFocus).parse().ok().and_then(|n| accessible_descendents(&item).nth(n));
    Some(row.unwrap_or(item))
}

/// place_of in the window itself, also for what is in a popup that covers a part of it.
fn on_screen(item: &ItemRc) -> (f32, f32, f32, f32) {
    let at = item.map_to_native_window(item.geometry().origin);
    (at.x, at.y, item.geometry().size.width, item.geometry().size.height)
}

/// The middle of an item, when it can be seen there: inside the window and everything around it that scrolls or clips.
fn seen(ui: &ComponentInstance, item: &ItemRc) -> Option<(f32, f32)> {
    use i_slint_core::items::{Clip, Flickable};
    let (x, y, w, h) = on_screen(item);
    let middle = (x + w / 2.0, y + h / 2.0);
    let inside = |(x, y, w, h): (f32, f32, f32, f32)| (x..x + w).contains(&middle.0) && (y..y + h).contains(&middle.1);
    let window = ui.window().size().to_logical(ui.window().scale_factor());
    let clips = |i: &ItemRc| i.downcast::<Flickable>().is_some() || i.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip());
    (inside((0.0, 0.0, window.width, window.height)) && parents(item).filter(clips).all(|p| inside(on_screen(&p)))).then_some(middle)
}

/// The first thing in the window, or the popup open over it, with this in its name, in sight or not. A search result goes before the page hidden behind it.
fn named(ui: &ComponentInstance, text: &str) -> Option<ItemRc> {
    let mut found = Vec::new();
    top(ui).visit_descendants(|item| {
        if item.is_accessible() && says(item, Says::Label).contains(text) && item.geometry().size.height >= 1.0 {
            found.push(item.clone());
        }
        ControlFlow::<()>::Continue(())
    });
    found.iter().find(|i| by_arrows(i)).or(found.first()).cloned()
}

/// Whether there is something with this in its name, in sight or not.
pub fn has(ui: &ComponentInstance, text: &str) -> bool {
    named(ui, text).is_some()
}

/// Turns the wheel over the list something is in (or the middle of the window) until it is in sight; false when it never is.
pub fn wheel_to(ui: &ComponentInstance, text: &str) -> bool {
    let Some(item) = named(ui, text) else { return false };
    let list = parents(&item).filter(|p| p.downcast::<i_slint_core::items::Flickable>().is_some()).find_map(|p| seen(ui, &p));
    let size = ui.window().size().to_logical(ui.window().scale_factor());
    // Over what is looked for: the columns of a page scroll on their own
    let (left, _, width, _) = on_screen(&item);
    let (x, y) = ((left + width / 2.0).clamp(0.0, size.width), list.map_or(size.height / 2.0, |(_, y)| y));
    let in_sight = || named(ui, text).is_some_and(|i| seen(ui, &i).is_some());
    (0..MOST_STOPS).any(|_| in_sight() || {
        wheel(ui, (x, y), -120.0);
        false
    })
}

/// One turn of the wheel and a pause, after which a list at its end lets the page around it go on.
fn wheel(ui: &ComponentInstance, (x, y): (f32, f32), delta_y: f32) {
    ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(x, y), delta_x: 0.0, delta_y });
    crate::offscreen::skip(std::time::Duration::from_millis(700));
}

/// What is wrong with getting to a list's last entry (the one whose name has `end` in it), with the wheel and then from the keyboard: the
/// arrow keys in a menu or a dropdown, Tab on a page.
pub fn reach(ui: &ComponentInstance, end: &str) -> Vec<String> {
    use slint::platform::Key;
    if named(ui, end).is_none() {
        return vec![format!("{end} isn't in the list")];
    }
    let mut wrong = Vec::new();
    if !wheel_to(ui, end) {
        wrong.push(format!("the wheel never gets to {end}"));
    }
    // Back at the top, so the keys have to bring it into sight themselves
    if let Some(at) = named(ui, end).and_then(|i| seen(ui, &i)) {
        (0..3).for_each(|_| wheel(ui, at, 1e5));
    }
    let inner = WindowInner::from_pub(ui.window());
    let arrows = !inner.active_popups().is_empty() || named(ui, end).is_some_and(|i| by_arrows(&i));
    let (key, keys) = if arrows { (Key::DownArrow, "arrow keys") } else { (Key::Tab, "Tab stops") };
    // A row's buttons are in it, or are called after it
    let there = |at: &ItemRc| std::iter::once(at.clone()).chain(parents(at)).any(|i| says(&i, Says::Label).contains(end));
    let at = (0..MOST_STOPS).find_map(|_| {
        press(ui, key);
        // Picked from a search box, the focus stays in the box
        focused(ui).filter(there).or_else(|| named(ui, end).filter(|i| says(i, Says::ItemSelected) == "true"))
    });
    crate::offscreen::skip(std::time::Duration::from_millis(400));
    match at {
        None => wrong.push(format!("the {keys} never get to {end}")),
        Some(i) if seen(ui, &i).is_none() => wrong.push(format!("the {keys} get to {end} without scrolling to it")),
        Some(_) => {}
    }
    // The walk after this one starts from the top again
    let at = inner.focus_item.borrow().upgrade();
    if let (false, Some(at)) = (arrows, at) {
        inner.set_focus_item(&at, false, i_slint_core::input::FocusReason::Programmatic);
    }
    wrong
}

/// Goes round the window, or the popup open over it, with Tab, and says what is wrong for eyes shut and for no mouse.
pub fn walk(ui: &ComponentInstance) -> Walk {
    let inner = WindowInner::from_pub(ui.window());
    for _ in 0..MOST_ROUNDS {
        let (found, moved_on) = round(ui);
        // A dialog or a menu has the focus from opening, which can't be done over
        if !moved_on || !inner.active_popups().is_empty() {
            return found;
        }
        // The next round starts from the top again
        let at = inner.focus_item.borrow().upgrade();
        if let Some(at) = at {
            inner.set_focus_item(&at, false, i_slint_core::input::FocusReason::Programmatic);
        }
    }
    round(ui).0
}

/// One round of walk, and whether a control was switched on or off during it: a check in the background that ends after Tab went past a
/// control says nothing about getting there.
fn round(ui: &ComponentInstance) -> (Walk, bool) {
    let top = top(ui);
    let in_there = |item: &ItemRc| parents(item).last().unwrap_or_else(|| item.clone()) == top;
    let mut all = heard(&top);
    // A dialog has the focus itself when it opens, and what is behind it is out of reach until it is answered
    let dialog = focused(ui).filter(|f| f.accessible_role() == AccessibleRole::Groupbox);
    if let Some(dialog) = &dialog {
        all.retain(|i| i == dialog || parents(i).any(|p| p == *dialog));
    }
    let were_off: Vec<bool> = all.iter().map(off).collect();
    let mut found = Walk { troubles: names(&all), stops: Vec::new() };
    // A screen reader is told of the pop-up as a window of its own, around the dialog
    if let (Some(dialog), Some(window)) = (&dialog, top.downcast::<WindowItem>()) {
        if window.as_pin_ref().title().is_empty() {
            found.troubles.push(format!("{}: the window around it has no name", called(dialog)));
        }
    }
    let mut stops: Vec<ItemRc> = Vec::new();
    // A menu has the focus as it opens, and Tab leaves it
    if !WindowInner::from_pub(ui.window()).active_popups().is_empty() {
        stops.extend(focused(ui).filter(|at| dialog.is_none() && in_there(at)));
        found.stops.extend(stops.iter().map(called));
    }
    for _ in 0..MOST_STOPS {
        press(ui, slint::platform::Key::Tab);
        let Some(at) = focused(ui) else { break };
        if stops.contains(&at) || dialog.as_ref() == Some(&at) || !in_there(&at) {
            break;
        }
        // A list that has the focus is there for its rows
        if !is_control(&at) && !(at.accessible_role() == AccessibleRole::List && all.iter().any(|i| parents(i).any(|p| p == at))) {
            found.troubles.push(format!("Tab stops at {}, which isn't something to use", called(&at)));
        }
        let ((x, y, w, h), size) = (place_of(&at), ui.window().size().to_logical(ui.window().scale_factor()));
        if x + w < 1.0 || y + h < 1.0 || x > size.width - 1.0 || y > size.height - 1.0 {
            found.troubles.push(format!("Tab stops at {} without scrolling to it", called(&at)));
        }
        found.stops.push(called(&at));
        stops.push(at);
    }
    let group = |item: &ItemRc| parents(item).find(|p| p.is_accessible());
    for item in all.iter().filter(|i| is_control(i) && !off(i) && !stops.contains(i)) {
        let reached = by_arrows(item) || is_option(item.accessible_role())
            && group(item).is_some_and(|g| stops.iter().any(|s| *s == g || is_option(s.accessible_role()) && group(s).as_ref() == Some(&g)));
        if !reached {
            found.troubles.push(format!("{}: Tab never gets to it", called(item)));
        }
    }
    found.troubles.sort();
    found.troubles.dedup();
    let moved_on = all.iter().map(off).ne(were_off);
    (found, moved_on)
}
