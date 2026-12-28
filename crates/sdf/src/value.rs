//! The dynamically typed value held by fields, the counterpart of `VtValue`.

use crate::types::*;
use crate::{ArrayEdit, ListOp, Path, Spline, Token};
use oxusd_gf::{fmt_f32, fmt_f64, fmt_g6, Half, Mat2d, Mat3d, Mat4d, Quat, Quatd, Quatf, Quath};
use std::collections::BTreeMap;
use std::sync::Arc;

/// String-keyed dictionary, ordered by key.
pub type Dict = BTreeMap<String, Value>;

/// Every element type that can be stored alone or in an array:
/// `(variant, array variant, Rust type, crate-file type id, type name, tuple shape)`.
#[macro_export]
macro_rules! with_elem_types {
    ($m:ident) => {
        $m! {
            (Bool, BoolArray, bool, 1, "bool", []),
            (UChar, UCharArray, u8, 2, "uchar", []),
            (Int, IntArray, i32, 3, "int", []),
            (UInt, UIntArray, u32, 4, "uint", []),
            (Int64, Int64Array, i64, 5, "int64", []),
            (UInt64, UInt64Array, u64, 6, "uint64", []),
            (Half, HalfArray, Half, 7, "half", []),
            (Float, FloatArray, f32, 8, "float", []),
            (Double, DoubleArray, f64, 9, "double", []),
            (String, StringArray, String, 10, "string", []),
            (Token, TokenArray, Token, 11, "token", []),
            (Asset, AssetArray, AssetPath, 12, "asset", []),
            (Matrix2d, Matrix2dArray, Mat2d, 13, "matrix2d", [2, 2]),
            (Matrix3d, Matrix3dArray, Mat3d, 14, "matrix3d", [3, 3]),
            (Matrix4d, Matrix4dArray, Mat4d, 15, "matrix4d", [4, 4]),
            (Quatd, QuatdArray, Quatd, 16, "quatd", [4]),
            (Quatf, QuatfArray, Quatf, 17, "quatf", [4]),
            (Quath, QuathArray, Quath, 18, "quath", [4]),
            (Vec2d, Vec2dArray, [f64; 2], 19, "double2", [2]),
            (Vec2f, Vec2fArray, [f32; 2], 20, "float2", [2]),
            (Vec2h, Vec2hArray, [Half; 2], 21, "half2", [2]),
            (Vec2i, Vec2iArray, [i32; 2], 22, "int2", [2]),
            (Vec3d, Vec3dArray, [f64; 3], 23, "double3", [3]),
            (Vec3f, Vec3fArray, [f32; 3], 24, "float3", [3]),
            (Vec3h, Vec3hArray, [Half; 3], 25, "half3", [3]),
            (Vec3i, Vec3iArray, [i32; 3], 26, "int3", [3]),
            (Vec4d, Vec4dArray, [f64; 4], 27, "double4", [4]),
            (Vec4f, Vec4fArray, [f32; 4], 28, "float4", [4]),
            (Vec4h, Vec4hArray, [Half; 4], 29, "half4", [4]),
            (Vec4i, Vec4iArray, [i32; 4], 30, "int4", [4]),
            (TimeCode, TimeCodeArray, TimeCode, 56, "timecode", []),
            (PathExpression, PathExpressionArray, PathExpression, 57, "pathExpression", []),
            (Duration, DurationArray, Duration, 61, "duration", []),
        }
    };
}

