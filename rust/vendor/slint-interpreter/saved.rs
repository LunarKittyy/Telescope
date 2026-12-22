//! Telescope patch: a compiled document written to bytes and read back, so a start can skip the compiler. PATCH.txt has what to do on a Slint update.
//!
//! Every type is listed field by field, so an update that adds a field or a variant stops this file from compiling. After `|` stands what's
//! left out, with what it reads back as: only the compiler, the code generators and the language server use those.

use i_slint_compiler::expression_tree::{BuiltinFunction, EasingCurve, ImageReference, MinMaxOp, MouseCursorInner, Unit};
use i_slint_compiler::langtype::{
    BuiltinPropertyInfo, BuiltinStruct, ConstantExpression, Enumeration, EnumerationValue, Function as FunctionType, KeyboardModifiers, Keys, NativeClass, Struct,
    StructName, Type,
};
use i_slint_compiler::layout::Orientation;
use i_slint_compiler::llr::*;
use i_slint_compiler::object_tree::PropertyVisibility;
use itertools::Either;
use smol_str::SmolStr;
use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use typed_index_collections::TiVec;

#[derive(Default)]
struct Writer<'a> {
    out: Vec<u8>,
    library: &'a str,
    /// The number of each text and shared type written so far; `places` finds a type again by its address, without writing it out to compare.
    texts: HashMap<String, usize>,
    shared: HashMap<(TypeId, Vec<u8>), usize>,
    places: HashMap<usize, usize>,
}

struct Reader<'a> {
    whole: &'a [u8],
    /// What is left of it.
    data: &'a [u8],
    library: &'a str,
    /// None once the document was read whole: nothing in it is new then.
    translate: Option<Translate<'a>>,
    known: &'a mut Known,
}

/// What stands for an `@tr`, by its context and its English.
pub type Translate<'a> = &'a dyn Fn(&str, &str) -> String;

/// The texts and shared types read so far, which later ones name by number.
#[derive(Default)]
struct Known {
    texts: Vec<SmolStr>,
    shared: Vec<Box<dyn Any>>,
    /// Where each shared type is written, with its number and where it ends.
    places: HashMap<usize, (usize, usize)>,
    /// What the texts that aren't in English said when the document was read, by where their `@tr` ends. A window keeps its language.
    said: HashMap<usize, SmolStr>,
}

/// A document that keeps its expressions as the bytes they were saved as: they take about a fortieth of the room, and most run once, or never.
pub struct Packed {
    data: Box<[u8]>,
    library: String,
    known: RefCell<Known>,
}

/// Set in the argument number that stands in for a packed expression; the rest of the number is where it is.
const PACKED: usize = 1 << (usize::BITS - 1);

impl Packed {
    /// Where the expression `e` stands in for is, if it's one of those.
    pub fn place(e: &Expression) -> Option<usize> {
        match e {
            Expression::FunctionParameterReference { index } if index & PACKED != 0 => Some(index & !PACKED),
            _ => None,
        }
    }

    pub fn read(&self, place: usize) -> Expression {
        let known = &mut *self.known.borrow_mut();
        let mut r = Reader { whole: &self.data, data: &self.data[place..], library: &self.library, translate: None, known };
        Expression::get(&mut r).expect("it was read from the same bytes before")
    }

    pub fn document(&self) -> &[u8] {
        &self.data
    }
}

/// Reads an expression and leaves only its place, unless it's as small as that itself.
fn pack(r: &mut Reader) -> Option<Expression> {
    let place = r.place();
    let e = Expression::get(r)?;
    Some(match e {
        Expression::StringLiteral(_) | Expression::NumberLiteral(_) | Expression::BoolLiteral(_) | Expression::EnumerationValue(_) => e,
        _ => Expression::FunctionParameterReference { index: place | PACKED },
    })
}

impl Writer<'_> {
    /// A number, seven bits to a byte.
    fn number(&mut self, mut n: u64) {
        while n >= 0x80 {
            self.out.push(n as u8 | 0x80);
            n >>= 7;
        }
        self.out.push(n as u8);
    }
}

