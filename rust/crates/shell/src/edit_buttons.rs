//! Edit buttons: which parts of the window's bars are hidden, and the list of them the overlay draws (ui/edit-buttons.slint). A part says itself what
//! it is and where (the kit's ButtonSlot and EditSpot), so nothing here names one. An id nobody has now (its plugin is off) is kept and does nothing.

use crate::shell::Effect;
use crate::window::Window;
use slint::{Model, ModelRc, VecModel};
use slint_interpreter::{Struct, Value as SValue};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use telescope_core::i18n::{tr, Fields};

/// What the id of a pin's part starts with, before the pin's own.
pub const PIN: &str = "pin.";

#[derive(Default)]
pub struct ButtonEdit {
    /// The parts and bars on screen while Edit buttons is on, in the order Tab takes: from the top, then from the left.
    rows: Rc<VecModel<SValue>>,
    /// Every part that was ever there, by id, for the search in Settings.
    known: RefCell<Vec<(String, String)>>,
    version: Cell<i32>,
}

fn text(row: &SValue, field: &str) -> String {
    match row { SValue::Struct(s) => match s.get_field(field) { Some(SValue::String(t)) => t.to_string(), _ => String::new() }, _ => String::new() }
}

fn number(row: &SValue, field: &str) -> f64 {
    match row { SValue::Struct(s) => match s.get_field(field) { Some(SValue::Number(n)) => *n, _ => 0.0 }, _ => 0.0 }
}

impl Window {
    pub(crate) fn wire_edit_buttons(self: &Rc<Self>) {
        let _ = self.ui.set_property("edit-parts", SValue::Model(ModelRc::from(self.button_edit.rows.clone())));
        let state = self.state.clone();
        let _ = self.ui.set_global_callback("ButtonEdit", "is-hidden", move |args| {
            SValue::Bool(matches!(args.first(), Some(SValue::String(id)) if state.borrow().hidden_parts.contains(id.as_str())))
        });
        self.on_edit("known", |w, args| {
            if let [SValue::String(id), SValue::String(name)] = args {
                let mut known = w.button_edit.known.borrow_mut();
                match known.iter_mut().find(|(k, _)| k == id.as_str()) {
                    Some((_, was)) => *was = name.to_string(),
                    None => known.push((id.to_string(), name.to_string())),
                }
            }
        });
        self.on_edit("placed", |w, args| w.place_part(args));
        self.on_edit("open", |w, _| w.edit_buttons());
        let on = |name: &str, run: fn(&Rc<Window>, &[SValue])| {
            let weak = Rc::downgrade(self);
            let _ = self.ui.set_callback(name, move |args| {
                if let Some(w) = weak.upgrade() {
                    run(&w, args);
                }
                SValue::Void
            });
        };
        on("edit-toggled", |w, args| {
            if let Some(SValue::String(id)) = args.first() {
                let hidden = w.state.borrow().hidden_parts.contains(id.as_str());
                w.hide_part(id, !hidden);
            }
        });
        on("edit-dragged", |w, args| {
            if let [SValue::String(id), SValue::String(what), x] = args {
                let id = SValue::String(id.trim_start_matches(PIN).into());
                let _ = if what == "moved" { w.ui.invoke("bar-drag-moved", &[id, x.clone()]) } else { w.ui.invoke(&format!("bar-drag-{what}"), &[id]) };
            }
        });
        on("edit-nudged", |w, args| {
            if let [SValue::String(id), right] = args {
                let _ = w.ui.invoke("bar-nudged", &[SValue::String(id.trim_start_matches(PIN).into()), right.clone()]);
            }
        });
        on("edit-show-all", |w, _| {
            w.state.borrow_mut().hidden_parts.clear();
            w.hidden_parts_changed();
        });
        on("edit-done", |w, _| {
            let _ = w.ui.set_global_property("ButtonEdit", "on", SValue::Bool(false));
            w.button_edit.rows.set_vec(Vec::new());
            w.show_bar();
        });
        self.say_version();
    }

    /// Has every part ask again whether it's hidden.
    fn say_version(&self) {
        self.button_edit.version.set(self.button_edit.version.get() + 1);
        let _ = self.ui.set_global_property("ButtonEdit", "version", SValue::Number(self.button_edit.version.get().into()));
    }

    fn on_edit(self: &Rc<Self>, name: &str, run: fn(&Rc<Window>, &[SValue])) {
        let weak = Rc::downgrade(self);
        let _ = self.ui.set_global_callback("ButtonEdit", name, move |args| {
            if let Some(w) = weak.upgrade() {
                run(&w, args);
            }
            SValue::Void
        });
    }