macro_rules! define_value {
    ($(($v:ident, $a:ident, $t:ty, $id:literal, $name:literal, [$($dim:literal),*])),* $(,)?) => {
        /// Type tag. Discriminants are the type ids used in crate files.
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
        #[repr(u8)]
        pub enum Kind {
            $($v = $id,)*
            Dictionary = 31,
            TokenListOp = 32,
            StringListOp = 33,
            PathListOp = 34,
            ReferenceListOp = 35,
            IntListOp = 36,
            Int64ListOp = 37,
            UIntListOp = 38,
            UInt64ListOp = 39,
            PathVector = 40,
            TokenVector = 41,
            Specifier = 42,
            Permission = 43,
            Variability = 44,
            VariantSelectionMap = 45,
            TimeSamples = 46,
            Payload = 47,
            DoubleVector = 48,
            LayerOffsetVector = 49,
            StringVector = 50,
            ValueBlock = 51,
            Value = 52,
            UnregisteredValue = 53,
            UnregisteredListOp = 54,
            PayloadListOp = 55,
            Relocates = 58,
            Spline = 59,
            AnimationBlock = 60,
            /// A bare path. Crate files have no id for it.
            Path = 250,
            /// `opaque` and `group` attributes, which never hold a value.
            Opaque = 251,
        }

        impl Kind {
            /// Type name in text layers, for the kinds an attribute can have.
            pub fn type_name(self) -> &'static str {
                match self {
                    $(Kind::$v => $name,)*
                    Kind::Dictionary => "dictionary",
                    Kind::Opaque => "opaque",
                    _ => "",
                }
            }
            pub fn from_u8(id: u8) -> Option<Kind> {
                Some(match id {
                    $($id => Kind::$v,)*
                    31 => Kind::Dictionary,
                    32 => Kind::TokenListOp,
                    33 => Kind::StringListOp,
                    34 => Kind::PathListOp,
                    35 => Kind::ReferenceListOp,
                    36 => Kind::IntListOp,
                    37 => Kind::Int64ListOp,
                    38 => Kind::UIntListOp,
                    39 => Kind::UInt64ListOp,
                    40 => Kind::PathVector,
                    41 => Kind::TokenVector,
                    42 => Kind::Specifier,
                    43 => Kind::Permission,
                    44 => Kind::Variability,
                    45 => Kind::VariantSelectionMap,
                    46 => Kind::TimeSamples,
                    47 => Kind::Payload,
                    48 => Kind::DoubleVector,
                    49 => Kind::LayerOffsetVector,
                    50 => Kind::StringVector,
                    51 => Kind::ValueBlock,
                    52 => Kind::Value,
                    53 => Kind::UnregisteredValue,
                    54 => Kind::UnregisteredListOp,
                    55 => Kind::PayloadListOp,
                    58 => Kind::Relocates,
                    59 => Kind::Spline,
                    60 => Kind::AnimationBlock,
                    _ => return None,
                })
            }
            /// Nested tuple sizes of one element, for example `[4, 4]`.
            pub fn dims(self) -> &'static [usize] {
                match self {
                    $(Kind::$v => &[$($dim),*],)*
                    _ => &[],
                }
            }
        }

        #[derive(Clone, PartialEq, Debug)]
        pub enum Value {
            $($v($t), $a(Arc<Vec<$t>>),)*
            ArrayEdit(Arc<ArrayEdit>),
            Dictionary(Dict),
            TokenListOp(ListOp<Token>),
            StringListOp(ListOp<String>),
            PathListOp(ListOp<Path>),
            ReferenceListOp(ListOp<Reference>),
            PayloadListOp(ListOp<Payload>),
            IntListOp(ListOp<i32>),
            Int64ListOp(ListOp<i64>),
            UIntListOp(ListOp<u32>),
            UInt64ListOp(ListOp<u64>),
            Path(Path),
            PathVector(Vec<Path>),
            TokenVector(Vec<Token>),
            StringVector(Vec<String>),
            DoubleVector(Vec<f64>),
            LayerOffsetVector(Vec<LayerOffset>),
            Specifier(Specifier),
            Permission(Permission),
            Variability(Variability),
            VariantSelections(VariantSelections),
            TimeSamples(Arc<TimeSamples>),
            /// `None`: hides weaker opinions.
            Block,
            /// `AnimationBlock`: hides weaker time samples and splines.
            AnimationBlock,
            Unregistered(Unregistered),
            Relocates(Relocates),
            Spline(Arc<Spline>),
        }

        impl Value {
            pub fn kind(&self) -> Kind {
                match self {
                    $(Value::$v(_) | Value::$a(_) => Kind::$v,)*
                    Value::ArrayEdit(e) => e.literals.kind(),
                    Value::Dictionary(_) => Kind::Dictionary,
                    Value::TokenListOp(_) => Kind::TokenListOp,
                    Value::StringListOp(_) => Kind::StringListOp,
                    Value::PathListOp(_) => Kind::PathListOp,
                    Value::ReferenceListOp(_) => Kind::ReferenceListOp,
                    Value::PayloadListOp(_) => Kind::PayloadListOp,
                    Value::IntListOp(_) => Kind::IntListOp,
                    Value::Int64ListOp(_) => Kind::Int64ListOp,
                    Value::UIntListOp(_) => Kind::UIntListOp,
                    Value::UInt64ListOp(_) => Kind::UInt64ListOp,
                    Value::Path(_) => Kind::Path,
                    Value::PathVector(_) => Kind::PathVector,
                    Value::TokenVector(_) => Kind::TokenVector,
                    Value::StringVector(_) => Kind::StringVector,
                    Value::DoubleVector(_) => Kind::DoubleVector,
                    Value::LayerOffsetVector(_) => Kind::LayerOffsetVector,
                    Value::Specifier(_) => Kind::Specifier,
                    Value::Permission(_) => Kind::Permission,
                    Value::Variability(_) => Kind::Variability,
                    Value::VariantSelections(_) => Kind::VariantSelectionMap,
                    Value::TimeSamples(_) => Kind::TimeSamples,
                    Value::Block => Kind::ValueBlock,
                    Value::AnimationBlock => Kind::AnimationBlock,
                    Value::Unregistered(_) => Kind::UnregisteredValue,
                    Value::Relocates(_) => Kind::Relocates,
                    Value::Spline(_) => Kind::Spline,
                }
            }
            pub fn is_array(&self) -> bool {
                matches!(self, $(Value::$a(_))|*)
            }
            /// Number of elements, for arrays.
            pub fn len(&self) -> Option<usize> {
                match self {
                    $(Value::$a(a) => Some(a.len()),)*
                    _ => None,
                }
            }
            pub fn is_empty(&self) -> bool {
                self.len() == Some(0)
            }
            /// An empty array with elements of the given kind.
            pub fn empty_array(kind: Kind) -> Option<Value> {
                Some(match kind {
                    $(Kind::$v => Value::$a(Arc::new(Vec::new())),)*
                    _ => return None,
                })
            }
            /// One element of an array.
            pub fn element(&self, i: usize) -> Option<Value> {
                match self {
                    $(Value::$a(a) => a.get(i).cloned().map(Value::$v),)*
                    _ => None,
                }
            }
            /// Append a scalar of matching kind to an array.
            pub fn push(&mut self, elem: Value) -> bool {
                match (self, elem) {
                    $((Value::$a(a), Value::$v(e)) => {
                        Arc::make_mut(a).push(e);
                        true
                    })*
                    _ => false,
                }
            }
            /// `VtValue::GetTypeName`-style conversion used when streaming.
            fn write_elems(&self, out: &mut String) -> bool {
                match self {
                    $(Value::$v(x) => x.text(out),
                    Value::$a(a) => {
                        out.push('[');
                        for (i, x) in a.iter().enumerate() {
                            if i > 0 {
                                out.push_str(", ");
                            }
                            x.text(out);
                        }
                        out.push(']');
                    })*
                    _ => return false,
                }
                true
            }
        }

        $(impl Elem for $t {
            const KIND: Kind = Kind::$v;
            fn into_value(self) -> Value {
                Value::$v(self)
            }
            fn array_value(v: Vec<Self>) -> Value {
                Value::$a(Arc::new(v))
            }
            fn from_value(v: &Value) -> Option<&Self> {
                match v {
                    Value::$v(x) => Some(x),
                    _ => None,
                }
            }
            fn slice(v: &Value) -> Option<&[Self]> {
                match v {
                    Value::$a(x) => Some(x),
                    _ => None,
                }
            }
        })*
    };
}
with_elem_types!(define_value);

