// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Internal compiled-component / running-instance types used by
//! [`crate::api::ComponentDefinition`] and [`crate::api::ComponentInstance`].
//! The public API wraps these thin structs so downstream callers never
//! see the compilation-unit surface directly.

use crate::instance::Instance;
use crate::public_api;
use crate::{AnimationMode, Value};
use i_slint_compiler::expression_tree::BuiltinFunction;
use i_slint_compiler::langtype::Type as LangType;
use i_slint_compiler::llr::{CompilationUnit, Expression, GlobalComponent};
use i_slint_compiler::object_tree::PropertyVisibility;
use i_slint_compiler::parser::normalize_identifier;
use i_slint_core::item_tree::ItemTreeVTable;
use smol_str::SmolStr;
use std::rc::Rc;
use vtable::VRc;

/// Telescope patch: a compilation unit together with one shared copy of each of its expressions.
///
/// Each instance installs its bindings, handlers, models and function calls as closures that need an expression of their
/// own, and the interpreter deep-copied the expression for each one, so every row a repeater created copied every binding
/// of its component. The shared copies are keyed by the expression's (or its slot's) address, which stays put while the
/// unit lives, and are freed with the unit. An expression in a slot is moved out rather than copied, so it exists once. Expressions don't change after the unit is built, except through the internal
/// `CompilationResult::compilation_unit` API; handing the unit out there switches the sharing off (`unshare`).
pub struct Unit {
    unit: CompilationUnit,
    shared: std::cell::RefCell<
        std::collections::HashMap<usize, Rc<Expression>, std::hash::BuildHasherDefault<PtrHasher>>,
    >,
    /// Expressions moved out of their slot (keyed by the slot's address); the slot holds `MOVED` meanwhile.
    moved: std::cell::RefCell<
        std::collections::HashMap<usize, Rc<Expression>, std::hash::BuildHasherDefault<PtrHasher>>,
    >,
    unshared: std::cell::Cell<bool>,
    /// The bytes the unit was read from, which its expressions stay in (saved.rs), and the unpacked ones in use, by their place.
    packed: Option<crate::saved::Packed>,
    unpacked: std::cell::RefCell<
        std::collections::HashMap<usize, Unpacked, std::hash::BuildHasherDefault<PtrHasher>>,
    >,
}

/// What `Unit::unpack` remembers of a packed expression.
struct Unpacked {
    /// None after it ran once, which is all most ever do.
    e: Option<Rc<Expression>>,
    used: bool,
}

/// An expression for a closure to run later.
#[derive(Clone)]
pub enum Code {
    Here(Rc<Expression>),
    Packed(Rc<Unit>, usize),
}

impl Code {
    pub fn get(&self) -> Rc<Expression> {
        match self {
            Code::Here(e) => e.clone(),
            Code::Packed(unit, place) => unit.unpack(*place),
        }
    }
}

/// An expression to run now.
pub enum Read<'a> {
    Slot(std::cell::Ref<'a, Expression>),
    Unpacked(Rc<Expression>),
}

impl std::ops::Deref for Read<'_> {
    type Target = Expression;
    fn deref(&self) -> &Expression {
        match self {
            Read::Slot(e) => e,
            Read::Unpacked(e) => e,
        }
    }
}