impl<'a> Reader<'a> {
    fn place(&self) -> usize {
        self.whole.len() - self.data.len()
    }

    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (front, rest) = self.data.split_at_checked(n)?;
        self.data = rest;
        Some(front)
    }

    fn number(&mut self) -> Option<u64> {
        let (mut n, mut shift) = (0, 0);
        loop {
            let byte = self.bytes(1)?[0];
            n |= u64::from(byte & 0x7f).checked_shl(shift)?;
            if byte < 0x80 {
                return Some(n);
            }
            shift += 7;
        }
    }
}

trait Saved: Sized {
    fn put(&self, w: &mut Writer);
    fn get(r: &mut Reader) -> Option<Self>;
}

macro_rules! saved_number {
    ($($T:ty),*: $v:ident => $to:expr, $n:ident => $from:expr) => { $(
        impl Saved for $T {
            fn put(&self, w: &mut Writer) {
                let $v = *self;
                w.number($to);
            }
            fn get(r: &mut Reader) -> Option<Self> {
                let $n = r.number()?;
                $from
            }
        }
    )* };
}

saved_number!(u16, u32, u64, usize: v => v as u64, n => n.try_into().ok());
saved_number!(i8: v => u64::from(v as u8), n => Some(n as i8));
saved_number!(bool: v => u64::from(v), n => Some(n != 0));
saved_number!(char: v => u64::from(v), n => char::from_u32(n as u32));
// Back to front, since the last bytes of most are zero
saved_number!(f32: v => u64::from(v.to_bits().swap_bytes()), n => Some(f32::from_bits((n as u32).swap_bytes())));
saved_number!(f64: v => v.to_bits().swap_bytes(), n => Some(f64::from_bits(n.swap_bytes())));
saved_number!(PropertyIdx, FunctionIdx, CallbackIdx, SubComponentIdx, GlobalIdx, SubComponentInstanceIdx, ItemInstanceIdx, RepeatedElementIdx, TimerIdx, GridLayoutChildIdx:
    v => usize::from(v) as u64, n => Some((n as usize).into()));

macro_rules! saved_struct {
    ($T:ident { $($f:ident),* $(,)? $(| $($d:ident: $v:expr),* $(,)?)? }) => {
        impl Saved for $T {
            fn put(&self, w: &mut Writer) {
                let $T { $($f,)* $($($d: _,)*)? } = self;
                $($f.put(w);)*
            }
            fn get(r: &mut Reader) -> Option<Self> {
                Some($T { $($f: Saved::get(r)?,)* $($($d: $v,)*)? })
            }
        }
    };
}

macro_rules! saved_enum {
    ($T:ident { $($V:ident $(($($t:ident),*))? $({ $($f:ident),* $(| $($d:ident: $v:expr),*)? })?),* $(,)? } $(then $change:ident)?) => {
        const _: () = {
            enum Kind { $($V),* }
            impl Saved for $T {
                fn put(&self, w: &mut Writer) {
                    match self {
                        $($T::$V $(($($t),*))? $({ $($f,)* $($($d: _,)*)? })? => { w.out.push(Kind::$V as u8); $($($t.put(w);)*)? $($($f.put(w);)*)? })*
                    }
                }
                fn get(r: &mut Reader) -> Option<Self> {
                    let kind = r.bytes(1)?[0];
                    let read = loop {
                        $(if kind == Kind::$V as u8 {
                            break $T::$V $(($({ let $t = Saved::get(r)?; $t }),*))? $({ $($f: Saved::get(r)?,)* $($($d: $v,)*)? })?;
                        })*
                        return None;
                    };
                    $(let read = $change(read, r);)?
                    Some(read)
                }
            }
        };
    };
}

/// A path in the library's folder (its pictures and fonts) is written without that folder, which can be elsewhere on another computer.
impl Saved for SmolStr {
    fn put(&self, w: &mut Writer) {
        if let Some(known) = w.texts.get(self.as_str()) {
            return w.number(*known as u64 + 1);
        }
        w.texts.insert(self.to_string(), w.texts.len());
        w.number(0);
        let inside = self.replace('\\', "/").starts_with(&w.library.replace('\\', "/"));
        inside.put(w);
        let rest = if inside { &self[w.library.len()..] } else { self };
        rest.len().put(w);
        w.out.extend_from_slice(rest.as_bytes());
    }
    fn get(r: &mut Reader) -> Option<Self> {
        if let Some(known) = r.number()?.checked_sub(1) {
            return r.known.texts.get(known as usize).cloned();
        }
        let folder = if bool::get(r)? { r.library } else { "" };
        let length = usize::get(r)?;
        let text: SmolStr = [folder, std::str::from_utf8(r.bytes(length)?).ok()?].concat().into();
        if r.translate.is_some() {
            r.known.texts.push(text.clone());
        }
        Some(text)
    }
}

