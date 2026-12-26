//! Telescope patch: a `ComponentInstance` whose item tree can be dropped while its window is hidden and built again when it is shown.
//!
//! The handle the program holds (`Slot`) outlives the tree. Asleep it keeps the window adapter, the Rust callbacks, what the tree's
//! elements were set to and what the program sets meanwhile; awake it only adds the list of callbacks to what upstream does.

use crate::component::{ComponentDefinitionInner, ComponentInstanceInner};
use crate::eval::{eval_expression, load_property, EvalContext};
use crate::globals::GlobalStorage;
use crate::instance::{Instance, RepeaterOrConditional, SubComponentInstance};
use crate::Value;
use i_slint_compiler::langtype::Type as LangType;
use i_slint_compiler::llr;
use i_slint_core::item_tree::{ItemRc, ItemTreeVTable};
use i_slint_core::items::FocusReason;
use i_slint_core::model::{Model, ModelChangeListener, ModelChangeListenerBox, ModelRc};
use i_slint_core::window::{WindowAdapterRc, WindowInner};
use smol_str::SmolStr;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use vtable::VRc;

type Handler = Rc<dyn Fn(&[Value]) -> Value>;
/// A global's name ("" for the component itself) and a member's, normalised.
type Key = (SmolStr, SmolStr);

thread_local!(static MUTE: Cell<bool> = const { Cell::new(false) });

/// Whether `changed` handlers do nothing: a tree is being put back as it was, which is no change.
pub(crate) fn is_mute() -> bool {
    MUTE.get()
}

struct Muted;

impl Muted {
    fn new() -> Muted {
        MUTE.set(true);
        Muted
    }
}

impl Drop for Muted {
    fn drop(&mut self) {
        MUTE.set(false);
    }
}

/// What a `ComponentInstance` holds: its elements, or what's kept of them.
pub struct Slot {
    live: RefCell<Option<ComponentInstanceInner>>,
    pub(crate) adapter: OnceCell<WindowAdapterRc>,
    callbacks: RefCell<Vec<(Key, Handler)>>,
    asleep: RefCell<Option<Asleep>>,
    types: OnceCell<HashMap<SmolStr, LangType>>,
    waking: Cell<bool>,
    wanted: RefCell<Option<Rc<dyn Fn()>>>,
}

/// What stays of a dropped tree.
struct Asleep {
    definition: Option<ComponentDefinitionInner>,
    /// Every readable property of the component as it was, then as the program set it since.
    values: HashMap<Key, Value>,
    /// What the program set since, in order of each one's last set.
    late: Vec<Key>,
    tree: Saved,
    globals: Vec<SavedGlobal>,
}

struct SavedGlobal {
    index: usize,
    properties: Vec<(u32, Value)>,
    changes: Vec<(u32, Value)>,
}

impl SavedGlobal {
    fn each_value(&mut self, to: fn(&mut Value)) {
        self.properties.iter_mut().chain(&mut self.changes).for_each(|(_, v)| to(v));
    }
}