/// Rust types that can be held as a scalar or array [`Value`].
pub trait Elem: Clone + PartialEq + Text + Send + Sync + 'static {
    const KIND: Kind;
    fn into_value(self) -> Value;
    fn array_value(v: Vec<Self>) -> Value;
    fn from_value(v: &Value) -> Option<&Self>;
    fn slice(v: &Value) -> Option<&[Self]>;
}

impl<T: Elem> From<T> for Value {
    fn from(v: T) -> Value {
        v.into_value()
    }
}
impl<T: Elem> From<Vec<T>> for Value {
    fn from(v: Vec<T>) -> Value {
        T::array_value(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Value {
        Value::String(v.into())
    }
}
impl From<Dict> for Value {
    fn from(v: Dict) -> Value {
        Value::Dictionary(v)
    }
}

impl Value {
    pub fn get<T: Elem>(&self) -> Option<&T> {
        T::from_value(self)
    }
    pub fn slice<T: Elem>(&self) -> Option<&[T]> {
        T::slice(self)
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            Value::Token(t) => Some(t),
            _ => None,
        }
    }
    pub fn as_dict(&self) -> Option<&Dict> {
        match self {
            Value::Dictionary(d) => Some(d),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        self.get::<bool>().copied()
    }
    /// Any numeric scalar as `f64`.
    pub fn as_f64(&self) -> Option<f64> {
        Some(match self {
            Value::Bool(v) => *v as u8 as f64,
            Value::UChar(v) => *v as f64,
            Value::Int(v) => *v as f64,
            Value::UInt(v) => *v as f64,
            Value::Int64(v) => *v as f64,
            Value::UInt64(v) => *v as f64,
            Value::Half(v) => v.to_f64(),
            Value::Float(v) => *v as f64,
            Value::Double(v) => *v,
            Value::TimeCode(v) => v.0,
            Value::Duration(v) => v.0,
            _ => return None,
        })
    }
    /// A numeric 3-vector as doubles.
    pub fn as_vec3(&self) -> Option<[f64; 3]> {
        Some(match self {
            Value::Vec3d(v) => *v,
            Value::Vec3f(v) => v.map(|c| c as f64),
            Value::Vec3h(v) => v.map(|c| c.to_f64()),
            Value::Vec3i(v) => v.map(|c| c as f64),
            _ => return None,
        })
    }
    /// A 3-vector array as doubles.
    pub fn as_vec3_array(&self) -> Option<Vec<[f64; 3]>> {
        Some(match self {
            Value::Vec3dArray(v) => v.to_vec(),
            Value::Vec3fArray(v) => v.iter().map(|p| p.map(|c| c as f64)).collect(),
            Value::Vec3hArray(v) => v.iter().map(|p| p.map(|c| c.to_f64())).collect(),
            _ => return None,
        })
    }
    pub fn as_quat(&self) -> Option<Quatd> {
        Some(match self {
            Value::Quatd(q) => *q,
            Value::Quatf(q) => q.map(|c| c as f64),
            Value::Quath(q) => q.map(|c| c.to_f64()),
            _ => return None,
        })
    }
    pub fn is_block(&self) -> bool {
        matches!(self, Value::Block)
    }

    /// Convert between numeric scalar kinds, and between string and token.
    /// Values already of `kind` are returned as they are.
    pub fn cast(&self, kind: Kind) -> Option<Value> {
        if self.kind() == kind {
            return Some(self.clone());
        }
        if let (Some(s), false) = (self.as_str(), self.is_array()) {
            return match kind {
                Kind::String => Some(Value::String(s.into())),
                Kind::Token => Some(Value::Token(s.into())),
                _ => None,
            };
        }
        let v = self.as_f64()?;
        Some(match kind {
            Kind::Bool => Value::Bool(v != 0.0),
            Kind::UChar if (0.0..256.0).contains(&v) => Value::UChar(v as u8),
            Kind::Int if v.abs() < 2147483649.0 => Value::Int(v as i32),
            Kind::UInt if (0.0..4294967296.0).contains(&v) => Value::UInt(v as u32),
            Kind::Int64 => Value::Int64(v as i64),
            Kind::UInt64 if v >= 0.0 => Value::UInt64(v as u64),
            Kind::Half => Value::Half(Half::from_f64(v)),
            Kind::Float => Value::Float(v as f32),
            Kind::Double => Value::Double(v),
            Kind::TimeCode => Value::TimeCode(TimeCode(v)),
            Kind::Duration => Value::Duration(Duration(v)),
            _ => return None,
        })
    }

    /// Text of the value as a text layer stores it, not including type names.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        self.write_text(&mut s);
        s
    }
    pub fn write_text(&self, out: &mut String) {
        if self.write_elems(out) {
            return;
        }
        match self {
            Value::Block => out.push_str("None"),
            Value::AnimationBlock => out.push_str("AnimationBlock"),
            Value::ArrayEdit(e) => e.text(out),
            Value::Path(p) => out.push_str(&format!("<{p}>")),
            Value::Specifier(s) => out.push_str(s.as_str()),
            Value::TokenVector(v) => {
                let v: Vec<String> = v.iter().map(|t| quote(t)).collect();
                out.push_str(&format!("[{}]", v.join(", ")));
            }
            Value::Unregistered(Unregistered::Text(t)) => out.push_str(t),
            other => out.push_str(&format!("{other:?}")),
        }
    }

    /// Blend two values of the same kind, or `None` if the kind is not one
    /// that interpolates or the array sizes differ.
    pub fn lerp(&self, o: &Value, t: f64) -> Option<Value> {
        macro_rules! go {
            ($(($v:ident, $a:ident)),*) => {
                match (self, o) {
                    $((Value::$v(a), Value::$v(b)) => Some(Value::$v(Lerp::lerp(a, b, t))),
                    (Value::$a(a), Value::$a(b)) if a.len() == b.len() => Some(Value::$a(Arc::new(
                        a.iter().zip(b.iter()).map(|(a, b)| Lerp::lerp(a, b, t)).collect(),
                    ))),)*
                    _ => None,
                }
            };
        }
        go!(
            (Half, HalfArray), (Float, FloatArray), (Double, DoubleArray),
            (TimeCode, TimeCodeArray), (Duration, DurationArray),
            (Matrix2d, Matrix2dArray), (Matrix3d, Matrix3dArray), (Matrix4d, Matrix4dArray),
            (Vec2d, Vec2dArray), (Vec2f, Vec2fArray), (Vec2h, Vec2hArray),
            (Vec3d, Vec3dArray), (Vec3f, Vec3fArray), (Vec3h, Vec3hArray),
            (Vec4d, Vec4dArray), (Vec4f, Vec4fArray), (Vec4h, Vec4hArray),
            (Quatd, QuatdArray), (Quatf, QuatfArray), (Quath, QuathArray)
        )
    }
}

trait Lerp {
    fn lerp(a: &Self, b: &Self, t: f64) -> Self;
}
impl Lerp for f64 {
    fn lerp(a: &f64, b: &f64, t: f64) -> f64 {
        oxusd_gf::lerp(t, *a, *b)
    }
}
impl Lerp for f32 {
    fn lerp(a: &f32, b: &f32, t: f64) -> f32 {
        ((1.0 - t) * *a as f64 + t * *b as f64) as f32
    }
}
impl Lerp for Half {
    fn lerp(a: &Half, b: &Half, t: f64) -> Half {
        Half::from_f64((1.0 - t) * a.to_f64() + t * b.to_f64())
    }
}
impl Lerp for TimeCode {
    fn lerp(a: &Self, b: &Self, t: f64) -> Self {
        TimeCode(oxusd_gf::lerp(t, a.0, b.0))
    }
}
impl Lerp for Duration {
    fn lerp(a: &Self, b: &Self, t: f64) -> Self {
        Duration(oxusd_gf::lerp(t, a.0, b.0))
    }
}
// The reference blends vectors as `a*(1-t) + b*t` with a double factor applied
// per component and rounded before the sum.
macro_rules! lerp_vec {
    ($($t:ty, $from:expr, $to:expr);*) => {$(
        impl<const N: usize> Lerp for [$t; N] {
            fn lerp(a: &Self, b: &Self, t: f64) -> Self {
                std::array::from_fn(|i| {
                    let x: $t = $to(((1.0 - t) * $from(a[i])));
                    let y: $t = $to((t * $from(b[i])));
                    $to($from(x) + $from(y))
                })
            }
        }
    )*};
}
lerp_vec!(
    f64, |x: f64| x, |x: f64| x;
    f32, |x: f32| x as f64, |x: f64| x as f32;
    Half, |x: Half| x.to_f64(), Half::from_f64
);
impl<const N: usize, const M: usize> Lerp for [[f64; N]; M] {
    fn lerp(a: &Self, b: &Self, t: f64) -> Self {
        std::array::from_fn(|i| Lerp::lerp(&a[i], &b[i], t))
    }
}
impl Lerp for Mat4d {
    fn lerp(a: &Self, b: &Self, t: f64) -> Self {
        Mat4d(Lerp::lerp(&a.0, &b.0, t))
    }
}
impl Lerp for Quatd {
    fn lerp(a: &Self, b: &Self, t: f64) -> Self {
        oxusd_gf::slerp(t, *a, *b)
    }
}
impl Lerp for Quatf {
    fn lerp(a: &Self, b: &Self, t: f64) -> Self {
        oxusd_gf::slerp(t, a.map(|c| c as f64), b.map(|c| c as f64)).map(|c| c as f32)
    }
}
impl Lerp for Quath {
    fn lerp(a: &Self, b: &Self, t: f64) -> Self {
        oxusd_gf::slerp(t, a.map(|c| c.to_f64()), b.map(|c| c.to_f64())).map(Half::from_f64)
    }
}

/// Text form of one element.
pub trait Text {
    fn text(&self, out: &mut String);
}
macro_rules! text_display {
    ($($t:ty),*) => {$(
        impl Text for $t {
            fn text(&self, out: &mut String) {
                out.push_str(&self.to_string());
            }
        }
    )*};
}
text_display!(u8, i32, u32, i64, u64);
impl Text for bool {
    fn text(&self, out: &mut String) {
        out.push(if *self { '1' } else { '0' });
    }
}
impl Text for f32 {
    fn text(&self, out: &mut String) {
        out.push_str(&fmt_f32(*self));
    }
}
impl Text for f64 {
    fn text(&self, out: &mut String) {
        out.push_str(&fmt_f64(*self));
    }
}
impl Text for Half {
    fn text(&self, out: &mut String) {
        out.push_str(&fmt_g6(self.to_f64()));
    }
}
impl Text for TimeCode {
    fn text(&self, out: &mut String) {
        out.push_str(&fmt_g6(self.0));
    }
}
impl Text for Duration {
    fn text(&self, out: &mut String) {
        out.push_str(&fmt_g6(self.0));
    }
}
impl Text for String {
    fn text(&self, out: &mut String) {
        out.push_str(&quote(self));
    }
}
impl Text for Token {
    fn text(&self, out: &mut String) {
        out.push_str(&quote(self));
    }
}
impl Text for PathExpression {
    fn text(&self, out: &mut String) {
        out.push_str(&quote(&self.0));
    }
}
impl Text for AssetPath {
    fn text(&self, out: &mut String) {
        out.push_str(&quote_asset(&self.path));
    }
}
macro_rules! text_vec {
    ($($t:ty),*) => {$(
        impl<const N: usize> Text for [$t; N] {
            fn text(&self, out: &mut String) {
                tuple(self, out);
            }
        }
    )*};
}
text_vec!(f64, f32, Half, i32);
fn tuple<T: Text>(v: &[T], out: &mut String) {
    out.push('(');
    for (i, c) in v.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        c.text(out);
    }
    out.push(')');
}
fn matrix<const N: usize>(rows: &[[f64; N]], out: &mut String) {
    out.push_str("( ");
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        tuple(r, out);
    }
    out.push_str(" )");
}
impl Text for Mat2d {
    fn text(&self, out: &mut String) {
        matrix(self, out);
    }
}
impl Text for Mat3d {
    fn text(&self, out: &mut String) {
        matrix(self, out);
    }
}
impl Text for Mat4d {
    fn text(&self, out: &mut String) {
        matrix(&self.0, out);
    }
}
impl<T: Text> Text for Quat<T> {
    fn text(&self, out: &mut String) {
        out.push('(');
        self.real.text(out);
        for c in &self.imag {
            out.push_str(", ");
            c.text(out);
        }
        out.push(')');
    }
}

