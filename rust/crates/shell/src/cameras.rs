//! The Cameras window (ui/cameras.slint): a place per virtual camera, what the person does in it, and how each camera is doing. What is
//! picked is kept in `Grid`, what streams in `Sessions`; this only shows the two together. The first place can show several cameras in one
//! picture, whose plugin draws it and has its editor in the same window (core::joined).

use crate::grid::Grid;
use crate::session::{same, SourceRef};
use crate::stream_flow::MAX_SLOTS;
use crate::window::Window;
use slint::{Model, ModelRc, VecModel};
use slint_interpreter::{Struct, Value as SValue};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use telescope_core::event::Event;
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::joined::{CameraInfo, PictureNow, PictureSpec, SourceLook, StreamSender, CAMERAS_CHANGED, SEND, SENDER};
use telescope_core::output::{goes_nowhere, MAX_STREAMS};
use telescope_core::ui::{Issue, IssueAction, IssueDoes, UiEvent, Until};

/// How many of these places go side by side: two for up to four, three for up to nine.
fn columns(places: usize) -> usize {
    (2..).find(|n| n * n >= places).unwrap_or(2)
}

/// The plugin behind Several cameras in one picture, for offering it while it's off.
const ONE_PICTURE: &str = "composite";
/// The plugin that sends a camera on to other programs, for the same.
const SENDS: &str = "spout_send";
/// What stands for the joined picture where a source's id would be.
pub(crate) const PICTURE_ID: &str = "\u{1}picture";

/// Why the picture doesn't go out while others stream: it goes out in place of a camera that isn't needed anywhere else.
pub(crate) const NO_CARRIER: &str = n_("All its cameras have their own virtual camera. Take one off its virtual camera.");

#[derive(Default)]
pub(crate) struct Cameras {
    pub(crate) open: Cell<bool>,
    /// The places past the virtual cameras were asked for. They're there anyway while one of them is taken.
    more: Cell<bool>,
    /// The place whose list is open.
    picking: Cell<Option<u32>>,
    /// The joined picture's editor is up in place of the grid.
    pub(crate) editing: Cell<bool>,
    /// Add a source is up for a place, or for the picture (None), and the sources there were before it.
    adding: RefCell<Option<(Option<u32>, Vec<String>)>>,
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
    /// What to do about the problem, where that isn't in it.
    hint: String,
    can_start: bool,
    can_set_up: bool,
    can_remove: bool,
    /// It shows the joined picture, made of these.
    joined: bool,
    cameras: Vec<Member>,
    /// Its camera is in the joined picture as well.
    also: bool,
    /// It has no virtual camera, whether a plugin sends its stream on, and whether nothing shows it.
    past: bool,
    sent: bool,
    unused: bool,
}

/// One camera of the joined picture on its place.
struct Member {
    id: String,
    name: String,
    /// It isn't to be seen in the picture now, and why.
    missing: String,
}

/// A row of a place's list.
#[derive(Default)]
struct Choice {
    id: String,
    name: String,
    detail: String,
    look: SourceLook,
    /// Why it can't be picked, "" when it can.
    why: String,
}

fn text(s: impl Into<slint::SharedString>) -> SValue {
    SValue::String(s.into())
}

/// A look as the fields of a row that has a SourceIcon.
pub(crate) fn look_fields(look: SourceLook) -> [(String, SValue); 3] {
    [("icon", look.icon), ("system", look.system), ("colour", look.colour)].map(|(key, value)| (key.to_string(), text(value)))
}