/// One sub-component's own state: what its elements were set to, as far as it isn't computed.
#[derive(Default)]
struct Saved {
    properties: Vec<(u32, Value)>,
    natives: Vec<(u32, &'static str, Value)>,
    subs: Vec<(u32, Saved)>,
    rows: Vec<(u32, Rows)>,
    /// What each `changed` handler last saw. One that sees something else on the way back runs, as it would have in a window that stayed.
    changes: Vec<(u32, Value)>,
    /// The item with the keyboard, of an item tree's root.
    focus: Option<u32>,
}

/// The rows of a `for` (or the one of an `if`, without a model).
struct Rows {
    model: Option<Value>,
    moves: Option<ModelChangeListenerBox<Moves>>,
    rows: Vec<(u32, Saved)>,
}

impl Rows {
    /// Which saved row is at each place of `now`, the model it has on the way back. None when its rows aren't the ones that were saved.
    fn places(&self, now: &Value) -> Option<Vec<Option<u32>>> {
        let as_they_were = || self.rows.last().map(|(r, _)| (0..=*r).map(Some).collect::<Vec<_>>());
        match (&self.model, now) {
            (None, _) => as_they_were(),
            (Some(Value::Model(before)), Value::Model(now)) if before == now => {
                self.moves.as_ref().map(|m| m.0.borrow().clone())
            }
            // An array in the .slint file is a new model each time
            (Some(Value::Model(before)), Value::Model(now)) => before.iter().eq(now.iter()).then(as_they_were)?,
            (Some(before), now) => (before == now).then(as_they_were)?,
        }
    }
}

/// Follows a model whose rows move while the window is away: which row each one was, None for a new one.
struct Moves(RefCell<Vec<Option<u32>>>);

impl Moves {
    fn follow(model: &ModelRc<Value>) -> ModelChangeListenerBox<Moves> {
        let moves = ModelChangeListenerBox::new(Moves(RefCell::new((0..model.row_count() as u32).map(Some).collect())));
        model.model_tracker().attach_peer(moves.as_ref().model_peer());
        moves
    }
}

/// As `RepeaterTracker` does with the elements of a window that stayed.
impl ModelChangeListener for Moves {
    fn row_changed(self: Pin<&Self>, _: usize) {}
    fn row_added(self: Pin<&Self>, index: usize, count: usize) {
        let mut rows = self.0.borrow_mut();
        let index = index.min(rows.len());
        rows.splice(index..index, std::iter::repeat_n(None, count));
    }
    fn row_removed(self: Pin<&Self>, index: usize, count: usize) {
        let mut rows = self.0.borrow_mut();
        let len = rows.len();
        rows.drain(index.min(len)..(index + count).min(len));
    }
    fn reset(self: Pin<&Self>) {
        self.0.borrow_mut().clear();
    }
}

impl Saved {
    fn is_empty(&self) -> bool {
        self.properties.is_empty() && self.natives.is_empty() && self.subs.is_empty() && self.rows.is_empty() && self.changes.is_empty() && self.focus.is_none()
    }

    fn each_value(&mut self, to: fn(&mut Value)) {
        self.properties.iter_mut().chain(&mut self.changes).for_each(|(_, v)| to(v));
        self.natives.iter_mut().for_each(|(_, _, v)| to(v));
        self.children().for_each(|s| s.each_value(to));
    }

    fn children(&mut self) -> impl Iterator<Item = &mut Saved> {
        self.subs.iter_mut().chain(self.rows.iter_mut().flat_map(|(_, r)| &mut r.rows)).map(|(_, s)| s)
    }

    /// Without the room the lists have to spare.
    fn shrink(&mut self) {
        self.properties = self.properties.drain(..).collect::<Vec<_>>();
        self.properties.shrink_to_fit();
        self.natives.shrink_to_fit();
        self.changes.shrink_to_fit();
        self.children().for_each(Saved::shrink);
        self.subs.shrink_to_fit();
        self.rows.shrink_to_fit();
    }

    fn count(&self) -> usize {
        self.properties.len() + self.natives.len() + self.subs.iter().map(|(_, s)| s.count()).sum::<usize>()
            + self.rows.iter().flat_map(|(_, r)| &r.rows).map(|(_, s)| s.count()).sum::<usize>()
    }
}

/// Texts of its own: a shared one would hold on to the memory of the document it came with.
fn own(value: &mut Value) {
    match value {
        Value::String(s) => *s = s.as_str().into(),
        Value::Struct(s) => {
            s.0 = s.0.drain(..).map(|(k, mut v)| { own(&mut v); (SmolStr::new(k.as_str()), v) }).collect::<Vec<_>>();
            s.0.shrink_to_fit();
        }
        _ => {}
    }
}

/// A picture on the graphics card keeps the card open.
fn forget_texture(value: &mut Value) {
    match value {
        Value::Image(image) if <&i_slint_core::graphics::ImageInner>::from(&*image).telescope_is_on_card() => *image = Default::default(),
        Value::Struct(s) => s.0.iter_mut().for_each(|(_, v)| forget_texture(v)),
        _ => {}
    }
}

/// Milliseconds each part of a wake took.
#[derive(Debug, Default, Clone, Copy)]
pub struct WakeTimes {
    /// create
    pub create: f64,
    /// callbacks
    pub callbacks: f64,
    /// restore
    pub restore: f64,
    /// settle
    pub settle: f64,
    /// late
    pub late: f64,
}

fn key(global: &str, name: &str) -> Key {
    let norm = i_slint_compiler::parser::normalize_identifier;
    (if global.is_empty() { SmolStr::default() } else { norm(global) }, norm(name))
}

impl Slot {
    /// Counted atomically: slint::Weak is cloned and dropped on other threads, and only its own thread gets at what is inside.
    #[allow(clippy::arc_with_non_send_sync)]
    pub(crate) fn new(inner: ComponentInstanceInner) -> Arc<Slot> {
        Arc::new(Slot { live: RefCell::new(Some(inner)), adapter: OnceCell::new(), callbacks: RefCell::default(), asleep: RefCell::default(), types: OnceCell::new(), waking: Cell::new(false), wanted: RefCell::default() })
    }