thread_local! {
    /// The units with packed expressions, for `let_go_of_idle_code`.
    static PACKED: std::cell::RefCell<Vec<std::rc::Weak<Unit>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Drops the unpacked expressions that didn't run since the last call, in every window of this thread, and says how many.
pub fn let_go_of_idle_code() -> usize {
    PACKED.with_borrow_mut(|units| {
        units.retain(|unit| unit.strong_count() > 0);
        units.iter().filter_map(std::rc::Weak::upgrade).map(|unit| unit.let_go()).sum()
    })
}

/// How many windows with packed expressions this thread holds, for a test that they go.
pub fn packed_windows() -> usize {
    PACKED.with_borrow(|units| units.iter().filter(|unit| unit.strong_count() > 0).count())
}

/// What a slot holds once its expression lives in `Unit::moved`; nothing evaluates it, since every reader of such a slot goes through `Unit::shared_slot`.
const MOVED: &str = "telescope: expression moved to Unit::shared_slot";

#[derive(Default)]
pub struct PtrHasher(u64);

impl std::hash::Hasher for PtrHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(*b as u64);
        }
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Unit {
    pub fn new(unit: CompilationUnit) -> Self {
        Self {
            unit,
            shared: Default::default(),
            moved: Default::default(),
            unshared: Default::default(),
            packed: None,
            unpacked: Default::default(),
        }
    }

    /// A unit whose expressions are still in the bytes it was read from.
    pub fn with_packed(unit: CompilationUnit, packed: crate::saved::Packed) -> Rc<Self> {
        let unit = Rc::new(Self { packed: Some(packed), ..Self::new(unit) });
        PACKED.with_borrow_mut(|units| units.push(Rc::downgrade(&unit)));
        unit
    }

    #[cfg_attr(not(feature = "internal"), allow(dead_code))]
    pub fn packed(&self) -> Option<&crate::saved::Packed> {
        self.packed.as_ref()
    }

    /// Where `e` is packed, when it only stands in for an expression that is.
    fn place(&self, e: &Expression) -> Option<usize> {
        self.packed.as_ref().and_then(|_| crate::saved::Packed::place(e))
    }

    /// The expression at `place`, kept from the second time it's asked for until it goes unused.
    fn unpack(&self, place: usize) -> Rc<Expression> {
        use std::collections::hash_map::Entry;
        if let Some(Unpacked { e: Some(e), used }) = self.unpacked.borrow_mut().get_mut(&place) {
            *used = true;
            return e.clone();
        }
        let e = Rc::new(self.packed.as_ref().expect("only a packed unit has places").read(place));
        match self.unpacked.borrow_mut().entry(place) {
            Entry::Occupied(mut entry) => *entry.get_mut() = Unpacked { e: Some(e.clone()), used: true },
            Entry::Vacant(entry) => drop(entry.insert(Unpacked { e: None, used: true })),
        }
        e
    }

    fn let_go(&self) -> usize {
        let mut unpacked = self.unpacked.borrow_mut();
        let before = unpacked.len();
        unpacked.retain(|_, entry| std::mem::take(&mut entry.used));
        unpacked.shrink_to_fit();
        before - unpacked.len()
    }

    /// The expression in `slot`, to run now.
    pub fn read<'a>(&self, slot: &'a i_slint_compiler::llr::MutExpression) -> Read<'a> {
        let e = slot.borrow();
        match self.place(&e) {
            Some(place) => Read::Unpacked(self.unpack(place)),
            None => Read::Slot(e),
        }
    }

    /// The expression `e` stands in for, when a reader took it straight from its slot and runs it. That works, but tests hear about it.
    pub fn misread(&self, e: &Expression) -> Option<Rc<Expression>> {
        static TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let place = self.place(e)?;
        let told = TOLD.swap(true, std::sync::atomic::Ordering::Relaxed);
        if !told {
            log::warn!("A packed expression was read straight from its slot (PATCH.txt, eleventh change)");
        }
        debug_assert!(told, "a slot is read through Unit::read or Unit::code");
        Some(self.unpack(place))
    }

    /// The expression in `slot` for a closure; a slot is read through here and `shared_slot` only, or through `read` only.
    pub fn code(self: &Rc<Self>, slot: &i_slint_compiler::llr::MutExpression) -> Code {
        let place = self.place(&slot.borrow());
        place.map_or_else(|| Code::Here(self.shared_slot(slot)), |place| Code::Packed(self.clone(), place))
    }

    /// As `code`, for an expression of this unit that is in no slot.
    pub fn code_of(self: &Rc<Self>, e: &Expression) -> Code {
        self.place(e).map_or_else(|| Code::Here(self.shared(e)), |place| Code::Packed(self.clone(), place))
    }

    /// The shared copy of the expression in `slot`, which must be a slot of this unit read only through here. The first
    /// call moves the expression out instead of copying it, so the unit holds it once.
    pub fn shared_slot(&self, slot: &i_slint_compiler::llr::MutExpression) -> Rc<Expression> {
        let place = self.place(&slot.borrow());
        if let Some(place) = place {
            return self.unpack(place);
        }
        if self.unshared.get() {
            return Rc::new(slot.borrow().clone());
        }
        let key = slot as *const i_slint_compiler::llr::MutExpression as usize;
        let mut moved = self.moved.borrow_mut();
        if let Some(e) = moved.get(&key) {
            return e.clone();
        }
        let e = Rc::new(std::mem::replace(
            &mut *slot.borrow_mut(),
            Expression::StringLiteral(SmolStr::new_static(MOVED)),
        ));
        moved.insert(key, e.clone());
        e
    }

    /// The shared copy of `e`, which must be an expression of this unit.
    pub fn shared(&self, e: &Expression) -> Rc<Expression> {
        if let Some(place) = self.place(e) {
            return self.unpack(place);
        }
        if self.unshared.get() {
            return Rc::new(e.clone());
        }
        self.shared
            .borrow_mut()
            .entry(e as *const Expression as usize)
            .or_insert_with(|| Rc::new(e.clone()))
            .clone()
    }

    /// Whether every expression is still in its slot, which `saved` needs: true until the first instance.
    #[cfg_attr(not(feature = "internal"), allow(dead_code))]
    pub fn untouched(&self) -> bool {
        self.moved.borrow().is_empty()
    }

    /// The unit for a caller that may edit its expressions: copies made so far are dropped and later ones are not shared.
    #[cfg_attr(not(feature = "internal"), allow(dead_code))]
    pub fn unshare(&self) -> &CompilationUnit {
        self.unshared.set(true);
        self.shared.borrow_mut().clear();
        for (key, e) in self.moved.borrow_mut().drain() {
            // SAFETY: the key is the address of a slot inside self.unit, which sits in an Rc and is never changed in shape
            let slot = unsafe { &*(key as *const i_slint_compiler::llr::MutExpression) };
            *slot.borrow_mut() = Rc::try_unwrap(e).unwrap_or_else(|e| (*e).clone());
        }
        &self.unit
    }
}