/// Quote a string for a text layer. Strings with newlines are triple-quoted.
pub fn quote(s: &str) -> String {
    let q = if s.contains('"') && !s.contains('\'') { '\'' } else { '"' };
    let n = if s.contains('\n') { 3 } else { 1 };
    let mut r = String::with_capacity(s.len() + 2 * n);
    r.extend(std::iter::repeat_n(q, n));
    for c in s.chars() {
        match c {
            '\n' => r.push('\n'), // Only reached when triple-quoted.
            '\r' => r.push_str("\\r"),
            '\t' => r.push_str("\\t"),
            '\\' => r.push_str("\\\\"),
            c if c == q => {
                r.push('\\');
                r.push(c);
            }
            c if c.is_ascii_control() => r.push_str(&format!("\\x{:02x}", c as u32)),
            // Bytes that were not valid UTF-8 are carried as private-use
            // characters; see `bytes_to_string`.
            c if RAW_BYTE.contains(&(c as u32)) => {
                r.push_str(&format!("\\x{:02x}", c as u32 - RAW_BYTE.start + 0x80));
            }
            c => r.push(c),
        }
    }
    r.extend(std::iter::repeat_n(q, n));
    r
}

const RAW_BYTE: std::ops::Range<u32> = 0x10_FF00..0x10_FF80;