    /// The tree, None while asleep.
    pub(crate) fn live(&self) -> Option<ComponentInstanceInner> {
        self.live.borrow().clone()
    }

    pub(crate) fn adapter(&self) -> Result<&WindowAdapterRc, i_slint_core::api::PlatformError> {
        if let Some(adapter) = self.adapter.get() {
            return Ok(adapter);
        }
        let live = self.live().expect("a tree that never had a window can't be asleep");
        let adapter = live.window_adapter_ref()?.clone();
        Ok(self.adapter.get_or_init(|| adapter))
    }

    pub(crate) fn property_type(&self, name: &str) -> Option<&LangType> {
        let types = self.types.get_or_init(|| {
            self.live().map(|l| l.definition().properties().map(|(n, t)| (i_slint_compiler::parser::normalize_identifier(&n), t)).collect()).unwrap_or_default()
        });
        types.get(name).or_else(|| if name.contains('_') { types.get(&i_slint_compiler::parser::normalize_identifier(name)) } else { None })
    }

    pub(crate) fn get(&self, global: &str, name: &str) -> Option<Value> {
        match self.live() {
            Some(l) if global.is_empty() => l.get_property(name),
            Some(l) => l.get_global_property(global, name),
            None => self.asleep.borrow().as_ref()?.values.get(&key(global, name)).cloned(),
        }
    }

    pub(crate) fn set(&self, global: &str, name: &str, value: Value) -> Result<(), crate::api::SetPropertyError> {
        match self.live() {
            Some(l) if global.is_empty() => l.set_property(name, value),
            Some(l) => l.set_global_property(global, name, value),
            None => {
                let mut asleep = self.asleep.borrow_mut();
                let asleep = asleep.as_mut().ok_or(crate::api::SetPropertyError::NoSuchProperty)?;
                let key = key(global, name);
                if !asleep.values.contains_key(&key) {
                    return Err(crate::api::SetPropertyError::NoSuchProperty);
                }
                asleep.late.retain(|k| *k != key);
                asleep.late.push(key.clone());
                asleep.values.insert(key, value);
                Ok(())
            }
        }
    }

    pub(crate) fn set_callback(&self, global: &str, name: &str, handler: Handler) -> Result<(), ()> {
        if let Some(l) = self.live() {
            Self::install(&l, global, name, handler.clone())?;
        }
        let key = key(global, name);
        let mut callbacks = self.callbacks.borrow_mut();
        match callbacks.iter_mut().find(|(k, _)| *k == key) {
            Some((_, old)) => *old = handler,
            None => callbacks.push((key, handler)),
        }
        Ok(())
    }

    fn install(live: &ComponentInstanceInner, global: &str, name: &str, handler: Handler) -> Result<(), ()> {
        let call = move |args: &[Value]| handler(args);
        if global.is_empty() { live.set_callback(name, call) } else { live.set_global_callback(global, name, call) }
    }

    /// What builds the tree again when a function of it is called while it's asleep.
    pub(crate) fn when_wanted(&self, build: Rc<dyn Fn()>) {
        *self.wanted.borrow_mut() = Some(build);
    }

    pub(crate) fn invoke(&self, global: &str, name: &str, args: &[Value]) -> Option<Value> {
        if self.is_asleep() && !self.waking.get() {
            let build = self.wanted.borrow().clone();
            build.iter().for_each(|build| build());
        }
        match self.live() {
            Some(l) if global.is_empty() => l.invoke(name, args),
            Some(l) => l.invoke_global(global, name, args),
            None => {
                i_slint_core::debug_log!("Telescope: {}.{} was asked of a window that is put away", global, name);
                Some(Value::Void)
            }
        }
    }

