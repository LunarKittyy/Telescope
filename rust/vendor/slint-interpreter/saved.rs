//! Telescope patch: a compiled document written to bytes and read back, so a start can skip the compiler.
//!
//! Every type is taken apart field by field, so a Slint update that adds a field or a variant stops this from compiling.
//! What only the compiler, the code generators and the language server read is left out (see the `drop` lists).

use i_slint_compiler::expression_tree::{
    BuiltinFunction, EasingCurve, ImageReference, MinMaxOp, MouseCursorInner, Unit,
};
use i_slint_compiler::langtype::{
    BuiltinPropertyInfo, BuiltinStruct, ConstantExpression, Enumeration, EnumerationValue,
    Function as FunctionType, KeyboardModifiers, Keys, NativeClass, Struct, StructName, Type,
};
use i_slint_compiler::layout::Orientation;
use i_slint_compiler::llr::*;
use i_slint_compiler::object_tree::PropertyVisibility;
use itertools::Either;
use smol_str::SmolStr;
use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;
use std::sync::Arc;
use typed_index_collections::TiVec;

/// What reading back can fail with; the caller compiles instead.
pub type Res<T> = Result<T, &'static str>;

/// No real document nests anywhere near this deep; a damaged file could.
const DEEPEST: usize = 2000;

/// The folders a saved document may name, which can be elsewhere when it's read back.
pub struct Places<'a> {
    pub library: &'a str,
}

impl Places<'_> {
    /// The library's path the way it can be spelled in a document: as it is, and with Slint's forward slashes.
    fn spellings(&self) -> [String; 2] {
        [self.library.to_string(), self.library.replace('\\', "/")]
    }
}

/// A text from `@tr`: its context ("" without one) and the English, to the text to show.
pub type Translate<'a> = &'a dyn Fn(&str, &str) -> String;

#[derive(Default)]
pub struct Writer {
    out: Vec<u8>,
    strings: Vec<u8>,
    string_ids: HashMap<String, usize>,
    /// Types, classes and signatures, each once, in the order they can be read back.
    shared: Vec<u8>,
    shared_ids: HashMap<Vec<u8>, usize>,
    library: Vec<String>,
}

impl Writer {
    fn size(&mut self, mut n: u64) {
        while n >= 0x80 {
            self.out.push(n as u8 | 0x80);
            n >>= 7;
        }
        self.out.push(n as u8);
    }

    fn text(&mut self, s: &str) {
        let id = match self.string_ids.get(s) {
            Some(id) => *id,
            None => {
                let place = self.library.iter().position(|l| !l.is_empty() && s.starts_with(l.as_str()));
                let rest = place.map_or(s, |p| &s[self.library[p].len()..]);
                let kept = std::mem::take(&mut self.out);
                self.out.push(place.map_or(0, |p| p as u8 + 1));
                self.size(rest.len() as u64);
                self.out.extend_from_slice(rest.as_bytes());
                let entry = std::mem::replace(&mut self.out, kept);
                self.strings.extend_from_slice(&entry);
                let id = self.string_ids.len();
                self.string_ids.insert(s.to_string(), id);
                id
            }
        };
        self.size(id as u64);
    }

    /// Writes something shared by reference once and its number each time.
    fn share(&mut self, kind: u8, write: impl FnOnce(&mut Self)) {
        let kept = std::mem::replace(&mut self.out, vec![kind]);
        write(self);
        let entry = std::mem::replace(&mut self.out, kept);
        let next = self.shared_ids.len();
        let id = match self.shared_ids.get(&entry) {
            Some(id) => *id,
            None => {
                self.shared.extend_from_slice(&entry);
                self.shared_ids.insert(entry, next);
                next
            }
        };
        self.size(id as u64);
    }
}

#[derive(Clone)]
enum Shared {
    Struct(Arc<Struct>),
    Enumeration(Arc<Enumeration>),
    Function(Arc<FunctionType>),
    Type(Arc<Type>),
    Class(Arc<NativeClass>),
}

pub struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    depth: usize,
    strings: Vec<SmolStr>,
    shared: Vec<Shared>,
    translate: Translate<'a>,
}

