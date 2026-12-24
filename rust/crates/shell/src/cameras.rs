//! The Cameras window (ui/cameras.slint): a place per virtual camera, what the person does in it, and how each camera is doing. What is
//! picked is kept in `Grid`, what streams in `Sessions`; this only shows the two together.

use crate::session::{same, SourceRef};
use crate::stream_flow::MAX_SLOTS;
use crate::window::Window;
use slint::{Model, ModelRc, VecModel};
use slint_interpreter::{Struct, Value as SValue};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use telescope_core::i18n::{tr, Fields};
use telescope_core::ui::UiEvent;

/// How many of these places go side by side: two for up to four, three for up to nine.
fn columns(places: usize) -> usize {
    (2..).find(|n| n * n >= places).unwrap_or(2)
}

/// The picture on a place, in logical pixels: as big as the window ever draws it.
pub(crate) const PICTURE: (f32, f32) = (336.0, 189.0);
/// The plugin behind Several cameras in one picture.
const ONE_PICTURE: &str = "composite";

#[derive(Default)]
pub(crate) struct Cameras {
    pub(crate) open: Cell<bool>,
    /// The place whose list is open.
    picking: Cell<Option<u32>>,
    /// Add a source is up for a place, and the sources there were before it.
    adding: RefCell<Option<(u32, Vec<String>)>>,
    /// Kept and changed in place, so a place that is dragged or has the focus keeps its element.
    places: Rc<VecModel<SValue>>,
}

/// One place as the window draws it, before its texts are put in the person's language.
#[derive(Default)]
struct Place {
    filled: bool,
    id: String,
    name: String,
    state: String,
    kind: &'static str,
    problem: String,
    can_start: bool,
    can_set_up: bool,
    can_remove: bool,
}

fn text(s: impl Into<slint::SharedString>) -> SValue {
    SValue::String(s.into())
}

impl Window {
    pub(crate) fn wire_cameras(self: &Rc<Self>) {
        let ui = &self.ui;
        let _ = ui.set_property("camera-places", SValue::Model(ModelRc::from(self.cameras.places.clone())));
        self.on_camera("cameras-clicked", |w, _| w.open_cameras());
        self.on_camera("cameras-closed", |w, _| {
            w.cameras.open.set(false);
            w.pick_for(None);
        });
        self.on_camera("camera-pick", |w, args| w.pick_for(place_of(args)));
        self.on_camera("camera-picked", |w, args| {
            if let (Some(output), Some(SValue::String(id))) = (place_of(args), args.get(1)) {
                w.pick_for(None);
                w.put_camera(output, id);
            }
        });
        self.on_camera("camera-add", |w, args| {
            if let Some(output) = place_of(args) {
                w.add_source_for(output);
            }
        });
        self.on_camera("camera-start", |w, args| {
            if let Some(id) = place_of(args).and_then(|n| w.camera_at(n)) {
                w.start_camera(&id);
            }
        });
        self.on_camera("camera-set-up", |w, _| w.set_up_slots(None));
        self.on_camera("camera-remove", |w, args| {
            if let Some(output) = place_of(args) {
                w.remove_camera(output);
            }
        });
        self.on_camera("camera-swap", |w, args| {
            if let (Some(a), Some(SValue::Number(b))) = (place_of(args), args.get(1)) {
                w.swap_cameras(a, *b as u32);
            }
        });
        self.on_camera("one-picture-toggled", |w, args| w.switch_one_picture(args.first() == Some(&SValue::Bool(true))));
        self.on_camera("edit-picture", |w, _| w.tell_one_picture("edit-clicked", Vec::new()));
    }

    fn on_camera(self: &Rc<Self>, name: &str, does: impl Fn(&Rc<Window>, &[SValue]) + 'static) {
        let weak = Rc::downgrade(self);
        let _ = self.ui.set_callback(name, move |args| {
            if let Some(w) = weak.upgrade() {
                does(&w, args);
            }
            SValue::Void
        });
    }

    pub fn open_cameras(self: &Rc<Self>) {
        self.cameras.open.set(true);
        self.name_cameras();
        self.show_cameras();
        self.update_thumbnails();
        let _ = self.ui.invoke("open-cameras", &[]);
    }