    /// Starts Edit buttons, with the preview's bar in view.
    pub fn edit_buttons(self: &Rc<Self>) {
        if self.editing_buttons() {
            return;
        }
        if let Some(preview) = self.pieces.iter().find(|r| r.plugin == "preview" && r.ui == "card") {
            let _ = self.ui.invoke(&format!("show-{}", preview.id), &[]);
        }
        self.count_hidden();
        if self.on_chips.row_count() == 0 {
            let _ = self.ui.set_property("on-count", SValue::String(tr("{n} on").field("n", 0).into()));
        }
        self.state.borrow_mut().on_stale = true;
        let _ = self.ui.set_global_property("ButtonEdit", "on", SValue::Bool(true));
        self.show_bar();
        let _ = self.ui.invoke("open-edit-buttons", &[]);
    }

    /// Whether Edit buttons is on.
    pub fn editing_buttons(&self) -> bool {
        self.ui.get_global_property("ButtonEdit", "on") == Ok(SValue::Bool(true))
    }

    /// The parts of the bars that were there so far, as (id, name).
    pub fn known_parts(&self) -> Vec<(String, String)> {
        self.button_edit.known.borrow().clone()
    }

    /// Hides a part of a bar or shows it again, saved at once.
    pub fn hide_part(self: &Rc<Self>, id: &str, hidden: bool) {
        let mut st = self.state.borrow_mut();
        let changed = if hidden { st.hidden_parts.insert(id.to_string()) } else { st.hidden_parts.remove(id) };
        drop(st);
        if changed {
            self.hidden_parts_changed();
        }
    }

    fn hidden_parts_changed(self: &Rc<Self>) {
        self.say_version();
        for i in 0..self.button_edit.rows.row_count() {
            let Some(SValue::Struct(mut row)) = self.button_edit.rows.row_data(i) else { continue };
            let hidden = SValue::Bool(row.get_field("can") == Some(&SValue::Bool(true)) && matches!(row.get_field("id"), Some(SValue::String(id)) if self.state.borrow().hidden_parts.contains(id.as_str())));
            if row.get_field("hidden") != Some(&hidden) {
                row.set_field("hidden".into(), hidden);
                self.button_edit.rows.set_row_data(i, SValue::Struct(row));
            }
        }
        self.count_hidden();
        self.state.borrow_mut().effects.push(Effect::SaveSoon);
        self.process();
    }

    /// The panel's line: how to begin, or how many are hidden and how to get them back.
    fn count_hidden(&self) {
        let rows = &self.button_edit.rows;
        let n = (0..rows.row_count()).filter_map(|i| rows.row_data(i)).filter(|r| matches!(r, SValue::Struct(s) if s.get_field("hidden") == Some(&SValue::Bool(true)))).count();
        let says = if n == 0 { tr("Click a button in the bars to hide it.") } else { tr("{n} hidden. A right-click on a bar brings you back here.").field("n", n) };
        let _ = self.ui.set_property("edit-hidden-text", SValue::String(says.into()));
        let _ = self.ui.set_property("edit-hidden-count", SValue::Number(self.state.borrow().hidden_parts.len() as f64));
    }

    /// A part or a bar said where it is: its row changes in place, a new one goes where Tab should find it, and one without a width goes away.
    fn place_part(&self, args: &[SValue]) {
        let [id, name, can, tip, detail, x, y, w, h] = args else { return };
        let rows = &self.button_edit.rows;
        let SValue::String(key) = id else { return };
        let at = (0..rows.row_count()).find(|i| rows.row_data(*i).is_some_and(|r| text(&r, "id") == key.as_str()));
        if matches!(w, SValue::Number(w) if *w <= 0.0) {
            if let Some(at) = at {
                rows.remove(at);
                self.count_hidden();
            }
            return;
        }
        let hidden = *can == SValue::Bool(true) && self.state.borrow().hidden_parts.contains(key.as_str());
        let row = SValue::Struct(Struct::from_iter([("id", id.clone()), ("name", name.clone()), ("can", can.clone()), ("tip", tip.clone()), ("detail", detail.clone()), ("hidden", SValue::Bool(hidden)), ("x", x.clone()), ("y", y.clone()), ("w", w.clone()), ("h", h.clone())].map(|(k, v)| (k.to_string(), v))));
        // A bar is drawn before what is in it
        let order = |r: &SValue| (!text(r, "name").is_empty(), number(r, "y").round() as i64, number(r, "x").round() as i64);
        match at {
            Some(at) => rows.set_row_data(at, row),
            None => {
                let to = (0..rows.row_count()).find(|i| rows.row_data(*i).is_some_and(|r| order(&r) > order(&row))).unwrap_or(rows.row_count());
                rows.insert(to, row);
            }
        }
        self.count_hidden();
    }
}