impl Window {
    pub(crate) fn wire_cameras(self: &Rc<Self>) {
        let ui = &self.ui;
        let _ = ui.set_property("camera-places", SValue::Model(ModelRc::from(self.cameras.places.clone())));
        self.on_camera("cameras-clicked", |w, _| w.open_cameras());
        self.on_camera("cameras-closed", |w, _| {
            w.cameras.open.set(false);
            w.pick_for(None);
            w.set_editing(false);
        });
        self.on_camera("camera-pick", |w, args| w.pick_for(place_of(args)));
        self.on_camera("camera-picked", |w, args| {
            if let (Some(output), Some(SValue::String(id))) = (place_of(args), args.get(1)) {
                w.pick_for(None);
                if id == PICTURE_ID {
                    w.pick_picture();
                } else {
                    w.put_camera(output, id);
                }
            }
        });
        self.on_camera("camera-add", |w, args| {
            if let Some(output) = place_of(args) {
                w.add_source_for(Some(output));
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
        self.on_camera("cameras-more", |w, _| {
            w.cameras.more.set(true);
            w.show_cameras();
        });
        self.on_camera("camera-send", |w, args| {
            if let Some(output) = place_of(args) {
                w.send_camera(output);
            }
        });
        self.on_camera("camera-join", |w, args| {
            if let Some(output) = place_of(args) {
                w.join_picture(output);
            }
        });
        self.on_camera("picture-edit", |w, _| w.set_editing(true));
        self.on_camera("picture-back", |w, _| w.set_editing(false));
        self.on_camera("picture-show", |w, _| w.tell_picture("put-on", Vec::new()));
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

    pub fn cameras_open(&self) -> bool {
        self.cameras.open.get()
    }

    pub fn open_cameras(self: &Rc<Self>) {
        if !self.cameras.open.replace(true) {
            self.cameras.more.set(false);
        }
        self.name_cameras();
        self.show_cameras();
        self.update_thumbnails();
        let _ = self.ui.invoke("open-cameras", &[]);
    }

    /// Opens a place's list, or shuts it with None.
    fn pick_for(&self, output: Option<u32>) {
        if let Some(output) = output {
            let rows: Vec<SValue> = self.choices_for(output).into_iter().map(|c| SValue::Struct(Struct::from_iter(look_fields(c.look).into_iter().chain([
                ("id".to_string(), text(c.id)), ("name".to_string(), text(c.name)), ("detail".to_string(), text(c.detail)), ("why".to_string(), text(c.why)),
            ])))).collect();
            let rows = SValue::Model(ModelRc::new(VecModel::from(rows)));
            if !crate::same::keyed_rows(&self.ui, "camera-choices", &rows) {
                let _ = self.ui.set_property("camera-choices", rows);
            }
        }
        self.cameras.picking.set(output);
        let _ = crate::same::set(&self.ui, "camera-picking", SValue::Number(output.map_or(-1.0, f64::from)));
    }

    /// What a place can take: every source with where it goes now, the one that went here last on top, and the joined picture.
    fn choices_for(&self, output: u32) -> Vec<Choice> {
        let picture = self.state.borrow().picture.clone();
        let mut sources = self.source_choices();
        sources.sort_by_key(|(id, _)| self.state.borrow().slot_memory.borrow().get(id) != Some(&output));
        let mut choices: Vec<Choice> = sources.into_iter().map(|(id, name)| {
            let place = self.place_of_source(&id);
            let detail = match &place {
                Some(n) if *n == Some(output) && !(picture.on && output == 0) => tr("Here now"),
                Some(Some(n)) if !(picture.on && *n == 0) => self.output_name(*n),
                Some(_) if picture.on => tr("In One picture"),
                _ => self.streams.plugin_sources.borrow().get(&id).map(|s| s.lock().unwrap().about().description).unwrap_or_default(),
            };
            let why = if picture.on && output != 0 && (place == Some(Some(0)) || self.carries_alone(&id)) && !self.can_carry_without(&id, output) {
                tr("The picture needs a camera that has no virtual camera of its own.")
            } else {
                String::new()
            };
            Choice { look: self.source_look(&id), id, name, detail, why }
        }).collect();
        choices.extend(self.picture_choice(output, picture.on));
        choices
    }

    /// The joined picture as a place's list has it. None when there's no plugin for it at all.
    fn picture_choice(&self, output: u32, on: bool) -> Option<Choice> {
        let known = self.state.borrow().builtins.iter().find(|p| p.name == ONE_PICTURE).map(|p| (tr(&p.title), p.icon.clone()));
        let (name, icon) = known?;
        let detail = if self.picture_plugin().is_none() { tr("Off in Plugins") } else if on && output == 0 { tr("Here now") } else { String::new() };
        let why = if output == 0 { String::new() } else { tr("Only {camera} can show it.").field("camera", self.output_name(0)) };
        Some(Choice { id: PICTURE_ID.into(), name, detail, look: SourceLook { icon, ..Default::default() }, why })
    }

    /// Where a source goes: the virtual camera it has, Some(None) for one that is only in the picture, None for one that isn't used.
    fn place_of_source(&self, id: &str) -> Option<Option<u32>> {
        let flow = self.streams.flow.borrow();
        let state = self.state.borrow();
        let grid = state.grid.borrow();
        if let Some(output) = grid.output_of(id) {
            // The Browser camera whose place a browser came to can wait for the next one somewhere else
            return flow.at(output).is_none_or(|there| there.id_str() == id || grid.keeps(there.id_str())).then_some(Some(output));
        }
        if grid.holds(id) {
            return Some(None);
        }
        flow.sessions.find(Some(id)).map(|s| Some(s.slot()).filter(|n| *n < MAX_STREAMS))
    }

    /// Whether the picture goes out on `id` because nothing goes to the first virtual camera itself and no other camera could carry it.
    fn carries_alone(&self, id: &str) -> bool {
        let state = self.state.borrow();
        let grid = state.grid.borrow();
        let (on_it, carriers) = (grid.at(0).map(|c| c.source.clone()), grid.carriers());
        drop(grid);
        let on = state.picture.on;
        drop(state);
        // One that isn't there could carry it again later, not now
        on && carriers.iter().any(|c| c == id) && !on_it.iter().chain(&carriers).any(|other| other != id && self.can_run(other)) && (carriers.len() == 1 && on_it.is_none() || self.can_run(id))
    }

    /// Whether a camera has a picture to give now: it streams or is about to, or it's there while nothing streams.
    fn can_run(&self, id: &str) -> bool {
        let flow = self.streams.flow.borrow();
        let s = &flow.sessions;
        let starts = flow.is_coming(id) || s.pending.as_ref().is_some_and(|p| p.id_str() == id);
        self.source_there(id) && (s.streams.is_empty() || s.is_streaming_from(Some(id)) || starts)
    }

    /// Whether taking `id` out would leave the picture that is out with no camera to go out on.
    fn is_needed(&self, id: &str) -> bool {
        let under_it = { let state = self.state.borrow(); let grid = state.grid.borrow(); state.picture.on && grid.output_of(id) == Some(0) };
        self.carries_alone(id) || (under_it && !self.can_carry_without(id, 0))
    }

    /// Whether the picture can still go out once `id`, the camera it's drawn on, has gone to `output`.
    fn can_carry_without(&self, id: &str, output: u32) -> bool {
        let state = self.state.borrow();
        let grid = state.grid.borrow();
        let moved_past = goes_nowhere(output) && !grid.is_sent(id);
        moved_past || grid.at(output).map(|c| c.source.clone()).into_iter().chain(grid.carriers()).any(|other| other != id && self.can_run(&other))
    }

    /// What a place is called: its virtual camera as apps list it, or just its number.
    pub(crate) fn output_name(&self, output: u32) -> String {
        if goes_nowhere(output) {
            return tr("Camera {n}").field("n", output + 1);
        }
        self.services.as_ref().map_or_else(String::new, |s| s.outputs.slot_label(output))
    }

    /// The source picked for a virtual camera. One camera alone is whatever the picker shows.
    fn camera_at(&self, output: u32) -> Option<String> {
        let grid = self.state.borrow().grid.clone();
        let grid = grid.borrow();
        let camera = grid.at(output)?;
        let shown = (grid.len() == 1 && grid.holds(&camera.source)).then(|| self.selected_now()).flatten();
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
        let on = self.state.borrow().picture.on;
        if on || grid.borrow().only_in_picture(id) {
            return self.put_beside_picture(output, id);
        }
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
            let (id, used) = (id.to_string(), grid.borrow().holds(id));
            self.with_flow(move |flow, host| match there {
                Some(old) if flow.runs(&old) => if used { flow.replace(host, &old, &id, output) } else { flow.stop_stream(host, old.id.as_deref()) },
                waiting => {
                    if let Some(old) = waiting {
                        flow.forget_queued(host, old.id_str()); // its place is gone
                    }
                    if used {
                        flow.start_next_to(host, &id);
                    }
                }
            });
            return self.process();
        }
        self.pick_from_grid();
        if !self.slot_is_ready(output) {
            self.ask_once_for_slots();
        }
        self.process();
    }

    /// put_camera while the joined picture is on, or for a camera that was only in it. Whoever leaves a place stays in the picture if it's
    /// to be seen there, and a camera picked for the first place takes that from the picture.
    fn put_beside_picture(self: &Rc<Self>, output: u32, id: &str) {
        let grid = self.state.borrow().grid.clone();
        let from = grid.borrow().output_of(id);
        let missing = Some(output).filter(|n| self.is_streaming() && !self.slot_is_ready(*n)).or_else(|| from.filter(|from| self.runs_into_nothing(output, *from)));
        if let Some(missing) = missing {
            let id = id.to_string();
            return self.once_set_up(missing, move |w| w.put_camera(output, &id));
        }
        let picture = self.state.borrow().picture.clone();
        let takes_over = picture.on && output == 0;
        let before = grid.borrow().sources();
        let gone: Vec<String> = {
            let mut grid = grid.borrow_mut();
            let old = grid.at(output).map(|c| c.source.clone()).filter(|old| old != id);
            let leave = |grid: &mut Grid, old: String| {
                if picture.on && shows(&picture, &old) && grid.has_room() {
                    grid.keep_in_picture(&old);
                }
            };
            match (grid.output_of(id), old) {
                (Some(from), _) if from == output => {}
                (Some(from), _) if from != 0 || !picture.on => grid.swap(from, output),
                (_, old) => {
                    grid.put(id, output);
                    match old {
                        // The picture has lost the camera it was drawn on: the one that was here takes over
                        Some(old) if picture.on && !grid.takes(0) && grid.carriers().is_empty() => {
                            grid.put(&old, 0);
                        }
                        Some(old) => leave(&mut grid, old),
                        None => {}
                    }
                }
            }
            before.into_iter().filter(|old| !grid.keeps(old)).collect()
        };
        self.name_cameras();
        self.schedule_save();
        let start = [id.to_string()];
        self.with_flow(|flow, host| flow.settle(host, &gone, &start));
        if takes_over {
            self.tell_picture("take-off", Vec::new());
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
        if self.remove_beside_picture(output) {
            return;
        }
        let running = self.streaming_to(output);
        let grid = self.state.borrow().grid.clone();
        // One that joined by itself is only stopped, and leaves what's picked here alone
        let guest = running.as_ref().is_some_and(|s| !grid.borrow().holds(s.id_str()) && !self.is_the_picked_one(s.id_str()));
        let picked = grid.borrow().at(output).map(|c| c.source.clone()).filter(|_| !guest);
        if let Some(id) = &picked {
            if (!goes_nowhere(output) && grid.borrow().placed() < 2) || self.carries_alone(id) {
                return;
            }
            grid.borrow_mut().remove(id);
            // Nothing waits there for a virtual camera any more, and the banner that says so goes too
            self.state.borrow_mut().banners.source_is_back(id);
            self.schedule_save();
        }
        self.with_flow(move |flow, host| {
            if let Some(id) = &picked {
                flow.forget_queued(host, id);
            }
            if let Some(source) = running {
                flow.stop_reason = "taking the camera out of the Cameras window";
                flow.stop_stream(host, source.id.as_deref());
            }
            flow.pick_from_grid(host);
        });
    }

    /// remove_camera for the place with the joined picture, and for a camera that is in the picture too, which it stays in. False for any other.
    fn remove_beside_picture(self: &Rc<Self>, output: u32) -> bool {
        let state = self.state.borrow();
        let (picture, grid) = (state.picture.clone(), state.grid.clone());
        drop(state);
        let Some(id) = grid.borrow().at(output).map(|c| c.source.clone()).or_else(|| (output == 0).then(String::new)).filter(|id| picture.on && (output == 0 || shows(&picture, id))) else { return false };
        if output == 0 {
            if grid.borrow().placed() == usize::from(!id.is_empty()) {
                return true; // the last one stays
            }
            if !id.is_empty() {
                grid.borrow_mut().keep_in_picture(&id);
            }
            self.schedule_save();
            self.tell_picture("take-off", Vec::new());
        } else {
            grid.borrow_mut().keep_in_picture(&id);
            self.schedule_save();
            self.with_flow(|flow, host| flow.settle(host, &[], &[]));
        }
        self.process();
        true
    }

    /// A running camera would go from one place to another whose virtual camera isn't there yet.
    fn runs_into_nothing(&self, from: u32, to: u32) -> bool {
        !self.slot_is_ready(to) && self.streaming_to(from).is_some()
    }

    /// Two virtual cameras' cameras change places, the running ones without starting again.
    pub fn swap_cameras(self: &Rc<Self>, a: u32, b: u32) {
        // The joined picture only goes out on the first one
        if a == b || a.max(b) >= MAX_STREAMS || (self.state.borrow().picture.on && a.min(b) == 0) {
            return;
        }
        // Nor does it lose the only camera that can carry it
        if [(a, b), (b, a)].into_iter().any(|(from, to)| self.camera_at(from).is_some_and(|id| self.carries_alone(&id) && !self.can_carry_without(&id, to))) {
            return;
        }
        if let Some((_, missing)) = [(a, b), (b, a)].into_iter().find(|(from, to)| self.runs_into_nothing(*from, *to)) {
            return self.once_set_up(missing, move |w| w.swap_cameras(a, b));
        }
        // One that goes past the virtual cameras can have nothing to show it there, and one that comes from there can start
        let grid = self.state.borrow().grid.clone();
        let moved: Vec<(String, bool)> = [a, b].into_iter().filter_map(|n| grid.borrow().at(n).map(|c| c.source.clone())).map(|id| { let used = grid.borrow().holds(&id); (id, used) }).collect();
        self.with_flow(move |flow, host| {
            flow.swap_slots(host, a, b);
            let turned = |now: bool| moved.iter().filter(|(id, used)| *used != now && grid.borrow().holds(id) == now).map(|(id, _)| id.clone()).collect::<Vec<_>>();
            let (gone, start) = (turned(false), turned(true));
            if !gone.is_empty() || !start.is_empty() {
                flow.settle(host, &gone, &start);
            }
        });
        if ![a, b].into_iter().all(|n| self.slot_is_ready(n) || self.camera_at(n).is_none()) {
            self.ask_once_for_slots();
        }
    }

    /// Add a source, for this virtual camera or the joined picture: the window comes back once that dialog is shut.
    fn add_source_for(self: &Rc<Self>, output: Option<u32>) {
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
        match output {
            Some(output) => self.put_camera(output, id),
            None => {
                self.use_in_picture(Some(id), true);
                self.tell_picture("camera-added", vec![id.into()]);
            }
        }
        let grid = self.state.borrow().grid.clone();
        // Its card has what it takes to connect it, like the Browser camera's link
        if !self.is_streaming() && grid.borrow().holds(id) {
            self.with_flow(|flow, host| if !flow.sessions.waking { host.select_device(Some(id)) });
            self.process();
        }
        true
    }

    /// Add a source is shut. A phone paired while others stream isn't picked by anyone, so it's found among the sources that are new.
    pub(crate) fn add_source_closed(self: &Rc<Self>) {
        self.state.borrow_mut().adding_camera = false;
        let Some((output, known)) = self.cameras.adding.borrow_mut().take() else { return };
        let grid = self.state.borrow().grid.clone();
        let new = self.source_choices().into_iter().map(|(id, _)| id).rfind(|id| !known.contains(id) && !grid.borrow().keeps(id));
        // Not when put_added has done it already
        if let Some(id) = new.filter(|_| output.and_then(|n| self.camera_at(n)).is_none_or(|there| known.contains(&there))) {
            *self.cameras.adding.borrow_mut() = Some((output, known));
            self.put_added(&id);
            *self.cameras.adding.borrow_mut() = None;
        }
        self.open_cameras();
        if output.is_none() {
            self.set_editing(true);
        }
    }

    // ── Several cameras in one picture ──

    /// The plugin that makes the joined picture, while it runs.
    pub(crate) fn picture_plugin(&self) -> Option<(String, PictureSpec)> {
        let state = self.state.borrow();
        state.slots.iter().filter(|s| s.stopped.is_none()).find_map(|s| Some((s.info.name.clone(), s.picture.clone()?)))
    }

    fn tell_picture(self: &Rc<Self>, callback: &str, args: Vec<serde_json::Value>) {
        let Some((plugin, spec)) = self.picture_plugin() else { return };
        self.state.borrow_mut().ui_event(&plugin, UiEvent { ui: spec.id, callback: callback.into(), args });
        self.process();
    }

    /// Several cameras in one picture was picked for the first place: its editor opens, where it's put on. While its plugin is off,
    /// switching that on is the Plugins tab's, as it takes a restart.
    fn pick_picture(self: &Rc<Self>) {
        if self.picture_plugin().is_none() {
            let _ = self.ui.invoke("close-cameras", &[]);
            return crate::settings::switch_on(self, ONE_PICTURE);
        }
        self.set_editing(true);
        self.tell_picture("picked", Vec::new());
    }

    /// Another layout from the main window, which people see right away.
    pub(crate) fn pick_picture_layout(self: &Rc<Self>, at: usize) {
        let name = self.state.borrow().picture.layouts.get(at).cloned();
        if let Some(name) = name {
            self.tell_picture("layout-picked", vec![name.into()]);
        }
    }

    /// Host::open_picture, and the pencil in the main window.
    pub fn open_picture_editor(self: &Rc<Self>) {
        if !self.cameras.open.get() {
            self.open_cameras();
        }
        self.set_editing(true);
    }

    /// The picture's editor comes up in place of the grid, or goes. The cameras that are only in the picture run meanwhile.
    fn set_editing(self: &Rc<Self>, on: bool) {
        if self.cameras.editing.get() == on || (on && self.picture_plugin().is_none()) {
            return;
        }
        self.pick_for(None);
        self.cameras.editing.set(on);
        self.tell_picture(if on { "shown" } else { "closed" }, Vec::new());
        self.picture_changed();
        self.show_cameras();
        let _ = crate::same::set(&self.ui, "cameras-editing", SValue::Bool(on));
        self.update_thumbnails();
    }

    /// The joined picture went out or not any more, or its editor came or went, also along with a window in the tray: the cameras that
    /// are only in it start or stop.
    pub(crate) fn picture_changed(self: &Rc<Self>) {
        let on = self.state.borrow().picture.on;
        let grid = self.state.borrow().grid.clone();
        let wanted = on || (self.cameras.editing.get() && !crate::asleep::is_away());
        if grid.borrow_mut().set_joined(on, wanted) {
            self.with_flow(|flow, host| {
                flow.follow_uses(host);
                // The cards may be those of a camera that was only in the picture, which would go out on its own in place of the one picked for that
                flow.pick_from_grid(host);
            });
        }
        self.refresh_tiles();
    }

    // ── Cameras with no virtual camera ──

    /// The plugin that sends streams on to other programs, while it runs.
    fn sender_plugin(&self) -> Option<(String, StreamSender)> {
        let state = self.state.borrow();
        state.slots.iter().filter(|s| s.stopped.is_none()).find_map(|s| Some((s.info.name.clone(), s.sender.clone()?)))
    }

    /// What that plugin is called, on or off. None when there is none for this system.
    pub(crate) fn sender_words(&self) -> Option<StreamSender> {
        self.sender_plugin().map(|(_, sender)| sender).or_else(|| {
            self.state.borrow().builtins.iter().find(|p| p.name == SENDS).map(|p| StreamSender { name: tr(&p.title), icon: p.icon.clone() })
        })
    }

    /// A plugin sends other streams on than before: cameras with no virtual camera start or stop with that.
    pub(crate) fn sends_changed(self: &Rc<Self>) {
        let sent = self.state.borrow().sends.values().flatten().cloned().collect();
        let grid = self.state.borrow().grid.clone();
        if grid.borrow_mut().set_sent(sent) {
            self.with_flow(|flow, host| flow.follow_uses(host));
            self.refresh_tiles();
        }
    }

    /// The button on a place that sends its camera on to other programs, or stops that. With the plugin off it leads to switching it on.
    fn send_camera(self: &Rc<Self>, output: u32) {
        let Some(id) = self.streaming_to(output).map(|s| s.id_str().to_string()).or_else(|| self.camera_at(output)) else { return };
        let Some((plugin, _)) = self.sender_plugin() else {
            let _ = self.ui.invoke("close-cameras", &[]);
            return crate::settings::switch_on(self, SENDS);
        };
        let on = !self.state.borrow().grid.borrow().is_sent(&id);
        if on {
            // Only the stream the cards show gets the plugin's step
            self.with_flow(|flow, host| flow.focus_stream(host, &id));
        }
        let args = vec![id.as_str().into(), self.camera_name(&id).into(), on.into()];
        self.state.borrow_mut().ui_event(&plugin, UiEvent { ui: SENDER.into(), callback: SEND.into(), args });
        self.process();
    }

    /// The button on a place that puts its camera in the joined picture: the editor opens with it in there.
    fn join_picture(self: &Rc<Self>, output: u32) {
        let Some(id) = self.camera_at(output) else { return };
        if self.picture_plugin().is_none() {
            return self.pick_picture();
        }
        self.set_editing(true);
        self.tell_picture("camera-added", vec![id.into()]);
    }

    /// FlowHost::nowhere_to_go: a camera a person started has a place that says so, and one that came by itself gets a banner.
    pub(crate) fn nowhere_to_go(self: &Rc<Self>, id: &str) {
        let grid = self.state.borrow().grid.clone();
        if grid.borrow().keeps(id) {
            self.name_cameras();
            return self.open_cameras();
        }
        let text = tr("All {n} virtual cameras are taken. It can still go into One picture or to other programs such as OBS.").field("n", MAX_SLOTS);
        let place = IssueAction { label: tr("Pick where it goes"), does: IssueDoes::StartAgain { source_id: Some(id.into()), before: None } };
        self.state.borrow_mut().banners.show(&format!("nowhere:{id}"), Issue {
            title: tr("{name} joined").field("name", self.camera_name(id)), text, actions: vec![place], kind: "info".into(), details: String::new(), tell_dismiss: false,
        }, Until::CameraConnectsOrStops(id.into()));
        self.process();
    }

    /// HostSources::use_in_picture.
    pub(crate) fn use_in_picture(self: &Rc<Self>, id: Option<&str>, on: bool) {
        let Some(id) = id else { return self.add_source_for(None) };
        let grid = self.state.borrow().grid.clone();
        let (mut gone, mut start) = (Vec::new(), Vec::new());
        if on {
            let here = grid.borrow().only_in_picture(id) || grid.borrow().past_cameras(id);
            if !here && (self.place_of_source(id).is_some() || !(grid.borrow().keeps(id) || grid.borrow().has_room())) {
                return;
            }
            if !here {
                grid.borrow_mut().keep_in_picture(id);
            }
            // Switched off again by now, the picture starts it once it's back
            if self.state.borrow().picture.on || self.cameras.editing.get() || grid.borrow().is_sent(id) {
                start.push(id.to_string());
            }
        } else {
            // The one it's drawn on has a place of its own once the picture isn't there
            let carries = self.state.borrow().picture.on && grid.borrow().output_of(id) == Some(0);
            if self.is_needed(id) || (!carries && !grid.borrow().only_in_picture(id) && !grid.borrow().past_cameras(id)) {
                return;
            }
            grid.borrow_mut().remove(id);
            gone.push(id.to_string());
        }
        self.name_cameras();
        self.schedule_save();
        self.with_flow(|flow, host| flow.settle(host, &gone, &start));
    }

    /// Keeps what Host::camera_name answers, for the plugin that sends streams on under their names.
    pub(crate) fn keep_source_names(&self) {
        if self.sender_plugin().is_some() {
            let names = self.source_choices().into_iter().collect();
            self.state.borrow_mut().source_names = names;
        }
    }

    /// Keeps what Host::cameras answers. True when it's another list, which the plugins that show it have to hear.
    pub(crate) fn tell_cameras(&self) -> bool {
        let on = self.state.borrow().picture.on;
        let mut cameras: Vec<CameraInfo> = self.source_choices().into_iter().map(|(id, name)| {
            let place = self.place_of_source(&id);
            let used = place.is_some() || self.state.borrow().grid.borrow().keeps(&id);
            let own = place.flatten().filter(|n| !(on && *n == 0) && !goes_nowhere(*n)).map(|n| self.output_name(n)).unwrap_or_default();
            let running = self.streams.flow.borrow().sessions.is_streaming_from(Some(&id));
            let placed = self.state.borrow().grid.borrow().output_of(&id).is_some();
            CameraInfo { look: self.source_look(&id), place: own, placed, used, running, there: true, needed: self.is_needed(&id), name, id }
        }).collect();
        // Those that are gone for now, like an unplugged webcam
        let kept = self.state.borrow().grid.borrow().kept();
        for id in kept.into_iter().filter(|id| !cameras.iter().any(|c| c.id == *id)).collect::<Vec<_>>() {
            let place = self.place_of_source(&id).flatten().filter(|n| !(on && *n == 0) && !goes_nowhere(*n)).map(|n| self.output_name(n)).unwrap_or_default();
            let placed = self.state.borrow().grid.borrow().output_of(&id).is_some();
            cameras.push(CameraInfo { name: self.camera_name(&id), look: self.source_look(&id), place, placed, used: true, running: false, there: false, needed: self.is_needed(&id), id });
        }
        cameras.sort_by_key(|c| !c.used);
        let mut state = self.state.borrow_mut();
        if state.cameras == cameras {
            return false;
        }
        state.cameras = cameras;
        state.bus.emit(Event::Custom { name: CAMERAS_CHANGED.into(), data: serde_json::Value::Null });
        true
    }

    // ── What it shows ──

    /// Brings the places up to date while the window is open.
    pub(crate) fn show_cameras(&self) {
        if !self.cameras.open.get() {
            return;
        }
        let cameras = self.services.as_ref().map_or(1, |s| s.outputs.max_slots()).min(MAX_SLOTS);
        let count = if cameras == MAX_SLOTS && (self.cameras.more.get() || self.uses_more_places()) { MAX_STREAMS } else { cameras };
        while self.cameras.places.row_count() > count as usize {
            self.cameras.places.remove(self.cameras.places.row_count() - 1);
        }
        let all_taken = count == MAX_SLOTS && (0..count).all(|n| self.place(n).filled);
        let _ = crate::same::set(&self.ui, "cameras-can-add", SValue::Bool(all_taken));
        for output in 0..count {
            let row = self.place_row(output);
            match self.cameras.places.row_data(output as usize) {
                Some(old) if crate::same::equal(&old, &row) => {}
                Some(_) => self.cameras.places.set_row_data(output as usize, row),
                None => self.cameras.places.push(row),
            }
        }
        let _ = crate::same::set(&self.ui, "camera-columns", SValue::Number(columns(count as usize) as f64));
        if self.cameras.editing.get() {
            self.show_picture_words();
        }
    }

    /// The words around the picture's editor: its title, what people see meanwhile and what the button does.
    fn show_picture_words(&self) {
        let Some((_, spec)) = self.picture_plugin() else { return };
        let picture = self.state.borrow().picture.clone();
        let camera = self.output_name(0);
        let out = self.streaming_to(0).is_some_and(|s| s.has_session());
        let status = if picture.on && !picture.unseen && !out && self.streams.flow.borrow().sessions.streams.iter().any(|s| s.has_session()) {
            tr(NO_CARRIER)
        } else if picture.on && !picture.unseen {
            (if out { tr("On {camera} now") } else { tr("Will be on {camera} when you stream") }).field("camera", &camera)
        } else if !out {
            tr("Not on {camera} yet").field("camera", &camera)
        } else {
            let shown = if picture.on { picture.layout.clone() } else { self.streaming_to(0).map(|s| s.kind.name()).unwrap_or_default() };
            // Translators: fills {what} in "{camera} still shows {what}"
            let what = if shown.is_empty() { tr("the picture from before") } else { shown };
            // Translators: {what} is a layout's name, a kind of camera or "the picture from before"
            tr("{camera} still shows {what}").field("camera", &camera).field("what", what)
        };
        let _ = crate::same::set(&self.ui, "picture-title", text(spec.short));
        let _ = crate::same::set(&self.ui, "picture-status", text(status));
        let _ = crate::same::set(&self.ui, "picture-unseen", SValue::Bool(picture.unseen));
        let _ = crate::same::set(&self.ui, "picture-changed", SValue::Bool(picture.layout.is_empty()));
        let _ = crate::same::set(&self.ui, "picture-can-show", SValue::Bool(picture.can_show));
        let _ = crate::same::set(&self.ui, "picture-show-text", text(tr("Show on {camera}").field("camera", &camera)));
    }

    /// Whether a camera has one of the places past the virtual cameras, picked there or having joined by itself.
    fn uses_more_places(&self) -> bool {
        let picked = self.state.borrow().grid.borrow().uses_more_places();
        picked || self.streams.flow.borrow().sessions.streams.iter().any(|s| (MAX_SLOTS..MAX_STREAMS).contains(&s.slot()))
    }

    fn place_row(&self, output: u32) -> SValue {
        let label = self.output_name(output);
        let place = self.place(output);
        let thumb = self.streams.thumb(if place.joined { PICTURE_ID } else { &place.id }).filter(|_| place.filled);
        let spec = self.picture_plugin().map(|(_, spec)| spec);
        let (short, picture_icon) = spec.map(|s| (s.short, s.icon)).unwrap_or_default();
        let cameras: Vec<SValue> = place.cameras.iter().map(|c| SValue::Struct(Struct::from_iter(self.source_icon(&c.id).into_iter().chain([
            ("name".to_string(), text(c.name.as_str())), ("dim".to_string(), SValue::Bool(!c.missing.is_empty())),
        ])))).collect();
        let sender = self.sender_words().filter(|_| place.past);
        let sends = self.sender_plugin().is_some();
        let missing: Vec<&str> = place.cameras.iter().map(|c| c.missing.as_str()).filter(|m| !m.is_empty()).collect();
        let named = |s: String| text(s.field("name", &place.name));
        let look = look_fields(if place.joined {
            SourceLook { icon: picture_icon.clone(), ..Default::default() }
        } else if place.filled {
            self.source_look(&place.id)
        } else {
            SourceLook::default()
        });
        SValue::Struct(Struct::from_iter(look.into_iter().chain([
            ("filled".to_string(), SValue::Bool(place.filled)),
            ("name".to_string(), text(place.name.as_str())),
            ("state".to_string(), text(place.state)),
            ("kind".to_string(), text(place.kind)),
            ("problem".to_string(), text(place.problem)),
            ("hint".to_string(), text(place.hint)),
            ("asks".to_string(), text(if place.can_set_up { crate::extra_cameras::system_asks() } else { String::new() })),
            ("has-thumb".to_string(), SValue::Bool(thumb.is_some())),
            ("thumb".to_string(), SValue::Image(thumb.unwrap_or_default())),
            ("can-start".to_string(), SValue::Bool(place.can_start)),
            ("can-set-up".to_string(), SValue::Bool(place.can_set_up)),
            ("can-remove".to_string(), SValue::Bool(place.can_remove)),
            ("start-label".to_string(), named(tr("Start {name}"))),
            ("remove-label".to_string(), named(tr("Take {name} out"))),
            ("set-up-label".to_string(), text(tr("Set up {camera}").field("camera", &label))),
            ("change-label".to_string(), text(tr("Change what goes to {camera}").field("camera", &label))),
            ("joined".to_string(), SValue::Bool(place.joined)),
            ("also".to_string(), SValue::Bool(place.also)),
            ("picture-name".to_string(), text(short)),
            ("picture-icon".to_string(), text(picture_icon)),
            ("cameras".to_string(), SValue::Model(ModelRc::new(VecModel::from(cameras)))),
            ("missing".to_string(), text(missing.join(" "))),
            ("output".to_string(), text(label)),
            ("unused".to_string(), SValue::Bool(place.unused)),
            ("sent".to_string(), SValue::Bool(place.sent)),
            ("sender".to_string(), text(sender.as_ref().map(|s| s.name.as_str()).unwrap_or_default())),
            ("sender-icon".to_string(), text(sender.map(|s| s.icon).unwrap_or_default())),
            ("sender-off".to_string(), SValue::Bool(!sends)),
            ("picture-off".to_string(), SValue::Bool(self.picture_plugin().is_none())),
        ])))
    }

    /// What goes to a virtual camera and how it's doing: the stream there, or else what's picked for it.
    fn place(&self, output: u32) -> Place {
        let flow = self.streams.flow.borrow();
        let s = &flow.sessions;
        let running = flow.at(output);
        let picture = self.state.borrow().picture.clone();
        if picture.on && output == 0 {
            return self.joined_place(&flow, running, &picture);
        }
        let Some(id) = running.as_ref().map(|s| s.id_str().to_string()).or_else(|| self.camera_at(output)) else { return Place::default() };
        let name = running.as_ref().map_or_else(|| self.camera_name(&id), |s| s.kind.name());
        let last = { let state = self.state.borrow(); let grid = state.grid.borrow(); grid.placed() < 2 && grid.output_of(&id).is_some_and(|n| !goes_nowhere(n)) && !picture.on } || self.is_the_picked_one(&id);
        let also = picture.on && shows(&picture, &id);
        let last = last || (!also && self.carries_alone(&id));
        let (past, sent, used) = { let state = self.state.borrow(); let grid = state.grid.borrow(); (goes_nowhere(output), grid.is_sent(&id), grid.has_use(&id)) };
        let mut place = Place { filled: true, id, name, can_remove: !last, also, past, sent: past && sent, unused: past && !used, ..Place::default() };
        if let Some(source) = running {
            (place.state, place.kind, place.problem) = doing(&source, same(&s.pending, &source), flow.cover.on());
            return place;
        }
        let there = self.source_there(&place.id);
        place.can_set_up = !self.slot_is_ready(output);
        place.can_start = there && !place.can_set_up && !place.unused && !s.streams.is_empty();
        place.problem = if !there {
            place.hint = tr("Connect it again or pick something else here.");
            tr("It isn't connected.")
        } else if let Some(why) = self.state.borrow().banners.start_problem(&place.id) {
            why.to_string()
        } else if place.can_set_up {
            place.hint = format!("{} {}", tr("Press Set up to add it."), crate::extra_cameras::system_asks());
            self.streams.slots.failed.borrow().clone().unwrap_or_else(|| tr("This virtual camera isn't set up yet."))
        } else if place.unused {
            let goes = if self.sender_words().is_some() { tr("Send this one to other programs or put it in One picture.") } else { tr("Put this one in One picture.") };
            place.hint = format!("{} {goes}", tr("Only the first {n} cameras get a virtual camera.").field("n", MAX_SLOTS));
            tr("Off until you pick where it goes.")
        } else {
            String::new()
        };
        place
    }

    /// The place with the joined picture on it, whose stream is that of the camera it's drawn on.
    fn joined_place(&self, flow: &crate::stream_flow::StreamFlow, running: Option<SourceRef>, picture: &PictureNow) -> Place {
        let streams = !flow.sessions.streams.is_empty();
        let (others, only) = {
            let state = self.state.borrow();
            let grid = state.grid.borrow();
            let own = grid.at(0).map(|c| c.source.clone());
            (grid.placed() > usize::from(own.is_some()), own.into_iter().chain(grid.picture_only()).collect::<Vec<_>>())
        };
        let mut cameras: Vec<Member> = picture.cameras.iter().map(|(id, name)| {
            let known = self.source_there(id) || name.is_empty();
            let name = if known { self.camera_name(id) } else { name.clone() };
            let runs = !streams || flow.sessions.is_streaming_from(Some(id));
            Member { missing: if runs { String::new() } else { tr("{name} isn't streaming.").field("name", &name) }, id: id.clone(), name }
        }).collect();
        for id in only.into_iter().filter(|id| !shows(picture, id)) {
            let name = self.camera_name(&id);
            cameras.push(Member { missing: tr("{name} isn't in this layout.").field("name", &name), id, name });
        }
        let mut place = Place { filled: true, joined: true, name: tr("One picture"), cameras, can_remove: others, ..Place::default() };
        match running {
            Some(source) => {
                (place.state, place.kind, place.problem) = doing(&source, same(&flow.sessions.pending, &source), flow.cover.on());
                place.id = source.id_str().into();
            }
            None if streams => place.problem = tr(NO_CARRIER),
            None => {}
        }
        place
    }

    /// The place in the window a stream's own picture is on. None for the camera under the joined picture, unless it has another place.
    pub(crate) fn place_shown(&self, source: &SourceRef) -> Option<u32> {
        let state = self.state.borrow();
        let past = state.grid.borrow().output_of(source.id_str()).filter(|n| goes_nowhere(*n));
        past.or_else(|| Some(source.slot()).filter(|n| *n < MAX_STREAMS && !(*n == 0 && state.picture.on)))
    }

    /// A new picture of a stream, on its place.
    pub(crate) fn show_camera_picture(&self, output: u32, image: &slint::Image) {
        let Some(SValue::Struct(mut row)) = self.cameras.places.row_data(output as usize).filter(|_| self.cameras.open.get()) else { return };
        row.set_field("has-thumb".into(), SValue::Bool(true));
        row.set_field("thumb".into(), SValue::Image(image.clone()));
        self.cameras.places.set_row_data(output as usize, SValue::Struct(row));
    }

    /// How big a place draws its picture, in logical pixels. None while the picture's editor hides the places.
    pub(crate) fn camera_picture_size(&self) -> Option<(f32, f32)> {
        let side = |name: &str| match self.ui.get_property(name) {
            Ok(SValue::Number(n)) if n >= 1.0 => Some(n as f32),
            _ => None,
        };
        side("camera-picture-width").zip(side("camera-picture-height")).filter(|_| !self.cameras.editing.get())
    }

    /// For scenes: the first places stream a picture that fades from these colours, and nothing brings them up to date after.
    pub(crate) fn pretend_cameras_run(&self, colours: &[[u8; 3]]) {
        self.cameras.open.set(false);
        let places = &self.cameras.places;
        for (at, colour) in colours.iter().enumerate() {
            let Some(SValue::Struct(mut row)) = places.row_data(at) else { return };
            let past = goes_nowhere(at as u32);
            for (field, value) in [("has-thumb", SValue::Bool(true)), ("thumb", SValue::Image(faded(*colour))), ("state", text(tr("{fps} fps").field("fps", 30))),
                ("kind", text("status_ok")), ("problem", text("")), ("hint", text("")), ("asks", text("")), ("can-start", SValue::Bool(false)), ("can-set-up", SValue::Bool(false)),
                ("unused", SValue::Bool(false)), ("sent", SValue::Bool(past && at % 2 == 0)), ("also", SValue::Bool(past && at % 2 == 1))] {
                row.set_field(field.into(), value);
            }
            places.set_row_data(at, SValue::Struct(row));
        }
    }

    /// For scenes: tiles of streams that run.
    pub(crate) fn pretend_tiles(&self, names: &[&str], colours: &[[u8; 3]]) {
        self.pretend_tiles_with(names, colours.iter().map(|colour| faded(*colour)).collect(), (&tr("Live"), "status_ok"));
    }

    /// The same with these pictures, and this under each name.
    pub(crate) fn pretend_tiles_with(&self, names: &[&str], pictures: Vec<slint::Image>, (state, kind): (&str, &str)) {
        let rows: Vec<SValue> = names.iter().enumerate().map(|(at, name)| {
            let output = match at as u32 {
                n if !goes_nowhere(n) => tr("to {output}").field("output", crate::session::output_label(n)),
                n if n % 2 == 0 => tr("to {output}").field("output", self.sender_words().map(|s| s.name).unwrap_or_default()),
                _ => tr("in One picture"),
            };
            let look = SourceLook { icon: "phone".into(), system: "android".into(), colour: String::new() };
            SValue::Struct(Struct::from_iter(look_fields(look).into_iter().chain([
                ("id".to_string(), text(*name)), ("name".to_string(), text(*name)), ("output".to_string(), text(output)), ("stop-label".to_string(), text(tr("Stop streaming {name}").field("name", *name))),
                ("state".to_string(), text(state)), ("kind".to_string(), text(kind)), ("focused".to_string(), SValue::Bool(at == 0)),
                ("joined".to_string(), SValue::Bool(false)),
                ("layouts".to_string(), SValue::Model(ModelRc::new(VecModel::<SValue>::default()))), ("layout".to_string(), SValue::Number(-1.0)),
            ])))
        }).collect();
        let pictures: Vec<SValue> = pictures.into_iter().map(SValue::Image).collect();
        let _ = self.ui.set_property("tile-thumbs", SValue::Model(ModelRc::new(VecModel::from(pictures))));
        let _ = self.ui.set_property("tiles", SValue::Model(ModelRc::new(VecModel::from(rows))));
    }
}

/// A picture for scenes that fades from this colour.
fn faded(colour: [u8; 3]) -> slint::Image {
    let (width, height) = (320, 180);
    let pixels: Vec<u8> = (0..height).flat_map(|y| (0..width).flat_map(move |_| colour.map(|c| (u32::from(c) * (height * 2 - y) / (height * 2)) as u8))).collect();
    slint::Image::from_rgb8(slint::SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(&pixels, width, height))
}

/// Whether a camera is in the layout that goes out.
fn shows(picture: &PictureNow, id: &str) -> bool {
    picture.cameras.iter().any(|(camera, _)| camera == id)
}

/// How a stream is doing in a word or two, and the colour for that.
pub(crate) fn word(source: &SourceRef, covered: bool) -> (String, &'static str) {
    let st = source.state.borrow();
    let mic_alone = st.camera_off || st.session.as_ref().is_some_and(|s| s.worker.is_none());
    if st.trouble.is_some() && !st.connected {
        (tr("No video"), "status_warn")
    } else if st.recovering {
        // One that never gave a picture has nothing to go back to
        (if st.was_connected || mic_alone { tr("Reconnecting") } else { tr("Waiting") }, "status_warn")
    } else if mic_alone || covered && st.connected {
        (tr("Camera off"), "status_dim")
    } else if st.connected {
        (tr("Live"), "status_ok")
    } else if st.status.1 == "warn" {
        (tr("Waiting"), "status_warn")
    } else {
        (tr("Connecting"), "status_dim")
    }
}

/// How a stream is doing at its place: in a word or two, the colour for that, and what's wrong.
fn doing(source: &SourceRef, waits: bool, covered: bool) -> (String, &'static str, String) {
    let (state, kind) = if waits {
        (tr("Waiting"), "status_dim")
    } else if !source.has_session() {
        (tr("Starting"), "status_dim")
    } else {
        word(source, covered)
    };
    let st = source.state.borrow();
    let fps = st.fps_text.parse::<f32>().ok().filter(|_| kind == "status_ok");
    let trouble = matches!(st.status.1.as_str(), "warn" | "err") && !st.connected;
    (fps.map_or(state, |fps| tr("{fps} fps").field("fps", fps.round())), kind, if trouble { st.status.0.clone() } else { String::new() })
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

    #[test]
    fn a_place_says_why_its_virtual_camera_couldnt_be_added() {
        i_slint_backend_testing::init_no_event_loop();
        let dir = telescope_core::testing::scratch_dir("cameras-setup-failed");
        let config = telescope_core::config::ConfigFile::at(dir.join(telescope_core::config::CONFIG_FILENAME));
        let w = crate::window::build(config, |_| Vec::<Box<dyn telescope_core::plugin::Plugin>>::new(), None, None).unwrap();
        let grid = w.state.borrow().grid.clone();
        grid.borrow_mut().put("a", 0);
        grid.borrow_mut().put("b", 1);
        let there = std::sync::Arc::new(std::sync::Mutex::new(std::sync::Arc::new(crate::streams::NoSource) as std::sync::Arc<dyn telescope_core::source::StreamSource>));
        w.streams.plugin_sources.borrow_mut().insert("b".into(), there);
        assert!(w.place(1).can_set_up && w.place(1).problem == tr("This virtual camera isn't set up yet."), "{}", w.place(1).problem);
        w.set_status(&tr("Setting up more virtual cameras…"), "dim");
        w.pretend_slots_failed();
        assert_eq!(w.ui.get_property("status").unwrap(), text(tr("Not streaming")), "the setup is over");
        assert!(w.place(1).problem.contains("Close OBS") && w.place(1).can_set_up, "{}", w.place(1).problem);
    }
}