    /// Opens a place's list, or shuts it with None.
    fn pick_for(&self, output: Option<u32>) {
        if let Some(output) = output {
            let rows: Vec<SValue> = self.choices_for(output).into_iter().map(|(id, name, detail, icon)| SValue::Struct(Struct::from_iter([
                ("id".to_string(), text(id)), ("name".to_string(), text(name)), ("detail".to_string(), text(detail)), ("icon".to_string(), text(icon)),
            ]))).collect();
            let _ = self.ui.set_property("camera-choices", SValue::Model(ModelRc::new(VecModel::from(rows))));
        }
        self.cameras.picking.set(output);
        let _ = crate::same::set(&self.ui, "camera-picking", SValue::Number(output.map_or(-1.0, f64::from)));
    }

    /// What a place can take: every source that isn't in the grid or streaming, the one that went to it last on top.
    fn choices_for(&self, output: u32) -> Vec<(String, String, String, String)> {
        let flow = self.streams.flow.borrow();
        let state = self.state.borrow();
        let (grid, memory) = (state.grid.borrow(), state.slot_memory.borrow());
        // The Browser camera whose place a browser came to can wait for the next one somewhere else
        let done = |id: &str| grid.output_of(id).and_then(|n| flow.at(n)).is_some_and(|there| there.id_str() != id);
        let mut choices: Vec<_> = self.source_choices().into_iter().filter(|(id, _)| !flow.sessions.is_streaming_from(Some(id)) && (!grid.holds(id) || done(id))).collect();
        choices.sort_by_key(|(id, _)| memory.get(id) != Some(&output));
        choices.into_iter().map(|(id, name)| {
            let (icon, detail) = self.source_look(&id);
            (id, name, detail, icon)
        }).collect()
    }

    /// A source's icon, and what it is in a few words.
    pub(crate) fn source_look(&self, id: &str) -> (String, String) {
        let about = self.streams.plugin_sources.borrow().get(id).map(|s| s.lock().unwrap().about());
        match about {
            Some(about) => (if about.icon.is_empty() { "camera".into() } else { about.icon }, about.description),
            None if telescope_core::source::is_phone_id(id) || self.source_there(id) => ("phone".into(), String::new()),
            None => ("camera".into(), String::new()), // unplugged
        }
    }

    /// The source picked for a virtual camera. One camera alone is whatever the picker shows.
    fn camera_at(&self, output: u32) -> Option<String> {
        let grid = self.state.borrow().grid.clone();
        let grid = grid.borrow();
        let camera = grid.at(output)?;
        let shown = (grid.len() == 1).then(|| self.selected_now()).flatten();
        Some(shown.unwrap_or_else(|| camera.source.clone()))
    }

    /// Whether it's the one camera there is, which is whatever the picker shows.
    fn is_the_picked_one(&self, id: &str) -> bool {
        self.state.borrow().grid.borrow().len() == 1 && self.selected_now().as_deref() == Some(id)
    }

    /// Keeps the cameras' names as they are now, for when one isn't there.
    pub(crate) fn name_cameras(&self) {
        let known = self.source_choices();
        let grid = self.state.borrow().grid.clone();
        let mut grid = grid.borrow_mut();
        let news = known.iter().filter(|(id, name)| grid.name(id, name)).count();
        if news > 0 && !grid.saved().is_empty() {
            self.state.borrow_mut().effects.push(crate::shell::Effect::SaveSoon);
        }
    }

    /// The person picked a source for a virtual camera: it takes the place of the one there, and starts if others stream.
    pub fn put_camera(self: &Rc<Self>, output: u32, id: &str) {
        let grid = self.state.borrow().grid.clone();
        // One that has a place moves from there, and what was here goes to its old one
        let from = self.streams.flow.borrow().sessions.find(Some(id)).map(|s| s.slot()).or_else(|| grid.borrow().output_of(id));
        if let Some(from) = from {
            return self.swap_cameras(from, output);
        }
        let there = self.streaming_to(output).or_else(|| self.camera_at(output).map(|id| self.source(Some(&id))));
        if !grid.borrow_mut().put(id, output) {
            return;
        }
        self.name_cameras();
        self.schedule_save();
        if self.is_streaming() {
            let id = id.to_string();
            self.with_flow(move |flow, host| match there.filter(|old| flow.runs(old)) {
                Some(old) => flow.replace(host, &old, &id, output),
                None => flow.start_next_to(host, &id),
            });
            return;
        }
        self.pick_from_grid();
        if !self.slot_is_ready(output) {
            self.ask_once_for_slots();
        }
        self.process();
    }