impl std::ops::Deref for Unit {
    type Target = CompilationUnit;
    fn deref(&self) -> &CompilationUnit {
        &self.unit
    }
}

/// Pair of `TypeLoader`s retained alongside a compiled component for
/// internal tooling (highlight, live preview, LSP).
///
/// `type_loader` holds the post-pass state — the compiler's lowered object
/// tree, which `highlight.rs` walks to resolve elements to runtime items.
/// `raw_type_loader` is a snapshot taken *before* most passes run, which
/// the LSP hands to `common::DocumentCache::new_from_raw_parts` so its
/// panels see the tree as the user wrote it. Neither can be derived from
/// the other; passes are destructive.
#[derive(Clone, Default)]
pub struct TypeLoaders {
    #[cfg_attr(not(any(feature = "internal", feature = "internal-highlight")), allow(dead_code))]
    pub type_loader: Option<std::rc::Rc<i_slint_compiler::typeloader::TypeLoader>>,
    #[cfg_attr(not(feature = "internal-highlight"), allow(dead_code))]
    pub raw_type_loader: Option<std::rc::Rc<i_slint_compiler::typeloader::TypeLoader>>,
    /// The object-tree component of each public component, indexed like
    /// `CompilationUnit::public_components`. Highlighting and the LSP
    /// resolve elements against the exact component the definition was
    /// built from — a name lookup could hit a same-named component from
    /// another document.
    pub originals: std::rc::Rc<[std::rc::Rc<i_slint_compiler::object_tree::Component>]>,
}

/// Compiled component, one per exported public component in the
/// source file. Produced by [`build_from_source`] and held behind
/// [`crate::api::ComponentDefinition`].
#[derive(Clone)]
pub struct ComponentDefinitionInner {
    pub compilation_unit: Rc<Unit>,
    pub public_index: usize,
    /// `None` on both sides when the definition comes from a running
    /// instance without `TypeLoader` references.
    pub type_loaders: TypeLoaders,
}

impl ComponentDefinitionInner {
    pub fn name(&self) -> &str {
        self.public().name.as_str()
    }

    /// Instantiate the component.
    pub fn create(&self) -> ComponentInstanceInner {
        let vrc = Instance::new_with_window(
            self.compilation_unit.clone(),
            self.public_index,
            None,
            self.type_loaders.clone(),
        );
        ComponentInstanceInner(vrc)
    }

    /// Instantiate the component, reusing the given `WindowAdapter` instead
    /// of creating a fresh one via the backend selector.
    pub fn create_with_existing_window(
        &self,
        window_adapter: i_slint_core::window::WindowAdapterRc,
    ) -> ComponentInstanceInner {
        let vrc = Instance::new_with_window(
            self.compilation_unit.clone(),
            self.public_index,
            Some(window_adapter),
            self.type_loaders.clone(),
        );
        ComponentInstanceInner(vrc)
    }