impl Reader<'_> {
    fn byte(&mut self) -> Res<u8> {
        let b = *self.data.get(self.at).ok_or("ends early")?;
        self.at += 1;
        Ok(b)
    }

    fn size(&mut self) -> Res<u64> {
        let (mut n, mut shift) = (0u64, 0);
        loop {
            let b = self.byte()?;
            n |= u64::from(b & 0x7f).checked_shl(shift).ok_or("a number is too long")?;
            if b < 0x80 {
                return Ok(n);
            }
            shift += 7;
            if shift > 63 {
                return Err("a number is too long");
            }
        }
    }

    /// How many entries a list has: each takes a byte at least, so a damaged count can't ask for more memory than the file has bytes.
    fn count(&mut self) -> Res<usize> {
        let n = self.size()?;
        if n > (self.data.len() - self.at) as u64 { Err("a list is longer than the file") } else { Ok(n as usize) }
    }

    fn bytes(&mut self, n: usize) -> Res<&[u8]> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.data.len()).ok_or("ends early")?;
        let out = &self.data[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn text(&mut self) -> Res<SmolStr> {
        let id = self.size()? as usize;
        self.strings.get(id).cloned().ok_or("no such text")
    }

    fn shared(&mut self) -> Res<Shared> {
        let id = self.size()? as usize;
        self.shared.get(id).cloned().ok_or("no such type")
    }
}

trait Saved: Sized {
    fn put(&self, w: &mut Writer);
    fn get(r: &mut Reader) -> Res<Self>;
}

macro_rules! saved_struct {
    ($T:ident { $($f:ident),* $(,)? } $(drop { $($d:ident: $v:expr),* $(,)? })?) => {
        impl Saved for $T {
            fn put(&self, w: &mut Writer) {
                let $T { $($f,)* $($($d: _,)*)? } = self;
                $($f.put(w);)*
            }
            fn get(r: &mut Reader) -> Res<Self> {
                Ok($T { $($f: Saved::get(r)?,)* $($($d: $v,)*)? })
            }
        }
    };
}

macro_rules! saved_enum {
    ($T:ident { $($n:literal $V:ident $(($($t:ident),*))? $({ $($f:ident),* })?),* $(,)? }) => {
        impl Saved for $T {
            #[allow(unused_variables)]
            fn put(&self, w: &mut Writer) {
                match self {
                    $($T::$V $(($($t),*))? $({ $($f),* })? => { w.out.push($n); $($($t.put(w);)*)? $($($f.put(w);)*)? })*
                }
            }
            fn get(r: &mut Reader) -> Res<Self> {
                Ok(match r.byte()? {
                    $($n => $T::$V $(($({ let $t = Saved::get(r)?; $t }),*))? $({ $($f: Saved::get(r)?),* })?,)*
                    _ => return Err("an unknown kind"),
                })
            }
        }
    };
}

macro_rules! saved_index {
    ($($T:ty),*) => { $(
        impl Saved for $T {
            fn put(&self, w: &mut Writer) { w.size(usize::from(*self) as u64); }
            fn get(r: &mut Reader) -> Res<Self> { Ok(Self::from(r.size()? as usize)) }
        }
    )* };
}

saved_index!(PropertyIdx, FunctionIdx, CallbackIdx, SubComponentIdx, GlobalIdx, SubComponentInstanceIdx, ItemInstanceIdx, RepeatedElementIdx, TimerIdx, GridLayoutChildIdx);

macro_rules! saved_number {
    ($($T:ty),*) => { $(
        impl Saved for $T {
            fn put(&self, w: &mut Writer) { w.size(*self as u64); }
            fn get(r: &mut Reader) -> Res<Self> { <$T>::try_from(r.size()?).map_err(|_| "a number is out of range") }
        }
    )* };
}

saved_number!(usize, u16, u32, u64);

impl Saved for i8 {
    fn put(&self, w: &mut Writer) {
        w.out.push(*self as u8);
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(r.byte()? as i8)
    }
}

impl Saved for bool {
    fn put(&self, w: &mut Writer) {
        w.out.push(u8::from(*self));
    }
    fn get(r: &mut Reader) -> Res<Self> {
        match r.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("neither yes nor no"),
        }
    }
}