    /// Nothing streams and the picker shows a source that isn't one of the cameras any more: it goes to one that is.
    fn pick_from_grid(self: &Rc<Self>) {
        self.with_flow(|flow, host| flow.pick_from_grid(host));
    }

    fn streaming_to(&self, output: u32) -> Option<SourceRef> {
        self.streams.flow.borrow().at(output)
    }

    fn start_camera(self: &Rc<Self>, id: &str) {
        let id = id.to_string();
        self.with_flow(move |flow, host| flow.start_next_to(host, &id));
    }

    /// Takes a camera out of the grid, stopping it. The last one stays: Start needs something to start.
    fn remove_camera(self: &Rc<Self>, output: u32) {
        let running = self.streaming_to(output);
        let grid = self.state.borrow().grid.clone();
        // One that joined by itself is only stopped, and leaves what's picked here alone
        let guest = running.as_ref().is_some_and(|s| !grid.borrow().holds(s.id_str()) && !self.is_the_picked_one(s.id_str()));
        let picked = grid.borrow().at(output).map(|c| c.source.clone()).filter(|_| !guest);
        if let Some(id) = &picked {
            if grid.borrow().len() < 2 {
                return;
            }
            grid.borrow_mut().remove(id);
            self.state.borrow_mut().banners.forget_start_problem(id);
            self.schedule_save();
        }
        self.with_flow(move |flow, host| {
            if let Some(id) = &picked {
                flow.forget_queued(id);
            }
            if let Some(source) = running {
                flow.stop_reason = "taking the camera out of the Cameras window";
                flow.stop_stream(host, source.id.as_deref());
            }
            flow.pick_from_grid(host);
        });
    }

    /// Two virtual cameras' cameras change places, the running ones without starting again.
    pub fn swap_cameras(self: &Rc<Self>, a: u32, b: u32) {
        if a == b || a.max(b) >= MAX_SLOTS {
            return;
        }
        if self.is_streaming() && ![a, b].into_iter().all(|n| self.slot_is_ready(n)) {
            return self.set_up_slots(None); // a running camera can't go where there's no virtual camera yet
        }
        self.with_flow(move |flow, host| flow.swap_slots(host, a, b));
        if ![a, b].into_iter().all(|n| self.slot_is_ready(n) || self.camera_at(n).is_none()) {
            self.ask_once_for_slots();
        }
    }

    /// Add a source, for this virtual camera: the window comes back once that dialog is shut.
    fn add_source_for(self: &Rc<Self>, output: u32) {
        let known = self.source_choices().into_iter().map(|(id, _)| id).collect();
        *self.cameras.adding.borrow_mut() = Some((output, known));
        self.state.borrow_mut().adding_camera = true;
        let _ = self.ui.invoke("close-cameras", &[]);
        self.state.borrow_mut().ui_event("connection", UiEvent { ui: "card".into(), callback: "add-source".into(), args: Vec::new() });
        self.process();
    }

    /// The source just added goes to the virtual camera it was added for. False when it wasn't added for one.
    pub(crate) fn put_added(self: &Rc<Self>, id: &str) -> bool {
        let Some(output) = self.cameras.adding.borrow().as_ref().map(|(output, _)| *output) else { return false };
        self.put_camera(output, id);
        true
    }

    /// Add a source is shut. A phone paired while others stream isn't picked by anyone, so it's found among the sources that are new.
    pub(crate) fn add_source_closed(self: &Rc<Self>) {
        self.state.borrow_mut().adding_camera = false;
        let Some((output, known)) = self.cameras.adding.borrow_mut().take() else { return };
        let grid = self.state.borrow().grid.clone();
        let new = self.source_choices().into_iter().map(|(id, _)| id).rfind(|id| !known.contains(id) && !grid.borrow().holds(id));
        if let Some(id) = new.filter(|_| self.camera_at(output).is_none_or(|there| known.contains(&there))) {
            self.put_camera(output, &id);
        }
        self.open_cameras();
    }

    // ── Several cameras in one picture ──