/// Types are written once and shared again when they're read.
impl<T: Saved + 'static> Saved for Arc<T> {
    fn put(&self, w: &mut Writer) {
        let place = Arc::as_ptr(self) as usize;
        let mut alone = Writer::default();
        if !w.places.contains_key(&place) {
            T::put(self, &mut alone);
        }
        let whole = (TypeId::of::<T>(), alone.out);
        let known = w.places.get(&place).or_else(|| w.shared.get(&whole)).copied();
        w.number(known.map_or(0, |id| id as u64 + 1));
        let id = known.unwrap_or_else(|| {
            T::put(self, w);
            w.shared.insert(whole, w.shared.len());
            w.shared.len() - 1
        });
        w.places.insert(place, id);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        let place = r.place();
        if let Some(known) = r.number()?.checked_sub(1) {
            return r.known.shared.get(known as usize)?.downcast_ref::<Self>().cloned();
        }
        if r.translate.is_none() {
            let (known, end) = *r.known.places.get(&place)?;
            r.data = &r.whole[end..];
            return r.known.shared.get(known)?.downcast_ref::<Self>().cloned();
        }
        let new = Arc::new(T::get(r)?);
        r.known.places.insert(place, (r.known.shared.len(), r.place()));
        r.known.shared.push(Box::new(new.clone()));
        Some(new)
    }
}

impl Saved for String {
    fn put(&self, w: &mut Writer) {
        SmolStr::new(self).put(w);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Some(SmolStr::get(r)?.into())
    }
}

impl<T: Saved> Saved for Box<T> {
    fn put(&self, w: &mut Writer) {
        T::put(self, w);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        T::get(r).map(Box::new)
    }
}

impl Saved for MutExpression {
    fn put(&self, w: &mut Writer) {
        self.borrow().put(w);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Some(pack(r)?.into())
    }
}

impl<T: Saved> Saved for Option<T> {
    fn put(&self, w: &mut Writer) {
        self.is_some().put(w);
        self.iter().for_each(|v| v.put(w));
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Some(if bool::get(r)? { Some(T::get(r)?) } else { None })
    }
}

impl<T: Saved> Saved for Vec<T> {
    fn put(&self, w: &mut Writer) {
        self.len().put(w);
        self.iter().for_each(|v| v.put(w));
    }
    fn get(r: &mut Reader) -> Option<Self> {
        let mut out = Vec::with_capacity(usize::get(r)?);
        while out.len() < out.capacity() {
            out.push(T::get(r)?);
        }
        Some(out)
    }
}

impl<K, T: Saved> Saved for TiVec<K, T> {
    fn put(&self, w: &mut Writer) {
        self.raw.put(w);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Vec::get(r).map(Self::from)
    }
}

impl<K: Saved + Ord, V: Saved> Saved for BTreeMap<K, V> {
    fn put(&self, w: &mut Writer) {
        self.len().put(w);
        self.iter().for_each(|(k, v)| {
            k.put(w);
            v.put(w);
        });
    }
    fn get(r: &mut Reader) -> Option<Self> {
        (0..usize::get(r)?).map(|_| <(K, V)>::get(r)).collect()
    }
}

macro_rules! saved_tuple {
    ($($T:ident $i:tt),*) => {
        impl<$($T: Saved),*> Saved for ($($T,)*) {
            fn put(&self, w: &mut Writer) {
                $(self.$i.put(w);)*
            }
            fn get(r: &mut Reader) -> Option<Self> {
                Some(($($T::get(r)?,)*))
            }
        }
    };
}

saved_tuple!(A 0, B 1);
saved_tuple!(A 0, B 1, C 2);

