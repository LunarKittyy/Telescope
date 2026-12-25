//! What is under the pointer stays there. When something of its own accord takes room above it (a banner, a row, a card that grows), the column or page
//! it is in gives way by the same height, before the next picture and before the next press, and glides back once the pointer has left.

use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::item_tree::{ItemRc, ItemWeak, ParentItemTraversalMode};
use i_slint_core::items::{Flickable, PropertyAnimation};
use i_slint_core::lengths::{LogicalLength, LogicalPoint};
use i_slint_core::window::{WindowAdapter, WindowInner};
use slint::{ComponentHandle, LogicalPosition};
use slint_interpreter::{ComponentInstance, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const COLUMNS: usize = 3;
/// How long it takes to glide back, as long as a row takes to close.
const BACK_MS: i32 = 340;
/// How long a person needs to see that something else is under the pointer.
const TO_SEE_IT: Duration = Duration::from_millis(400);
/// How long after a press what goes away is taken as its answer.
const ANSWERED_IN: Duration = Duration::from_millis(1000);
const SHAKES: f32 = 6.0;

/// What gives way for the control under the pointer.
#[derive(Clone)]
enum Gives {
    /// A column of the main window's cards, by its hold property.
    Column(usize),
    /// The pages and lists around it, the outermost first.
    Page(Vec<ItemWeak>),
    /// The dialog or open list it is in.
    Dialog,
}

struct Anchor {
    item: ItemWeak,
    gives: Gives,
    /// Where it is, without what the person has scrolled.
    y: f32,
}

/// Keeps one window steady.
#[derive(Default)]
pub struct Steady {
    pointer: Cell<Option<LogicalPosition>>,
    pressed: Cell<bool>,
    anchor: RefCell<Option<Anchor>>,
    /// The person moved the content: it is taken as it is now.
    moved: Cell<bool>,
    held: RefCell<Vec<ItemWeak>>,
    /// A banner waits for the pointer to leave this part of the window before it shuts.
    waits: Cell<Option<(f32, f32)>>,
    /// What the pointer is on and its name, and when and where that went from under it.
    on: RefCell<Option<(ItemWeak, String)>>,
    gone: Cell<Option<(Duration, LogicalPosition)>>,
    /// The last press or key: what goes just after it goes because of it.
    acted: Cell<Option<Duration>>,
}

thread_local! {
    static ALL: RefCell<Vec<(std::rc::Weak<dyn WindowAdapter>, Rc<Steady>)>> = const { RefCell::new(Vec::new()) };
}

/// What keeps this window steady.
pub fn of(ui: &ComponentInstance) -> Rc<Steady> {
    let window = WindowInner::from_pub(ui.window()).window_adapter();
    ALL.with(|all| {
        let mut all = all.borrow_mut();
        all.retain(|(w, _)| w.strong_count() > 0);
        if let Some((_, steady)) = all.iter().find(|(w, _)| w.upgrade().is_some_and(|w| Rc::ptr_eq(&w, &window))) {
            return steady.clone();
        }
        let steady = Rc::<Steady>::default();
        all.push((Rc::downgrade(&window), steady.clone()));
        steady
    })
}

fn number(ui: &ComponentInstance, name: &str) -> Option<f32> {
    match ui.get_property(name) { Ok(Value::Number(n)) => Some(n as f32), _ => None }
}

/// Its top left corner in the window (map_to_window alone starts from the parent's).
fn corner(item: &ItemRc) -> LogicalPoint {
    item.map_to_window(item.geometry().origin)
}

fn above(item: &ItemRc) -> impl Iterator<Item = ItemRc> {
    std::iter::successors(item.parent_item(ParentItemTraversalMode::FindAllParents), |i| i.parent_item(ParentItemTraversalMode::FindAllParents))
}

/// Those above it, up to the pop-up it is in.
fn in_the_same_layer(item: &ItemRc) -> impl Iterator<Item = ItemRc> {
    std::iter::successors(item.parent_item(ParentItemTraversalMode::StopAtPopups), |i| i.parent_item(ParentItemTraversalMode::StopAtPopups))
}

fn now() -> Duration {
    Duration::from_millis(i_slint_core::animations::current_tick().as_millis())
}

/// Whether this place of the window is on the part of the item that can be seen.
fn covers(item: &ItemRc, at: LogicalPosition) -> bool {
    let has = |i: &ItemRc| i_slint_core::lengths::LogicalRect::new(corner(i), i.geometry().size).contains(LogicalPoint::new(at.x, at.y));
    has(item) && in_the_same_layer(item).all(|i| !i.borrow().as_ref().clips_children() || has(&i))
}

/// What a person would call it: its own name or that of what it is part of.
/// A number in it may count on.
fn name_of(item: &ItemRc) -> String {
    std::iter::once(item.clone()).chain(above(item)).find_map(|i| i.accessible_string_property(AccessibleStringProperty::Label).filter(|l| !l.is_empty()))
        .map(|l| l.chars().filter(|c| c.is_alphabetic()).collect()).unwrap_or_default()
}

/// Whether it is in a dialog or an open list, which are placed with WindowBox.hold.
fn in_dialog(item: &ItemRc) -> bool {
    in_the_same_layer(item).any(|i| i.accessible_string_property(AccessibleStringProperty::Id).is_some_and(|id| id == "gives-way"))
}

/// Where an item is, less what every page around it was scrolled by.
fn natural_y(item: &ItemRc) -> f32 {
    let scrolled: f32 = above(item).filter_map(|i| i.downcast::<Flickable>()).map(|f| f.as_pin_ref().content_y().get()).sum();
    corner(item).y - scrolled
}

/// Brings a page that gave way further than it scrolls back to where it can be scrolled to.
fn into_range(page: &ItemWeak, duration: i32) {
    let Some(item) = page.upgrade() else { return };
    let Some(flick) = item.downcast::<Flickable>() else { return };
    let (at, room) = (flick.as_pin_ref().content_y().get(), item.geometry().height() - flick.as_pin_ref().content_height().get());
    let to = at.clamp(room.min(0.0), 0.0);
    if to != at {
        Flickable::FIELD_OFFSETS.content_y().apply_pin(flick.as_pin_ref()).set_animated_value(LogicalLength::new(to), PropertyAnimation { duration, ..Default::default() });
    }
}

impl Steady {
    pub fn pointer_at(&self, at: Option<LogicalPosition>) {
        self.pointer.set(at);
        self.on.take();
        // A hand that shakes while it presses hasn't gone to something else
        if self.gone.get().is_some_and(|(_, from)| at.is_none_or(|at| (at.x - from.x).hypot(at.y - from.y) > SHAKES)) {
            self.gone.set(None);
        }
    }

    /// Whether what was under the pointer went away a moment ago: a press now was meant for that, not for what is there instead.
    pub fn refuses(&self) -> bool {
        self.gone.get().is_some_and(|(at, _)| now().saturating_sub(at) < TO_SEE_IT)
    }

    pub fn pressed(&self, down: bool) {
        self.pressed.set(down);
        self.acted();
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed.get()
    }

    /// The person pressed or typed something.
    pub fn acted(&self) {
        self.acted.set(Some(now()));
    }

    /// Whether the pointer rests in a dialog or an open list, with nothing pressed or typed just now.
    pub fn in_a_list(&self) -> bool {
        self.anchor.borrow().as_ref().is_some_and(|a| matches!(a.gives, Gives::Dialog)) && !self.answers()
    }

    /// Whether what goes now goes because of what the person just did.
    fn answers(&self) -> bool {
        self.acted.get().is_some_and(|then| now().saturating_sub(then) < ANSWERED_IN)
    }

    /// The person scrolls, resizes or goes on by keyboard: what moves by that is meant to.
    pub fn person_moved(&self, ui: &ComponentInstance) {
        self.moved.set(true);
        let _ = ui.invoke("take-holds", &[]);
        self.held.take().iter().for_each(|page| into_range(page, 0));
    }

    /// Whether the pointer is over this part of the window.
    pub fn over(&self, top: f32, bottom: f32) -> bool {
        self.pointer.get().is_some_and(|p| (top..bottom).contains(&p.y))
    }

    pub fn wait(&self, part: Option<(f32, f32)>) {
        self.waits.set(part);
    }

    /// Puts the control under the pointer back where it was. Before each picture and before the window hears of a pointer event.
    pub fn keep(&self, ui: &ComponentInstance) {
        if self.waits.get().is_some_and(|(top, bottom)| !self.over(top, bottom)) {
            self.waits.set(None);
            let _ = slint::invoke_from_event_loop(|| crate::window::with_window(|w| w.show_banners()));
        }
        let inner = WindowInner::from_pub(ui.window());
        // A row that came or went takes its room now instead of with the picture
        inner.ensure_tree_instantiated();
        let moved = self.moved.take();
        if moved {
            self.on.take();
        }
        if !moved {
            self.put_back(ui);
        }
        let under = self.look(ui);
        if !moved {
            self.put_back(ui);
        }
        // A menu that is open belongs to the control it came from
        if !inner.active_popups().is_empty() && !under.as_ref().is_some_and(in_dialog) {
            if let Some(a) = self.anchor.borrow_mut().as_mut() {
                a.item.upgrade().inspect(|item| a.y = natural_y(item));
            }
            return;
        }
        let next = under.and_then(|item| self.anchor_of(ui, item));
        self.let_go(ui, next.as_ref().map(|a| &a.gives));
        *self.anchor.borrow_mut() = next;
    }

    fn put_back(&self, ui: &ComponentInstance) {
        let mut anchor = self.anchor.borrow_mut();
        let Some((item, anchor)) = anchor.as_mut().and_then(|a| Some((a.item.upgrade().filter(ItemRc::is_visible)?, a))) else { return };
        let by = natural_y(&item) - anchor.y;
        if by.abs() > 0.01 {
            self.give(ui, &item, &anchor.gives, -by);
            anchor.y = natural_y(&item);
        }
    }

    /// What is under the pointer. Notes when that went from there by anything but the person: Slint looks again only once the pointer moves.
    fn look(&self, ui: &ComponentInstance) -> Option<ItemRc> {
        let at = self.pointer.get()?;
        let inner = WindowInner::from_pub(ui.window());
        let on = self.on.borrow().as_ref().map(|(item, name)| (item.upgrade(), name.clone()));
        let Some((item, name)) = on else {
            let under = inner.item_under_pointer()?;
            if covers(&under, at) {
                *self.on.borrow_mut() = Some((under.downgrade(), name_of(&under)));
            }
            return Some(under);
        };
        if self.pressed.get() || item.as_ref().is_some_and(|i| covers(i, at) && name_of(i) == name) {
            return inner.item_under_pointer();
        }
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
        let under = inner.item_under_pointer();
        let here = under.as_ref().filter(|i| covers(i, at)).map(|i| (i.downgrade(), name_of(i)));
        match (&here, self.anchor.borrow_mut().as_mut()) {
            // A list made anew has the same row there as another item
            (Some((new, now)), Some(anchor)) if *now == name && item.is_none() => anchor.item = new.clone(),
            (Some((_, now)), _) if *now == name => {}
            _ if self.answers() => {}
            _ => self.gone.set(Some((now(), at))),
        }
        *self.on.borrow_mut() = here;
        under
    }

    fn anchor_of(&self, ui: &ComponentInstance, item: ItemRc) -> Option<Anchor> {
        if in_dialog(&item) {
            return Some(Anchor { item: item.downgrade(), y: natural_y(&item), gives: Gives::Dialog });
        }
        let around: Vec<ItemRc> = above(&item).collect();
        let pages: Vec<usize> = (0..around.len()).filter(|&i| around[i].downcast::<Flickable>().is_some()).collect();
        let of = |item: &ItemRc, gives: Gives| Anchor { item: item.downgrade(), y: natural_y(item), gives };
        if let (Some(top), Some(&body)) = (number(ui, "view-top"), pages.last()) {
            if (corner(&around[body]).y - top).abs() < 0.5 && number(ui, "hold0").is_some() {
                // Straight in the page there are its viewport and the cards
                let card = body.checked_sub(2).map_or(&item, |i| &around[i]);
                let column = self.column(ui, corner(&around[body]).x)?;
                // Between two cards there is the body itself: the last card the pointer was on keeps the column
                if card.geometry().height() >= around[body].geometry().height() && body < 2 {
                    return self.anchor.borrow().as_ref().filter(|a| matches!(a.gives, Gives::Column(c) if c == column))
                        .and_then(|a| a.item.upgrade()).map(|item| of(&item, Gives::Column(column)));
                }
                // A row that is dragged goes with the pointer, so a press holds on to the card
                return Some(of(if self.pressed.get() { card } else { &item }, Gives::Column(column)));
            }
        }
        if pages.is_empty() {
            return None;
        }
        Some(of(&item, Gives::Page(pages.iter().rev().map(|&i| around[i].downgrade()).collect())))
    }

    /// The column the pointer is in.
    fn column(&self, ui: &ComponentInstance, left: f32) -> Option<usize> {
        let x = self.pointer.get()?.x - left;
        (0..COLUMNS).find(|c| {
            let (from, width) = (number(ui, &format!("c{c}x")).unwrap_or(0.0), number(ui, &format!("c{c}w")).unwrap_or(0.0));
            (from..from + width).contains(&x)
        })
    }

    fn give(&self, ui: &ComponentInstance, item: &ItemRc, gives: &Gives, by: f32) {
        match gives {
            Gives::Column(c) => {
                let name = format!("hold{c}");
                let _ = ui.set_property(&format!("glides{c}"), Value::Bool(false));
                let _ = ui.set_property(&name, Value::Number(f64::from(number(ui, &name).unwrap_or(0.0) + by)));
            }
            Gives::Dialog => {
                let hold = match ui.get_global_property("WindowBox", "hold") { Ok(Value::Number(n)) => n, _ => return };
                let _ = ui.set_global_property("WindowBox", "hold", Value::Number(hold + f64::from(by)));
            }
            Gives::Page(pages) => {
                let from = corner(item).y;
                // One that lies still in a page that scrolls isn't moved by it
                for page in pages {
                    let Some(at) = page.upgrade() else { continue };
                    let Some(flick) = at.downcast::<Flickable>() else { continue };
                    let scrolled = Flickable::FIELD_OFFSETS.content_y().apply_pin(flick.as_pin_ref());
                    let was = scrolled.get();
                    scrolled.set(was + LogicalLength::new(by));
                    if (corner(item).y - from - by).abs() < 0.01 {
                        if !self.held.borrow().contains(page) {
                            self.held.borrow_mut().push(page.clone());
                        }
                        return;
                    }
                    scrolled.set(was);
                }
            }
        }
    }

    /// What the pointer has left glides back to where it belongs.
    fn let_go(&self, ui: &ComponentInstance, keeps: Option<&Gives>) {
        if !matches!(keeps, Some(Gives::Dialog)) && matches!(ui.get_global_property("WindowBox", "hold"), Ok(Value::Number(n)) if n != 0.0) {
            let _ = ui.set_global_property("WindowBox", "hold", Value::Number(0.0));
        }
        for c in 0..COLUMNS {
            let name = format!("hold{c}");
            let held = number(ui, &name).unwrap_or(0.0);
            if held == 0.0 {
                continue;
            }
            let kept = matches!(keeps, Some(Gives::Column(k)) if *k == c);
            let gliding = ui.get_property(&format!("glides{c}")) == Ok(Value::Bool(true));
            if kept == gliding {
                let _ = ui.set_property(&format!("glides{c}"), Value::Bool(!kept));
                let _ = ui.set_property(&name, Value::Number(if kept { f64::from(held) } else { 0.0 }));
            }
        }
        self.held.borrow_mut().retain(|page| {
            if matches!(keeps, Some(Gives::Page(k)) if k.contains(page)) {
                return true;
            }
            into_range(page, BACK_MS);
            false
        });
    }
}