    pub(crate) fn is_asleep(&self) -> bool {
        self.live.borrow().is_none()
    }

    /// Drops the tree; the window has to be hidden. `keep_definition` keeps what the compiler made of it. Gives how many values were kept.
    pub(crate) fn sleep(&self, keep_definition: bool) -> Result<usize, String> {
        if self.is_asleep() {
            if !keep_definition {
                if let Some(asleep) = self.asleep.borrow_mut().as_mut() {
                    asleep.definition = None;
                }
            }
            return Ok(0);
        }
        let adapter = self.adapter().map_err(|e| e.to_string())?.clone();
        let window = WindowInner::from_pub(adapter.window());
        if adapter.window().is_visible() {
            return Err("the window is shown".into());
        }
        if !window.active_popups().is_empty() {
            return Err("a popup is open".into());
        }
        self.property_type("");
        // What has changed until now is over before the values are looked at
        window.ensure_tree_instantiated();
        let live = self.live().ok_or("asleep")?;
        let definition = live.definition();
        let mut values = HashMap::new();
        for (name, _) in definition.properties() {
            if let Some(v) = live.get_property(&name) {
                values.insert(key("", &name), v);
            }
        }
        for global in definition.globals() {
            for (name, _) in definition.global_properties(&global).into_iter().flatten() {
                if let Some(v) = live.get_global_property(&global, &name) {
                    values.insert(key(&global, &name), v);
                }
            }
        }
        let instance = live.vrc();
        let focused = window.focus_item.borrow().upgrade();
        let mut tree = save_instance(instance, None, focused.as_ref());
        let mut globals = save_globals(instance);
        let count = tree.count() + globals.iter().map(|g| g.properties.len()).sum::<usize>();
        drop(focused);
        drop(live);
        let gone = self.live.borrow_mut().take();
        if let Some(gone) = &gone {
            let strong = VRc::strong_count(gone.vrc());
            if strong != 1 {
                i_slint_core::debug_log!("Telescope: a put away window is still held {} times", strong);
            }
        }
        drop(gone);
        let definition = keep_definition.then_some(definition);
        i_slint_core::properties::telescope_free_kept_nodes();
        // Only now that the elements are gone: among them each text would hold a page of its own
        tree.each_value(own);
        tree.shrink();
        globals.iter_mut().for_each(|g| g.each_value(own));
        values.values_mut().for_each(own);
        *self.asleep.borrow_mut() = Some(Asleep { definition, values, late: Vec::new(), tree, globals });
        Ok(count)
    }

    /// Lets go of the pictures on the graphics card among what's kept, before the card itself goes.
    pub(crate) fn forget_textures(&self) {
        if let Some(asleep) = self.asleep.borrow_mut().as_mut() {
            asleep.values.values_mut().for_each(forget_texture);
            asleep.tree.each_value(forget_texture);
            asleep.globals.iter_mut().for_each(|g| g.each_value(forget_texture));
        }
    }