impl Saved for char {
    fn put(&self, w: &mut Writer) {
        w.size(u64::from(u32::from(*self)));
    }
    fn get(r: &mut Reader) -> Res<Self> {
        u32::try_from(r.size()?).ok().and_then(char::from_u32).ok_or("not a character")
    }
}

impl Saved for f64 {
    fn put(&self, w: &mut Writer) {
        w.out.extend_from_slice(&self.to_le_bytes());
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(f64::from_le_bytes(r.bytes(8)?.try_into().map_err(|_| "ends early")?))
    }
}

impl Saved for f32 {
    fn put(&self, w: &mut Writer) {
        w.out.extend_from_slice(&self.to_le_bytes());
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(f32::from_le_bytes(r.bytes(4)?.try_into().map_err(|_| "ends early")?))
    }
}

impl Saved for SmolStr {
    fn put(&self, w: &mut Writer) {
        w.text(self);
    }
    fn get(r: &mut Reader) -> Res<Self> {
        r.text()
    }
}

impl Saved for String {
    fn put(&self, w: &mut Writer) {
        w.text(self);
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(r.text()?.into())
    }
}

impl<T: Saved> Saved for Box<T> {
    fn put(&self, w: &mut Writer) {
        (**self).put(w);
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(Box::new(T::get(r)?))
    }
}

impl<T: Saved> Saved for Option<T> {
    fn put(&self, w: &mut Writer) {
        self.is_some().put(w);
        if let Some(v) = self {
            v.put(w);
        }
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(if bool::get(r)? { Some(T::get(r)?) } else { None })
    }
}

impl<T: Saved> Saved for Vec<T> {
    fn put(&self, w: &mut Writer) {
        w.size(self.len() as u64);
        self.iter().for_each(|v| v.put(w));
    }
    fn get(r: &mut Reader) -> Res<Self> {
        let n = r.count()?;
        // Room for exactly what comes, but never on a damaged count's word alone
        let mut out = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            out.push(T::get(r)?);
        }
        out.shrink_to_fit();
        Ok(out)
    }
}

impl<K, T: Saved> Saved for TiVec<K, T> {
    fn put(&self, w: &mut Writer) {
        w.size(self.raw.len() as u64);
        self.raw.iter().for_each(|v| v.put(w));
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(Vec::<T>::get(r)?.into())
    }
}

impl<K: Saved + Ord, V: Saved> Saved for BTreeMap<K, V> {
    fn put(&self, w: &mut Writer) {
        w.size(self.len() as u64);
        for (k, v) in self {
            k.put(w);
            v.put(w);
        }
    }
    fn get(r: &mut Reader) -> Res<Self> {
        (0..r.count()?).map(|_| Ok((K::get(r)?, V::get(r)?))).collect()
    }
}

impl<A: Saved, B: Saved> Saved for (A, B) {
    fn put(&self, w: &mut Writer) {
        self.0.put(w);
        self.1.put(w);
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok((A::get(r)?, B::get(r)?))
    }
}

impl<A: Saved, B: Saved, C: Saved> Saved for (A, B, C) {
    fn put(&self, w: &mut Writer) {
        self.0.put(w);
        self.1.put(w);
        self.2.put(w);
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok((A::get(r)?, B::get(r)?, C::get(r)?))
    }
}

impl Saved for [u16; 4] {
    fn put(&self, w: &mut Writer) {
        self.iter().for_each(|v| v.put(w));
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok([u16::get(r)?, u16::get(r)?, u16::get(r)?, u16::get(r)?])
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
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(if bool::get(r)? { Either::Right(B::get(r)?) } else { Either::Left(A::get(r)?) })
    }
}

// Types

macro_rules! saved_shared {
    ($($T:ty, $V:ident, $kind:literal, |$v:ident, $w:ident| $put:expr;)*) => { $(
        impl Saved for Arc<$T> {
            fn put(&self, w: &mut Writer) {
                let $v: &$T = self;
                w.share($kind, |$w| $put);
            }
            fn get(r: &mut Reader) -> Res<Self> {
                match r.shared()? {
                    Shared::$V(v) => Ok(v),
                    _ => Err("another kind of type"),
                }
            }
        }
    )* };
}