    fn tell_one_picture(self: &Rc<Self>, callback: &str, args: Vec<serde_json::Value>) {
        self.state.borrow_mut().ui_event(ONE_PICTURE, UiEvent { ui: "card".into(), callback: callback.into(), args });
        self.process();
    }

    /// The plugin's own switch while it runs. While it's off, switching it on is the Plugins tab's, as it takes a restart.
    fn switch_one_picture(self: &Rc<Self>, on: bool) {
        if self.one_picture_runs() {
            return self.tell_one_picture("switch-toggled-by-hand", vec![on.into()]);
        }
        let _ = self.ui.invoke("close-cameras", &[]);
        crate::settings::switch_on(self, ONE_PICTURE);
    }

    fn one_picture_runs(&self) -> bool {
        let state = self.state.borrow();
        state.index(ONE_PICTURE).is_some_and(|i| state.slots[i].stopped.is_none())
    }

    // ── What it shows ──

    /// Brings the places up to date while the window is open.
    pub(crate) fn show_cameras(&self) {
        if !self.cameras.open.get() {
            return;
        }
        let count = self.services.as_ref().map_or(1, |s| s.outputs.max_slots()).min(MAX_SLOTS);
        for output in 0..count {
            let row = self.place_row(output);
            match self.cameras.places.row_data(output as usize) {
                Some(old) if crate::same::equal(&old, &row) => {}
                Some(_) => self.cameras.places.set_row_data(output as usize, row),
                None => self.cameras.places.push(row),
            }
        }
        let _ = crate::same::set(&self.ui, "camera-columns", SValue::Number(columns(count as usize) as f64));
        let title = self.state.borrow().builtins.iter().find(|p| p.name == ONE_PICTURE).map(|p| tr(&p.title));
        let runs = self.one_picture_runs();
        let on = runs && self.state.borrow().plugin_config(ONE_PICTURE).is_some_and(|c| c["on"].as_bool() == Some(true));
        let _ = crate::same::set(&self.ui, "one-picture-known", SValue::Bool(title.is_some()));
        let _ = crate::same::set(&self.ui, "one-picture-title", text(title.unwrap_or_default()));
        let _ = crate::same::set(&self.ui, "one-picture-runs", SValue::Bool(runs));
        let _ = crate::same::set(&self.ui, "one-picture", SValue::Bool(on));
    }

    fn place_row(&self, output: u32) -> SValue {
        let label = self.services.as_ref().map_or_else(String::new, |s| s.outputs.slot_label(output));
        let place = self.place(output);
        let thumb = self.streams.thumb(&place.id).filter(|_| place.filled);
        let icon = if place.filled { self.source_look(&place.id).0 } else { String::new() };
        let named = |s: String| text(s.field("name", &place.name));
        SValue::Struct(Struct::from_iter([
            ("filled".to_string(), SValue::Bool(place.filled)),
            ("name".to_string(), text(place.name.as_str())),
            ("icon".to_string(), text(icon)),
            ("state".to_string(), text(place.state)),
            ("kind".to_string(), text(place.kind)),
            ("problem".to_string(), text(place.problem)),
            ("has-thumb".to_string(), SValue::Bool(thumb.is_some())),
            ("thumb".to_string(), SValue::Image(thumb.unwrap_or_default())),
            ("can-start".to_string(), SValue::Bool(place.can_start)),
            ("can-set-up".to_string(), SValue::Bool(place.can_set_up)),
            ("can-remove".to_string(), SValue::Bool(place.can_remove)),
            ("start-label".to_string(), named(tr("Start {name}"))),
            ("remove-label".to_string(), named(tr("Take {name} out"))),
            ("set-up-label".to_string(), text(tr("Set up {camera}").field("camera", &label))),
            ("change-label".to_string(), text(tr("Change what goes to {camera}").field("camera", &label))),
            ("output".to_string(), text(label)),
        ]))
    }