    /// Instantiate the component and embed it at `parent_item_tree_index`
    /// in the given outer item tree. Used by the `ComponentFactory` path
    /// to embed an interpreter-built component inside a natively compiled
    /// one.
    pub fn create_embedded(
        &self,
        parent: vtable::VWeak<ItemTreeVTable>,
        parent_item_tree_index: u32,
    ) -> ComponentInstanceInner {
        let vrc = Instance::new_embedded(
            self.compilation_unit.clone(),
            self.public_index,
            self.type_loaders.clone(),
            parent,
            parent_item_tree_index,
        );
        ComponentInstanceInner(vrc)
    }

    fn public(&self) -> &i_slint_compiler::llr::PublicComponent {
        &self.compilation_unit.public_components[self.public_index]
    }

    /// Whether the root inherits `Window` or a non-windowed type such as
    /// `SystemTrayIcon`.
    #[cfg_attr(not(feature = "internal"), allow(dead_code))]
    pub fn top_level_type(&self) -> i_slint_compiler::llr::TopLevelComponentType {
        self.public().top_level_type
    }

    fn properties_with_info(
        &self,
    ) -> impl Iterator<Item = (SmolStr, LangType, PropertyVisibility)> + '_ {
        public_properties_info(&self.public().public_properties)
    }

    /// Iterator of `(name, type, visibility)` for every property, callback and
    /// function declared on this component. Exposed through the `internal`
    /// feature; the public `ComponentDefinition::properties()` / `callbacks()`
    /// / `functions()` helpers filter on top of it.
    #[cfg_attr(not(feature = "internal"), allow(dead_code))]
    pub fn properties_and_callbacks(
        &self,
    ) -> impl Iterator<Item = (SmolStr, LangType, PropertyVisibility)> + '_ {
        self.properties_with_info()
    }

    /// Iterator of `(name, type)` limited to property-typed declarations
    /// (excludes callbacks and functions).
    pub fn properties(&self) -> impl Iterator<Item = (SmolStr, LangType)> + '_ {
        self.properties_with_info()
            .filter(|(_, ty, _)| ty.is_property_type())
            .map(|(n, ty, _)| (n, ty))
    }

    pub fn callbacks(&self) -> impl Iterator<Item = SmolStr> + '_ {
        self.properties_with_info()
            .filter(|(_, ty, _)| matches!(ty, LangType::Callback(_)))
            .map(|(n, _, _)| n)
    }

    pub fn functions(&self) -> impl Iterator<Item = SmolStr> + '_ {
        self.properties_with_info()
            .filter(|(_, ty, _)| matches!(ty, LangType::Function(_)))
            .map(|(n, _, _)| n)
    }

    /// Names of every exported global declared by the compilation unit,
    /// listing aliases before the canonical component name.
    pub fn globals(&self) -> impl Iterator<Item = SmolStr> + '_ {
        self.compilation_unit
            .globals
            .iter()
            .filter(|g| visible_in_public_api(g))
            .flat_map(|g| g.aliases.iter().cloned().chain(std::iter::once(g.name.clone())))
    }

    fn global_by_name(&self, name: &str) -> Option<&GlobalComponent> {
        // Names on `GlobalComponent` preserve whatever form the compiler
        // stored (often source-form with dashes), so normalize both sides.
        let needle = normalize_identifier(name);
        self.compilation_unit.globals.iter().filter(|g| visible_in_public_api(g)).find(|g| {
            normalize_identifier(&g.name) == needle
                || g.aliases.iter().any(|a| normalize_identifier(a) == needle)
        })
    }

    pub fn global_properties_and_callbacks(
        &self,
        name: &str,
    ) -> Option<impl Iterator<Item = (SmolStr, LangType, PropertyVisibility)> + '_> {
        self.global_by_name(name).map(|g| public_properties_info(&g.public_properties))
    }

    pub fn global_properties(
        &self,
        name: &str,
    ) -> Option<impl Iterator<Item = (SmolStr, LangType)> + '_> {
        self.global_properties_and_callbacks(name)
            .map(|it| it.filter(|(_, ty, _)| ty.is_property_type()).map(|(n, ty, _)| (n, ty)))
    }

    pub fn global_callbacks(&self, name: &str) -> Option<impl Iterator<Item = SmolStr> + '_> {
        self.global_properties_and_callbacks(name).map(|it| {
            it.filter(|(_, ty, _)| matches!(ty, LangType::Callback(_))).map(|(n, _, _)| n)
        })
    }

    pub fn global_functions(&self, name: &str) -> Option<impl Iterator<Item = SmolStr> + '_> {
        self.global_properties_and_callbacks(name).map(|it| {
            it.filter(|(_, ty, _)| matches!(ty, LangType::Function(_))).map(|(n, _, _)| n)
        })
    }
}