    /// Builds the tree again as it was. `definition` is needed when sleep() didn't keep it.
    pub(crate) fn wake(&self, definition: Option<ComponentDefinitionInner>) -> Result<WakeTimes, String> {
        let mut times = WakeTimes::default();
        if !self.is_asleep() || self.waking.get() {
            return Ok(times);
        }
        let adapter = self.adapter.get().ok_or("no window")?.clone();
        // The values stay where they are until the tree is there: a change handler of the new one may have the program set or read some
        let (definition, tree, globals) = {
            let mut asleep = self.asleep.borrow_mut();
            let asleep = asleep.as_mut().ok_or("nothing to wake")?;
            let definition = definition.or_else(|| asleep.definition.clone()).ok_or("no definition")?;
            (definition, std::mem::take(&mut asleep.tree), std::mem::take(&mut asleep.globals))
        };
        let mut last = std::time::Instant::now();
        let mut lap = || {
            let now = std::time::Instant::now();
            let ms = (now - last).as_secs_f64() * 1e3;
            last = now;
            ms
        };
        self.waking.set(true);
        let muted = Muted::new();
        let live = definition.create_with_existing_window(adapter.clone());
        times.create = lap();
        for ((global, name), handler) in self.callbacks.borrow().iter() {
            let _ = Self::install(&live, global, name, handler.clone());
        }
        times.callbacks = lap();
        live.0.attach_to_window();
        restore_globals(live.vrc(), &globals);
        restore_instance(live.vrc(), &tree);
        times.restore = lap();
        // An `init` runs on what was just restored; a second pass puts back whatever they moved
        WindowInner::from_pub(adapter.window()).ensure_tree_instantiated();
        restore_globals(live.vrc(), &globals);
        restore_instance(live.vrc(), &tree);
        WindowInner::from_pub(adapter.window()).ensure_tree_instantiated();
        times.settle = lap();
        *self.live.borrow_mut() = Some(live.clone());
        let asleep = self.asleep.borrow_mut().take().ok_or("woken twice")?;
        // A list the program changed in place is already as it is now, and nobody told the handlers
        let mut missed = Vec::new();
        changed_globals(&live.vrc().globals, &globals, &mut missed);
        changed_instance(live.vrc(), &tree, &mut missed);
        drop(muted);
        missed.into_iter().for_each(|handler| handler());
        for k in &asleep.late {
            if let Some(v) = asleep.values.get(k) {
                let _ = if k.0.is_empty() { live.set_property(&k.1, v.clone()) } else { live.set_global_property(&k.0, &k.1, v.clone()) };
            }
        }
        WindowInner::from_pub(adapter.window()).ensure_tree_instantiated();
        if let Some(item) = focused_item(live.vrc(), &tree) {
            WindowInner::from_pub(adapter.window()).set_focus_item(&item, true, FocusReason::Programmatic);
        }
        self.waking.set(false);
        times.late = lap();
        Ok(times)
    }
}

fn same(a: &Value, b: &Value) -> bool {
    a == b
}

fn save_properties<I: From<usize>>(properties: &typed_index_collections::TiSlice<I, crate::erased::SubComponentProperty>, skip: &[usize]) -> Vec<(u32, Value)> {
    properties.raw.iter().enumerate()
        .filter(|(i, _)| !skip.contains(i))
        // Read first: a value that was animated is only free once it's read after the animation's end
        .map(|(i, p)| (i as u32, p.as_ref().get(), p.as_ref().telescope_is_free()))
        .filter(|(_, v, free)| *free && !matches!(v, Value::Void))
        .map(|(i, v, _)| (i, v))
        .collect()
}

fn restore_property(p: &crate::erased::SubComponentProperty, value: &Value) {
    if p.as_ref().telescope_is_free() && same(&p.as_ref().get(), value) {
        return;
    }
    p.as_ref().set(value.clone());
}

/// The state native items keep that the person made: where a page is scrolled to, what a field holds and its selection.
fn native_state(class: &str) -> &'static [&'static str] {
    match class {
        "Flickable" => &["content-x", "content-y"],
        "TextInput" => &["text", "cursor-position-byte-offset", "anchor-position-byte-offset"],
        _ => &[],
    }
}

fn save_instance(instance: &VRc<ItemTreeVTable, Instance>, repeated: Option<&llr::RepeatedElement>, focused: Option<&ItemRc>) -> Saved {
    let mut out = save_sub(&instance.root_sub_component, repeated, focused);
    out.focus = focused.filter(|f| VRc::ptr_eq(f.item_tree(), &VRc::into_dyn(instance.clone()))).map(|f| f.index());
    out
}