    /// What goes to a virtual camera and how it's doing: the stream there, or else what's picked for it.
    fn place(&self, output: u32) -> Place {
        let flow = self.streams.flow.borrow();
        let s = &flow.sessions;
        let running = flow.at(output);
        let Some(id) = running.as_ref().map(|s| s.id_str().to_string()).or_else(|| self.camera_at(output)) else { return Place::default() };
        let name = running.as_ref().map_or_else(|| self.camera_name(&id), |s| s.kind.name());
        let last = { let state = self.state.borrow(); let grid = state.grid.borrow(); grid.len() < 2 && grid.holds(&id) } || self.is_the_picked_one(&id);
        let mut place = Place { filled: true, id, name, can_remove: !last, ..Place::default() };
        if let Some(source) = running {
            let st = source.state.borrow();
            let trouble = matches!(st.status.1.as_str(), "warn" | "err") && !st.connected;
            (place.state, place.kind) = if same(&s.pending, &source) {
                (tr("Waiting"), "status_dim")
            } else if !source.has_session() {
                (tr("Starting"), "status_dim")
            } else if st.recovering || trouble {
                (tr("Reconnecting"), "status_warn")
            } else if let Some(fps) = st.fps_text.parse::<f32>().ok().filter(|_| st.connected) {
                (tr("{fps} fps").field("fps", fps.round()), "status_ok")
            } else if st.connected || st.camera_off {
                (tr("Live"), "status_ok")
            } else {
                (tr("Connecting"), "status_dim")
            };
            if trouble {
                place.problem = st.status.0.clone();
            }
            return place;
        }
        let there = self.source_there(&place.id);
        place.can_set_up = !self.slot_is_ready(output);
        place.can_start = there && !place.can_set_up && !s.streams.is_empty();
        place.problem = if !there {
            tr("It isn't connected.")
        } else if let Some(why) = self.state.borrow().banners.start_problem(&place.id) {
            why.to_string()
        } else if place.can_set_up {
            tr("This virtual camera isn't set up yet.")
        } else {
            String::new()
        };
        place
    }

    /// A new picture of a stream, on its place.
    pub(crate) fn show_camera_picture(&self, output: u32, image: &slint::Image) {
        let Some(SValue::Struct(mut row)) = self.cameras.places.row_data(output as usize).filter(|_| self.cameras.open.get()) else { return };
        row.set_field("has-thumb".into(), SValue::Bool(true));
        row.set_field("thumb".into(), SValue::Image(image.clone()));
        self.cameras.places.set_row_data(output as usize, SValue::Struct(row));
    }

    /// For scenes: the first places stream a picture that fades from these colours, and nothing brings them up to date after.
    pub(crate) fn pretend_cameras_run(&self, colours: &[[u8; 3]]) {
        self.cameras.open.set(false);
        let places = &self.cameras.places;
        for (at, colour) in colours.iter().enumerate() {
            let number = SValue::String(slint::format!("Camera {}", at + 1));
            if at >= places.row_count() {
                // More than there are today: a place with no virtual camera of its own
                let Some(SValue::Struct(mut row)) = places.row_data(0) else { return };
                row.set_field("output".into(), number.clone());
                row.set_field("name".into(), number);
                places.push(SValue::Struct(row));
            }
            let Some(SValue::Struct(mut row)) = places.row_data(at) else { return };
            let (width, height) = (PICTURE.0 as u32, PICTURE.1 as u32);
            let pixels: Vec<u8> = (0..height).flat_map(|y| (0..width).flat_map(move |_| colour.map(|c| (u32::from(c) * (height * 2 - y) / (height * 2)) as u8))).collect();
            let picture = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(&pixels, width, height);
            for (field, value) in [("has-thumb", SValue::Bool(true)), ("thumb", SValue::Image(slint::Image::from_rgb8(picture))),
                ("state", text(tr("{fps} fps").field("fps", 30))), ("kind", text("status_ok")), ("problem", text("")), ("can-start", SValue::Bool(false)), ("can-set-up", SValue::Bool(false))] {
                row.set_field(field.into(), value);
            }
            places.set_row_data(at, SValue::Struct(row));
        }
        let _ = self.ui.set_property("camera-columns", SValue::Number(columns(places.row_count()) as f64));
    }
}

/// The place a callback is about, its first argument. A list that shuts says -1.
fn place_of(args: &[SValue]) -> Option<u32> {
    match args.first() {
        Some(SValue::Number(n)) if *n >= 0.0 => Some(*n as u32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_places_go_two_by_two_and_nine_three_by_three() {
        assert_eq!([1, 2, 4, 5, 9].map(columns), [2, 2, 2, 3, 3]);
    }
}