/// Decode bytes as UTF-8, mapping each invalid byte to a reserved private-use
/// character so that strings holding raw bytes survive a round trip.
pub fn bytes_to_string(mut b: &[u8]) -> String {
    let mut out = String::new();
    loop {
        match std::str::from_utf8(b) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let (good, bad) = b.split_at(e.valid_up_to());
                out.push_str(std::str::from_utf8(good).unwrap_or_default());
                out.push(char::from_u32(RAW_BYTE.start + (bad[0] as u32 - 0x80)).unwrap());
                b = &bad[1..];
            }
        }
    }
}

/// Inverse of [`bytes_to_string`].
pub fn string_to_bytes(s: &str) -> Vec<u8> {
    if !s.contains(|c: char| RAW_BYTE.contains(&(c as u32))) {
        return s.as_bytes().to_vec();
    }
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        if RAW_BYTE.contains(&(c as u32)) {
            out.push((c as u32 - RAW_BYTE.start + 0x80) as u8);
        } else {
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    out
}

/// Delimit an asset path with `@`, or `@@@` when it contains an `@`.
pub fn quote_asset(p: &str) -> String {
    if p.contains('@') {
        format!("@@@{}@@@", p.replace("@@@", "\\@@@"))
    } else {
        format!("@{p}@")
    }
}