fn public_properties_info<'a>(
    public_properties: &'a i_slint_compiler::llr::PublicProperties,
) -> impl Iterator<Item = (SmolStr, LangType, PropertyVisibility)> + 'a {
    // Return the source-form identifier (dashes preserved) so the
    // public API matches the names as written in the `.slint` file.
    public_properties.values().map(|p| (p.display_name.clone(), p.ty.clone(), p.visibility))
}

fn visible_in_public_api(g: &GlobalComponent) -> bool {
    // A builtin global has no public surface of its own in the API.
    g.exported && !g.is_builtin
}

/// Live instance of a compiled component.
///
/// `repr(transparent)` so the C++ side can treat the `#[repr(C)]`
/// `ComponentInstance` wrapping this as the `VRc` itself.
#[repr(transparent)]
pub struct ComponentInstanceInner(pub VRc<ItemTreeVTable, Instance>);

impl Clone for ComponentInstanceInner {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl ComponentInstanceInner {
    /// Access the underlying vtable VRc so host code can downgrade to a weak
    /// reference or forward it to the window adapter.
    pub fn vrc(&self) -> &VRc<ItemTreeVTable, Instance> {
        &self.0
    }

    pub fn get_property(&self, name: &str) -> Option<Value> {
        public_api::get(&self.0, name)
    }

    pub fn set_property(
        &self,
        name: &str,
        value: Value,
    ) -> Result<(), crate::api::SetPropertyError> {
        public_api::set(&self.0, name, value)
    }

    pub fn invoke(&self, name: &str, args: &[Value]) -> Option<Value> {
        public_api::invoke(&self.0, name, args)
    }

    pub fn set_callback(
        &self,
        name: &str,
        handler: impl Fn(&[Value]) -> Value + 'static,
    ) -> Result<(), ()> {
        public_api::set_callback(&self.0, name, Box::new(handler))
    }

    pub fn get_global_property(&self, global: &str, property: &str) -> Option<Value> {
        public_api::get_global(&self.0, global, property)
    }

    pub fn set_global_property(
        &self,
        global: &str,
        property: &str,
        value: Value,
    ) -> Result<(), crate::api::SetPropertyError> {
        public_api::set_global(&self.0, global, property, value)
    }

    pub fn set_global_callback(
        &self,
        global: &str,
        name: &str,
        handler: impl Fn(&[Value]) -> Value + 'static,
    ) -> Result<(), ()> {
        public_api::set_global_callback(&self.0, global, name, Box::new(handler))
    }

    pub fn invoke_global(&self, global: &str, name: &str, args: &[Value]) -> Option<Value> {
        public_api::invoke_global(&self.0, global, name, args)
    }

    /// Return a borrowed reference to the window adapter, creating one
    /// through the backend selector if necessary. The returned reference
    /// lives as long as the instance.
    pub fn window_adapter_ref(
        &self,
    ) -> Result<&i_slint_core::window::WindowAdapterRc, i_slint_core::api::PlatformError> {
        self.0.try_window_adapter()?;
        Ok(self.0.window_adapter.get().expect("window_adapter just initialized above"))
    }

    /// Whether the root inherits `Window` or a non-windowed type such as
    /// `SystemTrayIcon`.
    pub fn top_level_type(&self) -> i_slint_compiler::llr::TopLevelComponentType {
        let unit = &self.0.root_sub_component.compilation_unit;
        match self.0.public_component_index {
            Some(idx) => unit.public_components[idx].top_level_type,
            None => i_slint_compiler::llr::TopLevelComponentType::Window,
        }
    }