impl Saved for [u16; 4] {
    fn put(&self, w: &mut Writer) {
        self.iter().for_each(|v| v.put(w));
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Some([Saved::get(r)?, Saved::get(r)?, Saved::get(r)?, Saved::get(r)?])
    }
}

impl<A: Saved, B: Saved> Saved for Either<A, B> {
    fn put(&self, w: &mut Writer) {
        self.is_right().put(w);
        match self {
            Either::Left(v) => v.put(w),
            Either::Right(v) => v.put(w),
        }
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Some(if bool::get(r)? { Either::Right(B::get(r)?) } else { Either::Left(A::get(r)?) })
    }
}

impl Saved for BuiltinStruct {
    fn put(&self, w: &mut Writer) {
        SmolStr::new(<&str>::from(self)).put(w);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        SmolStr::get(r)?.parse().ok()
    }
}

/// At run time a native item is only asked for its class name and its properties' types.
impl Saved for BuiltinPropertyInfo {
    fn put(&self, w: &mut Writer) {
        self.ty.put(w);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Type::get(r).map(Self::new)
    }
}

impl Saved for BuiltinFunction {
    fn put(&self, w: &mut Writer) {
        format!("{self:?}").put(w);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Some(match SmolStr::get(r)?.as_str() {
            "ImplicitLayoutInfo(Horizontal)" => BuiltinFunction::ImplicitLayoutInfo(Orientation::Horizontal),
            "ImplicitLayoutInfo(Vertical)" => BuiltinFunction::ImplicitLayoutInfo(Orientation::Vertical),
            plain => plain.parse().ok()?,
        })
    }
}

/// The interpreter reads pictures from where they are and never embeds them.
impl Saved for ImageReference {
    fn put(&self, w: &mut Writer) {
        SmolStr::new(self.source().unwrap_or_default()).put(w);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Some(Some(SmolStr::get(r)?).filter(|source| !source.is_empty()).map_or(Self::None, Self::from_resolved))
    }
}

/// Puts the English of an `@tr` in the person's language as it's read, so one file serves every language.
fn translated(mut read: Expression, r: &mut Reader) -> Expression {
    if let Expression::BuiltinFunctionCall { function: BuiltinFunction::Translate, arguments, .. } = &mut read {
        if let [Expression::StringLiteral(text), Expression::StringLiteral(context), _, _, _, Expression::StringLiteral(plural), ..] = arguments.as_mut_slice() {
            if let Some(translate) = r.translate.filter(|_| plural.is_empty()) {
                let said = SmolStr::from(translate(context, text));
                if said != *text {
                    r.known.said.insert(r.place(), said);
                }
            }
            if let Some(said) = r.known.said.get(&r.place()) {
                *text = said.clone();
            }
        }
    }
    read
}