fn save_sub(sub: &Pin<Rc<SubComponentInstance>>, repeated: Option<&llr::RepeatedElement>, focused: Option<&ItemRc>) -> Saved {
    let unit = &sub.compilation_unit;
    let sc = &unit.sub_components[sub.sub_component_idx];
    let skip: Vec<usize> = repeated.map(|r| r.index_prop.into_iter().chain(r.data_prop).map(usize::from).collect()).unwrap_or_default();
    let mut out = Saved { properties: save_properties(&sub.properties, &skip), ..Default::default() };
    for (i, item) in sub.items.iter().enumerate() {
        for name in native_state(sc.items.raw[i].ty.class_name.as_str()) {
            if let Ok(v) = item.as_ref().get_property(name) {
                out.natives.push((i as u32, name, v));
            }
        }
    }
    if !sc.change_callbacks.is_empty() {
        let ctx = EvalContext::new(sub.clone());
        out.changes = sc.change_callbacks.iter().enumerate().map(|(i, (target, _))| (i as u32, load_property(&ctx, target))).collect();
    }
    for (i, nested) in sub.sub_components.iter().enumerate() {
        let s = save_sub(nested, None, focused);
        if !s.is_empty() {
            out.subs.push((i as u32, s));
        }
    }
    for (i, rep) in sub.repeaters.iter().enumerate() {
        let element = &sc.repeated.raw[i];
        let rows = rows_of(rep).into_iter().map(|(row, inst)| (row, save_instance(&inst, Some(element), focused))).filter(|(_, s)| !s.is_empty()).collect::<Vec<_>>();
        if !rows.is_empty() {
            let model = model_of(sub, i);
            let moves = if let Some(Value::Model(m)) = &model { Some(Moves::follow(m)) } else { None };
            out.rows.push((i as u32, Rows { model, moves, rows }));
        }
    }
    out
}

/// What a `for` goes over, None for an `if`.
fn model_of(sub: &Pin<Rc<SubComponentInstance>>, repeater: usize) -> Option<Value> {
    if sub.repeaters.raw[repeater].is_conditional() {
        return None;
    }
    let unit = &sub.compilation_unit;
    let expr = unit.code(&unit.sub_components[sub.sub_component_idx].repeated.raw[repeater].model);
    Some(eval_expression(&mut EvalContext::new(sub.clone()), &expr.get()))
}

fn rows_of(rep: &RepeaterOrConditional) -> Vec<(u32, VRc<ItemTreeVTable, Instance>)> {
    let start = rep.range().start;
    rep.instances_vec().into_iter().enumerate().map(|(i, inst)| ((start + i) as u32, inst)).collect()
}

/// The elements of each saved row that is still there, wherever it is now.
fn same_rows<'a>(sub: &Pin<Rc<SubComponentInstance>>, saved: &'a Saved) -> Vec<(VRc<ItemTreeVTable, Instance>, &'a Saved)> {
    let mut out = Vec::new();
    for (i, rows) in &saved.rows {
        let Some(rep) = sub.repeaters.raw.get(*i as usize) else { continue };
        let Some(places) = rows.places(&model_of(sub, *i as usize).unwrap_or(Value::Void)) else { continue };
        for (row, inst) in rows_of(rep) {
            let was = places.get(row as usize).copied().flatten();
            out.extend(was.and_then(|was| rows.rows.iter().find(|(r, _)| *r == was)).map(|(_, s)| (inst, s)));
        }
    }
    out
}

fn save_globals(instance: &VRc<ItemTreeVTable, Instance>) -> Vec<SavedGlobal> {
    let unit = &instance.root_sub_component.compilation_unit;
    (0..unit.globals.len()).filter_map(|index| {
        let g = instance.globals.get(index.into())?;
        let changes = unit.globals.raw[index].change_callbacks.iter().enumerate().map(|(i, (p, _))| (i as u32, Pin::as_ref(&g.properties[*p]).get()));
        g.native.is_none().then(|| SavedGlobal { index, properties: save_properties(&g.properties, &[]), changes: changes.collect() })
    }).collect()
}

/// A `changed` handler, ready to run.
type Handle = Box<dyn FnOnce()>;

/// The handlers of globals whose property isn't what they last saw.
fn changed_globals(storage: &Rc<GlobalStorage>, saved: &[SavedGlobal], out: &mut Vec<Handle>) {
    for s in saved {
        let Some(g) = storage.get(s.index.into()) else { continue };
        let unit = g.compilation_unit.clone();
        for ((_, before), (p, expr)) in s.changes.iter().zip(unit.globals.raw[s.index].change_callbacks.iter()) {
            if Pin::as_ref(&g.properties[*p]).get() != *before {
                let (storage, unit, code) = (Rc::downgrade(storage), unit.clone(), unit.code(expr));
                out.push(Box::new(move || {
                    eval_expression(&mut EvalContext::for_global(storage, unit), &code.get());
                }));
            }
        }
    }
}