saved_shared! {
    Struct, Struct, 0, |v, w| v.put(w);
    Enumeration, Enumeration, 1, |v, w| v.put(w);
    FunctionType, Function, 2, |v, w| v.put(w);
    Type, Type, 3, |v, w| v.put(w);
    NativeClass, Class, 4, |v, w| v.put(w);
}

fn read_shared(r: &mut Reader) -> Res<Shared> {
    Ok(match r.byte()? {
        0 => Shared::Struct(Arc::new(Saved::get(r)?)),
        1 => Shared::Enumeration(Arc::new(Saved::get(r)?)),
        2 => Shared::Function(Arc::new(Saved::get(r)?)),
        3 => Shared::Type(Arc::new(Saved::get(r)?)),
        4 => Shared::Class(Arc::new(Saved::get(r)?)),
        _ => return Err("an unknown kind of type"),
    })
}

saved_enum!(Type {
    0 Invalid, 1 Void, 2 InferredProperty, 3 InferredCallback, 4 Callback(f), 5 Function(f), 6 ComponentFactory, 7 Float32, 8 Int32, 9 String,
    10 Color, 11 Duration, 12 PhysicalLength, 13 LogicalLength, 14 Rem, 15 Angle, 16 Percent, 17 Image, 18 Bool, 19 Model, 20 PathData, 21 Easing,
    22 Brush, 23 Array(t), 24 Struct(s), 25 Enumeration(e), 26 Keys, 27 DataTransfer, 28 UnitProduct(units), 29 ElementReference, 30 LayoutCache,
    31 ArrayOfU16, 32 StyledText, 33 MouseCursor, 34 Closure,
});
saved_enum!(Unit { 0 None, 1 Percent, 2 Phx, 3 Px, 4 Rem, 5 Ms, 6 Deg });
saved_struct!(FunctionType { return_type, args, arg_names });
saved_struct!(Struct { fields, field_defaults, name });
saved_struct!(Enumeration { name, values, default_value } drop { node: None, rust_attributes: Vec::new() });
saved_struct!(EnumerationValue { value, enumeration });
saved_struct!(KeyboardModifiers { alt, control, meta, shift });
saved_struct!(Keys { key, modifiers, ignore_shift, ignore_alt });
saved_enum!(ConstantExpression {
    0 StringLiteral(s), 1 NumberLiteral(n, unit), 2 BoolLiteral(b), 3 EnumerationValue(e), 4 Cast { from, to }, 5 UnaryOp { sub, op },
    6 Struct { ty, values }, 7 Array { element_ty, values },
});

impl Saved for StructName {
    fn put(&self, w: &mut Writer) {
        match self {
            StructName::None => w.out.push(0),
            StructName::User { name, node: _, rust_attributes: _, field_order } => {
                w.out.push(1);
                name.put(w);
                field_order.put(w);
            }
            StructName::Builtin(b) => {
                w.out.push(2);
                b.put(w);
            }
        }
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(match r.byte()? {
            0 => StructName::None,
            1 => StructName::User { name: Saved::get(r)?, node: Default::default(), rust_attributes: Vec::new(), field_order: Saved::get(r)? },
            2 => StructName::Builtin(Saved::get(r)?),
            _ => return Err("an unknown struct name"),
        })
    }
}

impl Saved for BuiltinStruct {
    fn put(&self, w: &mut Writer) {
        w.text(self.into());
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Self::from_str(&r.text()?).map_err(|_| "an unknown built-in struct")
    }
}

/// At run time a native item is only asked for its class name and its properties' types.
impl Saved for NativeClass {
    fn put(&self, w: &mut Writer) {
        let NativeClass { parent, class_name, cpp_vtable_getter: _, properties, deprecated_aliases: _, builtin_struct } = self;
        parent.put(w);
        class_name.put(w);
        w.size(properties.len() as u64);
        for (name, info) in properties {
            name.put(w);
            info.ty.put(w);
        }
        builtin_struct.put(w);
    }
    fn get(r: &mut Reader) -> Res<Self> {
        let (parent, class_name) = Saved::get(r)?;
        let mut properties = BTreeMap::new();
        for _ in 0..r.count()? {
            properties.insert(SmolStr::get(r)?, BuiltinPropertyInfo::new(Type::get(r)?));
        }
        Ok(NativeClass { parent, class_name, properties, builtin_struct: Saved::get(r)?, ..Default::default() })
    }
}