    /// Telescope patch: see `ComponentInstance::property_type`.
    #[cfg_attr(not(feature = "internal"), allow(dead_code))]
    pub fn property_type(&self, name: &str) -> Option<&LangType> {
        let public_index = self.0.public_component_index.unwrap_or(0);
        let unit = &self.0.root_sub_component.compilation_unit;
        let properties = &unit.public_components[public_index].public_properties;
        // Only a name with an underscore differs from its normalised form, so only that one is built.
        properties
            .get(name)
            .or_else(|| {
                if name.contains('_') { properties.get(&normalize_identifier(name)) } else { None }
            })
            .map(|p| &p.ty)
    }

    /// Definition this instance was created from.
    pub fn definition(&self) -> ComponentDefinitionInner {
        let public_index = self.0.public_component_index.unwrap_or(0);
        ComponentDefinitionInner {
            compilation_unit: self.0.root_sub_component.compilation_unit.clone(),
            public_index,
            type_loaders: self.0.type_loaders.clone(),
        }
    }
}

/// Telescope patch: the compiler's lists grow by doubling and the spare room would be held as long as the document is.
fn shrink_lists(unit: &mut CompilationUnit) {
    unit.sub_components.shrink_to_fit();
    for component in unit.sub_components.iter_mut() {
        component.properties.shrink_to_fit();
        component.callbacks.shrink_to_fit();
        component.functions.shrink_to_fit();
        component.items.shrink_to_fit();
        component.repeated.shrink_to_fit();
        component.sub_components.shrink_to_fit();
        component.property_init.shrink_to_fit();
        component.change_callbacks.shrink_to_fit();
        component.two_way_bindings.shrink_to_fit();
        component.const_properties.shrink_to_fit();
        component.init_code.shrink_to_fit();
        component.geometries.shrink_to_fit();
        component.prop_analysis.shrink_to_fit();
    }
}

/// Lower a compiled `Document` to a `CompilationUnit` and wrap each public
/// component in a `ComponentDefinitionInner`.
pub fn build_from_document(
    document: &i_slint_compiler::object_tree::Document,
    compiler_config: &i_slint_compiler::CompilerConfiguration,
    #[cfg_attr(not(feature = "internal-highlight"), allow(unused_mut))] mut type_loaders: TypeLoaders,
    animation_mode: AnimationMode,
) -> Vec<ComponentDefinitionInner> {
    let mut unit =
        i_slint_compiler::llr::lower_to_item_tree::lower_to_item_tree(document, compiler_config);
    if matches!(animation_mode, AnimationMode::Static) {
        make_static(&mut unit);
    }
    // Before `Unit` takes the addresses of the expression slots
    shrink_lists(&mut unit);
    let unit = Rc::new(Unit::new(unit));
    // `lower_to_item_tree` builds `public_components` from `exported_roots()`
    // in iteration order, so the indices line up.
    // Telescope patch: the compiler's object trees are only for highlighting and the language server, and keeping them
    // made every definition and instance hold the whole compiled document for as long as it lived
    #[cfg(feature = "internal-highlight")]
    {
        type_loaders.originals = document.exported_roots().collect();
    }
    #[cfg(not(feature = "internal-highlight"))]
    let type_loaders = {
        drop(type_loaders);
        TypeLoaders::default()
    };
    (0..unit.public_components.len())
        .map(|public_index| ComponentDefinitionInner {
            compilation_unit: unit.clone(),
            public_index,
            type_loaders: type_loaders.clone(),
        })
        .collect()
}

fn make_static(compilation_unit: &mut CompilationUnit) {
    fn make_expression_static(expression: &mut Expression) {
        let replacement = match expression {
            Expression::BuiltinFunctionCall { function, .. } => match function {
                BuiltinFunction::AnimationTick => Some(Expression::NumberLiteral(0.)),
                BuiltinFunction::RestartTimer | BuiltinFunction::UpdateTimers => {
                    Some(Expression::CodeBlock(Vec::new()))
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(replacement) = replacement {
            *expression = replacement;
        }
    }

    compilation_unit.for_each_expression(&mut |expression, _| {
        expression.borrow_mut().visit_recursive_mut(&mut make_expression_static);
    });
    for sub_component in &compilation_unit.sub_components {
        for popup in &sub_component.popup_windows {
            popup.position.borrow_mut().visit_recursive_mut(&mut make_expression_static);
        }
    }
    for sub_component in &mut compilation_unit.sub_components {
        sub_component.timers.clear();
        sub_component.animations.clear();
        for (_, binding) in &mut sub_component.property_init {
            binding.animation = None;
        }
    }
}

/// What [`build_from_source`] produces: the diagnostics, a map of public
/// component name → `ComponentDefinitionInner` for each exported root in the
/// document, and the extra document metadata that the `internal` API of
/// [`crate::CompilationResult`] exposes for the LSP and live preview.
pub struct BuildResult {
    pub diagnostics: Vec<i_slint_compiler::diagnostics::Diagnostic>,
    pub components: std::collections::HashMap<String, ComponentDefinitionInner>,
    #[cfg(feature = "internal")]
    pub watch_paths: Vec<std::path::PathBuf>,
    #[cfg(feature = "internal")]
    pub structs_and_enums: Vec<LangType>,
}

/// Compile a `.slint` source string.
pub async fn build_from_source(
    source_code: String,
    path: std::path::PathBuf,
    mut config: i_slint_compiler::CompilerConfiguration,
    animation_mode: AnimationMode,
) -> BuildResult {
    // If the native style should be used, resolve it here as we know the backend.
    if config.style.as_deref() == Some("native") {
        // On wasm, look at the browser user agent
        #[cfg(target_arch = "wasm32")]
        let target = web_sys::window()
            .and_then(|window| window.navigator().platform().ok())
            .map_or("wasm", |platform| {
                let platform = platform.to_ascii_lowercase();
                if platform.contains("mac")
                    || platform.contains("iphone")
                    || platform.contains("ipad")
                {
                    "apple"
                } else if platform.contains("android") {
                    "android"
                } else if platform.contains("win") {
                    "windows"
                } else if platform.contains("linux") {
                    "linux"
                } else {
                    "wasm"
                }
            });
        #[cfg(not(target_arch = "wasm32"))]
        let target = "";
        config.style = Some(
            i_slint_common::get_native_style(i_slint_backend_selector::HAS_NATIVE_STYLE, target)
                .to_string(),
        );
    }
    // Element inlining is off by default: the interpreter preserves
    // sub-components so `@children` and friends resolve at runtime via the
    // item tree. `SLINT_INLINING` forces it back on.
    if std::env::var_os("SLINT_INLINING").is_none() {
        config.inline_all_elements = false;
    }
    // Populate the LLR debug-info side table so highlight/live-preview can
    // map source-level elements back to runtime items.
    config.debug_info = true;
    let diag = i_slint_compiler::diagnostics::BuildDiagnostics::default();
    let (path, mut diag, loader, raw_loader) =
        i_slint_compiler::load_root_file_with_raw_type_loader(
            &path,
            &path,
            source_code,
            diag,
            config.clone(),
        )
        .await;
    #[cfg(feature = "internal")]
    let watch_paths = loader.all_files_to_watch().into_iter().collect();
    let error_result = |diagnostics| BuildResult {
        diagnostics,
        components: Default::default(),
        #[cfg(feature = "internal")]
        watch_paths: Vec::new(),
        #[cfg(feature = "internal")]
        structs_and_enums: Vec::new(),
    };
    if diag.has_errors() {
        return BuildResult {
            #[cfg(feature = "internal")]
            watch_paths,
            ..error_result(diag.into_iter().collect())
        };
    }
    let type_loader = std::rc::Rc::new(loader);
    let type_loaders = TypeLoaders {
        type_loader: Some(type_loader.clone()),
        raw_type_loader: raw_loader.map(std::rc::Rc::new),
        originals: Default::default(),
    };
    let doc = match type_loader.get_document(&path) {
        Some(doc) => doc,
        None => {
            return BuildResult {
                #[cfg(feature = "internal")]
                watch_paths,
                ..error_result(diag.into_iter().collect())
            };
        }
    };
    let mut components = std::collections::HashMap::new();
    for def in build_from_document(doc, &config, type_loaders, animation_mode) {
        components.insert(def.name().to_string(), def);
    }
    if components.is_empty() {
        diag.push_error_with_span("No component found".into(), Default::default());
    }
    #[cfg(feature = "internal")]
    let structs_and_enums = doc.used_types.borrow().structs_and_enums.clone();
    BuildResult {
        diagnostics: diag.into_iter().collect(),
        components,
        #[cfg(feature = "internal")]
        watch_paths,
        #[cfg(feature = "internal")]
        structs_and_enums,
    }
}