saved_enum!(Type {
    Invalid, Void, InferredProperty, InferredCallback, Callback(f), Function(f), ComponentFactory, Float32, Int32, String,
    Color, Duration, PhysicalLength, LogicalLength, Rem, Angle, Percent, Image, Bool, Model, PathData, Easing,
    Brush, Array(t), Struct(s), Enumeration(e), Keys, DataTransfer, UnitProduct(units), ElementReference, LayoutCache,
    ArrayOfU16, StyledText, MouseCursor, Closure,
});
saved_enum!(Unit { None, Percent, Phx, Px, Rem, Ms, Deg });
saved_struct!(FunctionType { return_type, args, arg_names });
saved_struct!(Struct { fields, field_defaults, name });
saved_enum!(StructName { None, User { name, field_order | node: Default::default(), rust_attributes: Vec::new() }, Builtin(b) });
saved_struct!(Enumeration { name, values, default_value | node: None, rust_attributes: Vec::new() });
saved_struct!(EnumerationValue { value, enumeration });
saved_struct!(NativeClass { parent, class_name, properties, builtin_struct | cpp_vtable_getter: String::new(), deprecated_aliases: HashMap::new() });
saved_struct!(KeyboardModifiers { alt, control, meta, shift });
saved_struct!(Keys { key, modifiers, ignore_shift, ignore_alt });
saved_enum!(ConstantExpression {
    StringLiteral(s), NumberLiteral(n, unit), BoolLiteral(b), EnumerationValue(e), Cast { from, to }, UnaryOp { sub, op }, Struct { ty, values },
    Array { element_ty, values },
});
saved_enum!(EasingCurve {
    Linear, CubicBezier(a, b, c, d), EaseInElastic, EaseOutElastic, EaseInOutElastic, EaseInBounce, EaseOutBounce, EaseInOutBounce, Spring(a),
});
type MouseCursor = MouseCursorInner<Expression>;
saved_enum!(MouseCursor { BuiltIn(e), CustomMouseCursor { image, hotspot_x, hotspot_y } });
saved_enum!(MinMaxOp { Min, Max });
saved_enum!(Orientation { Horizontal, Vertical });
saved_enum!(ArrayOutput { Slice, Model, Vector });
saved_enum!(FlexboxMeasureCell { Static { v_info }, Repeated(e), Fixed });
saved_enum!(BoxMeasureCell { Static { info }, Repeated(e) });
saved_enum!(RowChildTemplateInfo { Static { child_index }, Repeated { repeater_index, measure_at_cross_width } });
saved_struct!(LayoutRepeatedElement { repeater_index, row_child_templates, cross_width });
saved_struct!(GridLayoutRepeatedElement { new_row, repeater_index, row_child_templates });
saved_enum!(Expression {
    BuiltinFunctionCall { function, arguments | source_location: None },
    StringLiteral(s), NumberLiteral(n), BoolLiteral(b), KeysLiteral(k), PropertyReference(p), FunctionParameterReference { index },
    StoreLocalVariable { name, value }, ReadLocalVariable { name, ty }, StructFieldAccess { base, name }, ArrayIndex { array, index },
    Cast { from, to }, CodeBlock(c), CallBackCall { callback, arguments }, FunctionCall { function, arguments },
    ItemMemberFunctionCall { function }, ExtraBuiltinFunctionCall { return_ty, function, arguments }, PropertyAssignment { property, value },
    ModelDataAssignment { level, value }, ArrayIndexAssignment { array, index, value }, SliceIndexAssignment { slice_name, index, value },
    BinaryExpression { lhs, rhs, op }, UnaryOp { sub, op }, ImageReference { resource_ref, nine_slice },
    Condition { condition, true_expr, false_expr }, Array { element_ty, values, output }, Struct { ty, values }, EasingCurve(e),
    MouseCursor(m), LinearGradient { angle, stops }, RadialGradient { center, radius, stops }, ConicGradient { from_angle, center, stops },
    EnumerationValue(e), LayoutCacheAccess { layout_cache_prop, index, repeater_index, entries_per_item },
    GridRepeaterCacheAccess { layout_cache_prop, index, repeater_index, stride, child_offset, inner_repeater_index, entries_per_item },
    WithLayoutItemInfo { cells_variable, repeater_indices_var_name, repeater_steps_var_name, elements, orientation, repeated_cross_size, sub_expression },
    WithFlexboxLayoutItemInfo { cells_h_variable, cells_v_variable, flex_props_variable, repeater_indices_var_name, elements, repeated_cross_width, sub_expression },
    SolveFlexboxLayoutWithMeasure { data, repeater_indices, measure_cells }, BoxLayoutInfoOrthoWithMeasure { solve_data, padding_ortho, measure_cells },
    FlexboxLayoutInfoCrossAxisWithMeasure { arguments, measure_cells },
    WithGridInputData { cells_variable, repeater_indices_var_name, repeater_steps_var_name, elements, sub_expression }, MinMax { ty, op, lhs, rhs },
    EmptyComponentFactory, EmptyDataTransfer, TranslationReference { format_args, string_index, plural }, Closure { arg_name, expression },
    DebugHook { expression, id },
} then translated);