// Expressions

impl Saved for BuiltinFunction {
    fn put(&self, w: &mut Writer) {
        match self {
            BuiltinFunction::ImplicitLayoutInfo(Orientation::Horizontal) => w.text("ImplicitLayoutInfo-h"),
            BuiltinFunction::ImplicitLayoutInfo(Orientation::Vertical) => w.text("ImplicitLayoutInfo-v"),
            plain => w.text(&format!("{plain:?}")),
        }
    }
    fn get(r: &mut Reader) -> Res<Self> {
        match r.text()?.as_str() {
            "ImplicitLayoutInfo-h" => Ok(BuiltinFunction::ImplicitLayoutInfo(Orientation::Horizontal)),
            "ImplicitLayoutInfo-v" => Ok(BuiltinFunction::ImplicitLayoutInfo(Orientation::Vertical)),
            name => Self::from_str(name).map_err(|_| "an unknown built-in function"),
        }
    }
}

impl Saved for ImageReference {
    fn put(&self, w: &mut Writer) {
        match self {
            ImageReference::None => w.out.push(0),
            ImageReference::Path(p) | ImageReference::DataUri(p) => {
                w.out.push(1);
                p.put(w);
            }
            ImageReference::Url(u) => {
                w.out.push(1);
                w.text(u.as_str());
            }
            ImageReference::EmbeddedData { resource_id, extension } => {
                w.out.push(2);
                resource_id.0.put(w);
                extension.put(w);
            }
            ImageReference::EmbeddedTexture { resource_id } => {
                w.out.push(3);
                resource_id.0.put(w);
            }
        }
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(match r.byte()? {
            0 => ImageReference::None,
            1 => ImageReference::from_resolved(r.text()?),
            // The interpreter reads pictures from where they are and never embeds them
            _ => return Err("an embedded picture"),
        })
    }
}

saved_enum!(EasingCurve {
    0 Linear, 1 CubicBezier(a, b, c, d), 2 EaseInElastic, 3 EaseOutElastic, 4 EaseInOutElastic, 5 EaseInBounce, 6 EaseOutBounce, 7 EaseInOutBounce, 8 Spring(a),
});
type MouseCursorOf = MouseCursorInner<Expression>;
saved_enum!(MouseCursorOf { 0 BuiltIn(e), 1 CustomMouseCursor { image, hotspot_x, hotspot_y } });
saved_enum!(MinMaxOp { 0 Min, 1 Max });
saved_enum!(Orientation { 0 Horizontal, 1 Vertical });
saved_enum!(ArrayOutput { 0 Slice, 1 Model, 2 Vector });
saved_enum!(FlexboxMeasureCell { 0 Static { v_info }, 1 Repeated(e), 2 Fixed });
saved_enum!(BoxMeasureCell { 0 Static { info }, 1 Repeated(e) });
saved_enum!(RowChildTemplateInfo { 0 Static { child_index }, 1 Repeated { repeater_index, measure_at_cross_width } });
saved_struct!(LayoutRepeatedElement { repeater_index, row_child_templates, cross_width });
saved_struct!(GridLayoutRepeatedElement { new_row, repeater_index, row_child_templates });

/// Where a `debug()` stands in the source is only for its message, which then goes without.
struct Call {
    function: BuiltinFunction,
    arguments: Vec<Expression>,
}

impl Call {
    /// The English of an `@tr` turns into the person's language here, so one file serves every language.
    fn translated(mut self, translate: Translate) -> Self {
        if self.function == BuiltinFunction::Translate {
            let context = match self.arguments.get(1) {
                Some(Expression::StringLiteral(c)) => c.clone(),
                _ => SmolStr::default(),
            };
            let plural = matches!(self.arguments.get(5), Some(Expression::StringLiteral(p)) if !p.is_empty());
            if let (Some(Expression::StringLiteral(text)), false) = (self.arguments.first_mut(), plural) {
                *text = translate(&context, text).into();
            }
        }
        self
    }
}