fn changed_instance(instance: &VRc<ItemTreeVTable, Instance>, saved: &Saved, out: &mut Vec<Handle>) {
    changed_sub(&instance.root_sub_component, saved, out);
}

fn changed_sub(sub: &Pin<Rc<SubComponentInstance>>, saved: &Saved, out: &mut Vec<Handle>) {
    let unit = &sub.compilation_unit;
    let handlers = &unit.sub_components[sub.sub_component_idx].change_callbacks;
    if !saved.changes.is_empty() {
        let ctx = EvalContext::new(sub.clone());
        for ((_, before), (target, expr)) in saved.changes.iter().zip(handlers.iter()) {
            if load_property(&ctx, target) != *before {
                let (sub, code) = (sub.clone(), unit.code(expr));
                out.push(Box::new(move || {
                    eval_expression(&mut EvalContext::new(sub), &code.get());
                }));
            }
        }
    }
    for (i, s) in &saved.subs {
        if let Some(nested) = sub.sub_components.raw.get(*i as usize) {
            changed_sub(nested, s, out);
        }
    }
    same_rows(sub, saved).iter().for_each(|(inst, s)| changed_instance(inst, s, out));
}

/// The item that had the keyboard, if its row is still there.
fn focused_item(instance: &VRc<ItemTreeVTable, Instance>, saved: &Saved) -> Option<ItemRc> {
    fn below(sub: &Pin<Rc<SubComponentInstance>>, saved: &Saved) -> Option<ItemRc> {
        let nested = saved.subs.iter().find_map(|(i, s)| below(sub.sub_components.raw.get(*i as usize)?, s));
        nested.or_else(|| same_rows(sub, saved).iter().find_map(|(inst, s)| focused_item(inst, s)))
    }
    saved.focus.map(|index| ItemRc::new(VRc::into_dyn(instance.clone()), index)).or_else(|| below(&instance.root_sub_component, saved))
}

fn restore_globals(instance: &VRc<ItemTreeVTable, Instance>, saved: &[SavedGlobal]) {
    for s in saved {
        let Some(g) = instance.globals.get(s.index.into()) else { continue };
        for (p, v) in &s.properties {
            if let Some(p) = g.properties.raw.get(*p as usize) {
                restore_property(p, v);
            }
        }
    }
}

fn restore_static(sub: &Pin<Rc<SubComponentInstance>>, saved: &Saved) {
    for (i, v) in &saved.properties {
        if let Some(p) = sub.properties.raw.get(*i as usize) {
            restore_property(p, v);
        }
    }
    for (i, s) in &saved.subs {
        if let Some(nested) = sub.sub_components.raw.get(*i as usize) {
            restore_static(nested, s);
        }
    }
}

/// Native state is only set where it still differs once everything it may be computed from is back, so a bound one stays bound.
fn restore_natives(sub: &Pin<Rc<SubComponentInstance>>, saved: &Saved) {
    for (i, name, v) in &saved.natives {
        let Some(item) = sub.items.raw.get(*i as usize) else { continue };
        if item.as_ref().get_property(name).is_ok_and(|now| !same(&now, v)) {
            let _ = item.as_ref().set_property(name, v.clone(), None);
        }
    }
    for (i, s) in &saved.subs {
        if let Some(nested) = sub.sub_components.raw.get(*i as usize) {
            restore_natives(nested, s);
        }
    }
}

fn restore_rows(sub: &Pin<Rc<SubComponentInstance>>, saved: &Saved) {
    same_rows(sub, saved).iter().for_each(|(inst, s)| restore_instance(inst, s));
    for (i, s) in &saved.subs {
        if let Some(nested) = sub.sub_components.raw.get(*i as usize) {
            restore_rows(nested, s);
        }
    }
}

fn restore_instance(instance: &VRc<ItemTreeVTable, Instance>, saved: &Saved) {
    restore_static(&instance.root_sub_component, saved);
    instance.ensure_instantiated();
    restore_rows(&instance.root_sub_component, saved);
    restore_natives(&instance.root_sub_component, saved);
}