saved_enum!(NativeMemberKind { Property, Callback, Function });
saved_enum!(LocalMemberIndex { Property(i), Function(i), Callback(i), Timer(i), Native { item_index, prop_name, kind } });
saved_enum!(MemberReference { Global { global_index, member }, Relative { parent_level, local_reference } });
saved_struct!(LocalMemberReference { sub_component_path, reference });
impl Saved for Animation {
    fn put(&self, w: &mut Writer) {
        let (Animation::Static(e) | Animation::Transition(e)) = self;
        matches!(self, Animation::Transition(_)).put(w);
        e.put(w);
    }
    fn get(r: &mut Reader) -> Option<Self> {
        Some(if bool::get(r)? { Animation::Transition(pack(r)?) } else { Animation::Static(pack(r)?) })
    }
}
saved_enum!(BindingKind { Constant, Normal, State });
saved_struct!(BindingExpression { expression, animation, kind | use_count: Default::default() });
saved_struct!(GridLayoutChildLayoutInfo { layout_info_h, layout_info_v });
saved_struct!(TwoWayBinding { prop1, prop2, is_model, field_access });
saved_struct!(Property { name, ty | use_count: Default::default() });
saved_struct!(Callback { name, ret_ty, args, ty, needs_tracker | use_count: Default::default() });
saved_struct!(Function { name, ret_ty, args, code | use_count: Default::default() });
saved_struct!(ListViewInfo { content_y, content_height, content_width, listview_height, listview_width, prop_y, prop_height });
saved_struct!(RepeatedElement { model, index_prop, data_prop, dynamic_z, sub_tree, index_in_tree, listview, container_item_index });
saved_struct!(ComponentContainerElement { component_container_item_tree_index, component_container_items_index, component_placeholder_item_tree_index });
saved_struct!(Item { ty, name, index_in_tree });
saved_struct!(TreeNode { sub_component_path, item_index, children, is_accessible, z_sort_order_property });
saved_enum!(ZSource { Expression(e), RepeaterInstances });
saved_struct!(ItemTree { root, tree });
saved_struct!(PopupWindow { item_tree, position, is_tooltip });
saved_struct!(PopupMenu { item_tree, sub_menu, activated, close, entries });
saved_struct!(Timer { interval, running, triggered });
saved_struct!(SubComponentInstance { ty, name, index_in_tree, index_of_first_child_in_tree, repeater_offset });
saved_struct!(SubComponent {
    name, properties, callbacks, functions, items, repeated, component_containers, popup_windows, menu_item_trees, timers, sub_components, property_init,
    change_callbacks, animations, two_way_bindings, const_properties, pre_init_code, init_code, geometries, layout_info_h, layout_info_v, child_of_layout,
    grid_layout_input_for_repeated, flexbox_layout_item_info_for_repeated, cross_axis_self_alignment_for_repeated, layout_order_for_repeated,
    layout_info_v_constrained_for_repeated, layout_info_v_at_cross_width_for_repeated, grid_row_child_cross_width, is_repeated_row, grid_layout_children,
    row_child_templates, accessible_prop, element_infos | prop_analysis: Default::default(), debug_info: None,
});
saved_struct!(GlobalComponent {
    name, properties, callbacks, functions, init_values, change_callbacks, const_properties, public_properties, private_properties, exported, aliases,
    is_builtin, from_library | prop_analysis: Default::default(),
});
saved_enum!(PropertyVisibility { Private, Input, Output, InOut, Constexpr, Fake, Public, Protected });
saved_struct!(PublicProperty { display_name, ty, prop, visibility });
saved_enum!(TopLevelComponentType { Window, SystemTrayIcon });
saved_struct!(PublicComponent { public_properties, private_properties, item_tree, name, top_level_type });
saved_struct!(TypeExport { exported_name, internal_name, deprecated });
saved_struct!(CompilationUnit {
    public_components, sub_components, used_sub_components, globals, popup_menu, type_exports | has_debug_info: false,
});

/// The document as bytes.
pub fn save(unit: &CompilationUnit, library: &str) -> Vec<u8> {
    let mut w = Writer { library, ..Default::default() };
    unit.put(&mut w);
    w.out
}

/// The document `save` wrote. The caller makes sure the bytes are whole: a damaged count could ask for any amount of memory.
pub fn load(data: Vec<u8>, library: &str, translate: Translate) -> Option<(CompilationUnit, Packed)> {
    let mut known = Known::default();
    let unit = CompilationUnit::get(&mut Reader { whole: &data, data: &data, library, translate: Some(translate), known: &mut known })?;
    known.texts.shrink_to_fit();
    known.shared.shrink_to_fit();
    Some((unit, Packed { data: data.into(), library: library.into(), known: known.into() }))
}