macro_rules! saved_expression {
    ($($n:literal $V:ident $(($($t:ident),*))? $({ $($f:ident),* })?),* $(,)?) => {
        impl Saved for Expression {
            fn put(&self, w: &mut Writer) {
                match self {
                    Expression::BuiltinFunctionCall { function, arguments, source_location: _ } => {
                        w.out.push(255);
                        function.put(w);
                        arguments.put(w);
                    }
                    $(Expression::$V $(($($t),*))? $({ $($f),* })? => { w.out.push($n); $($($t.put(w);)*)? $($($f.put(w);)*)? })*
                }
            }
            fn get(r: &mut Reader) -> Res<Self> {
                r.depth += 1;
                if r.depth > DEEPEST {
                    return Err("nested too deep");
                }
                let read = match r.byte()? {
                    255 => {
                        let Call { function, arguments } = Call { function: Saved::get(r)?, arguments: Saved::get(r)? }.translated(r.translate);
                        Expression::BuiltinFunctionCall { function, arguments, source_location: None }
                    }
                    $($n => Expression::$V $(($({ let $t = Saved::get(r)?; $t }),*))? $({ $($f: Saved::get(r)?),* })?,)*
                    _ => return Err("an unknown expression"),
                };
                r.depth -= 1;
                Ok(read)
            }
        }
    };
}

saved_expression! {
    0 StringLiteral(s), 1 NumberLiteral(n), 2 BoolLiteral(b), 3 KeysLiteral(k), 4 PropertyReference(p), 5 FunctionParameterReference { index },
    6 StoreLocalVariable { name, value }, 7 ReadLocalVariable { name, ty }, 8 StructFieldAccess { base, name }, 9 ArrayIndex { array, index },
    10 Cast { from, to }, 11 CodeBlock(c), 12 CallBackCall { callback, arguments }, 13 FunctionCall { function, arguments },
    14 ItemMemberFunctionCall { function }, 15 ExtraBuiltinFunctionCall { return_ty, function, arguments }, 16 PropertyAssignment { property, value },
    17 ModelDataAssignment { level, value }, 18 ArrayIndexAssignment { array, index, value }, 19 SliceIndexAssignment { slice_name, index, value },
    20 BinaryExpression { lhs, rhs, op }, 21 UnaryOp { sub, op }, 22 ImageReference { resource_ref, nine_slice },
    23 Condition { condition, true_expr, false_expr }, 24 Array { element_ty, values, output }, 25 Struct { ty, values }, 26 EasingCurve(e),
    27 MouseCursor(m), 28 LinearGradient { angle, stops }, 29 RadialGradient { center, radius, stops }, 30 ConicGradient { from_angle, center, stops },
    31 EnumerationValue(e), 32 LayoutCacheAccess { layout_cache_prop, index, repeater_index, entries_per_item },
    33 GridRepeaterCacheAccess { layout_cache_prop, index, repeater_index, stride, child_offset, inner_repeater_index, entries_per_item },
    34 WithLayoutItemInfo { cells_variable, repeater_indices_var_name, repeater_steps_var_name, elements, orientation, repeated_cross_size, sub_expression },
    35 WithFlexboxLayoutItemInfo { cells_h_variable, cells_v_variable, flex_props_variable, repeater_indices_var_name, elements, repeated_cross_width, sub_expression },
    36 SolveFlexboxLayoutWithMeasure { data, repeater_indices, measure_cells }, 37 BoxLayoutInfoOrthoWithMeasure { solve_data, padding_ortho, measure_cells },
    38 FlexboxLayoutInfoCrossAxisWithMeasure { arguments, measure_cells },
    39 WithGridInputData { cells_variable, repeater_indices_var_name, repeater_steps_var_name, elements, sub_expression }, 40 MinMax { ty, op, lhs, rhs },
    41 EmptyComponentFactory, 42 EmptyDataTransfer, 43 TranslationReference { format_args, string_index, plural }, 44 Closure { arg_name, expression },
    45 DebugHook { expression, id },
}

impl Saved for MutExpression {
    fn put(&self, w: &mut Writer) {
        self.borrow().put(w);
    }
    fn get(r: &mut Reader) -> Res<Self> {
        Ok(Expression::get(r)?.into())
    }
}

// The item tree

saved_enum!(NativeMemberKind { 0 Property, 1 Callback, 2 Function });
saved_enum!(LocalMemberIndex { 0 Property(i), 1 Function(i), 2 Callback(i), 3 Timer(i), 4 Native { item_index, prop_name, kind } });
saved_enum!(MemberReference { 0 Global { global_index, member }, 1 Relative { parent_level, local_reference } });
saved_struct!(LocalMemberReference { sub_component_path, reference });
saved_enum!(Animation { 0 Static(e), 1 Transition(e) });
saved_enum!(BindingKind { 0 Constant, 1 Normal, 2 State });
saved_struct!(BindingExpression { expression, animation, kind } drop { use_count: Default::default() });
saved_struct!(GridLayoutChildLayoutInfo { layout_info_h, layout_info_v });
saved_struct!(TwoWayBinding { prop1, prop2, is_model, field_access });
saved_struct!(Property { name, ty } drop { use_count: Default::default() });
saved_struct!(Callback { name, ret_ty, args, ty, needs_tracker } drop { use_count: Default::default() });
saved_struct!(Function { name, ret_ty, args, code } drop { use_count: Default::default() });
saved_struct!(ListViewInfo { content_y, content_height, content_width, listview_height, listview_width, prop_y, prop_height });
saved_struct!(RepeatedElement { model, index_prop, data_prop, dynamic_z, sub_tree, index_in_tree, listview, container_item_index });
saved_struct!(ComponentContainerElement { component_container_item_tree_index, component_container_items_index, component_placeholder_item_tree_index });
saved_struct!(Item { ty, name, index_in_tree });
saved_struct!(TreeNode { sub_component_path, item_index, children, is_accessible, z_sort_order_property });
saved_enum!(ZSource { 0 Expression(e), 1 RepeaterInstances });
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
    row_child_templates, accessible_prop, element_infos,
} drop { prop_analysis: Default::default(), debug_info: None });
saved_struct!(GlobalComponent {
    name, properties, callbacks, functions, init_values, change_callbacks, const_properties, public_properties, private_properties, exported, aliases,
    is_builtin, from_library,
} drop { prop_analysis: Default::default() });
saved_enum!(PropertyVisibility { 0 Private, 1 Input, 2 Output, 3 InOut, 4 Constexpr, 5 Fake, 6 Public, 7 Protected });
saved_struct!(PublicProperty { display_name, ty, prop, visibility });
saved_enum!(TopLevelComponentType { 0 Window, 1 SystemTrayIcon });
saved_struct!(PublicComponent { public_properties, private_properties, item_tree, name, top_level_type });
saved_struct!(TypeExport { exported_name, internal_name, deprecated });
saved_struct!(CompilationUnit {
    public_components, sub_components, used_sub_components, globals, popup_menu, type_exports,
} drop { has_debug_info: false });

/// The document as bytes.
pub fn save(unit: &CompilationUnit, places: &Places) -> Vec<u8> {
    let mut w = Writer { library: places.spellings().to_vec(), ..Default::default() };
    unit.put(&mut w);
    let body = std::mem::take(&mut w.out);
    let (strings, shared) = (std::mem::take(&mut w.strings), std::mem::take(&mut w.shared));
    let mut out = Writer::default();
    out.size(w.string_ids.len() as u64);
    out.out.extend_from_slice(&strings);
    out.size(w.shared_ids.len() as u64);
    out.out.extend_from_slice(&shared);
    out.out.extend_from_slice(&body);
    out.out
}

/// The document `save` wrote, with its texts through `translate`.
pub fn load(data: &[u8], places: &Places, translate: Translate) -> Res<CompilationUnit> {
    let mut r = Reader { data, at: 0, depth: 0, strings: Vec::new(), shared: Vec::new(), translate };
    let library = places.spellings();
    for _ in 0..r.count()? {
        let place = r.byte()?;
        let len = r.count()?;
        let rest = std::str::from_utf8(r.bytes(len)?).map_err(|_| "a text isn't UTF-8")?;
        let text = match place {
            0 => SmolStr::new(rest),
            p => SmolStr::from(format!("{}{rest}", library.get(p as usize - 1).ok_or("an unknown folder")?)),
        };
        r.strings.push(text);
    }
    for _ in 0..r.count()? {
        let next = read_shared(&mut r)?;
        r.shared.push(next);
    }
    let unit = CompilationUnit::get(&mut r)?;
    if r.at == data.len() { Ok(unit) } else { Err("something follows the document") }
}
