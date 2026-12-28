use crate::{Dict, ListOp, Path, Token, Value};
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

/// A file reference. `resolved` is filled in by value resolution and is not
/// written to layers.
#[derive(Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AssetPath {
    pub path: String,
    pub resolved: String,
}
impl AssetPath {
    pub fn new(p: impl Into<String>) -> Self {
        AssetPath { path: p.into(), resolved: String::new() }
    }
}
impl std::fmt::Debug for AssetPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "@{}@", self.path)
    }
}

#[derive(Clone, Copy, PartialEq, PartialOrd, Debug, Default)]
pub struct TimeCode(pub f64);
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug, Default)]
pub struct Duration(pub f64);
/// The text of an `SdfPathExpression`.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct PathExpression(pub String);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[repr(u8)]
pub enum SpecType {
    Unknown = 0,
    Attribute = 1,
    Connection = 2,
    Expression = 3,
    Mapper = 4,
    MapperArg = 5,
    Prim = 6,
    PseudoRoot = 7,
    Relationship = 8,
    RelationshipTarget = 9,
    Variant = 10,
    VariantSet = 11,
}
impl SpecType {
    pub fn from_u32(v: u32) -> SpecType {
        use SpecType::*;
        [
            Unknown, Attribute, Connection, Expression, Mapper, MapperArg, Prim, PseudoRoot,
            Relationship, RelationshipTarget, Variant, VariantSet,
        ]
        .get(v as usize)
        .copied()
        .unwrap_or(Unknown)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
#[repr(u8)]
pub enum Specifier {
    Def = 0,
    #[default]
    Over = 1,
    Class = 2,
}
impl Specifier {
    pub fn as_str(self) -> &'static str {
        match self {
            Specifier::Def => "def",
            Specifier::Over => "over",
            Specifier::Class => "class",
        }
    }
    /// `def` and `class` define a prim; `over` does not.
    pub fn is_defining(self) -> bool {
        self != Specifier::Over
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
#[repr(u8)]
pub enum Variability {
    #[default]
    Varying = 0,
    Uniform = 1,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
#[repr(u8)]
pub enum Permission {
    #[default]
    Public = 0,
    Private = 1,
}

/// An affine map on time: `t * scale + offset`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LayerOffset {
    pub offset: f64,
    pub scale: f64,
}
impl Default for LayerOffset {
    fn default() -> Self {
        Self::IDENTITY
    }
}
impl LayerOffset {
    pub const IDENTITY: LayerOffset = LayerOffset { offset: 0.0, scale: 1.0 };

    pub fn new(offset: f64, scale: f64) -> Self {
        LayerOffset { offset, scale }
    }
    /// Identity to within the reference's tolerance of 1e-6.
    pub fn is_identity(&self) -> bool {
        (self.offset).abs() < 1e-6 && (self.scale - 1.0).abs() < 1e-6
    }
    pub fn is_valid(&self) -> bool {
        self.offset.is_finite() && self.scale.is_finite()
    }
    pub fn inverse(&self) -> Self {
        if self.is_identity() {
            return *self;
        }
        let s = if self.scale != 0.0 { 1.0 / self.scale } else { f64::INFINITY };
        LayerOffset { offset: -self.offset * s, scale: s }
    }
    pub fn apply(&self, t: f64) -> f64 {
        t * self.scale + self.offset
    }
    /// `self` after `inner`.
    pub fn compose(&self, inner: &LayerOffset) -> LayerOffset {
        LayerOffset {
            offset: self.scale * inner.offset + self.offset,
            scale: self.scale * inner.scale,
        }
    }
}
impl Eq for LayerOffset {}
impl Hash for LayerOffset {
    fn hash<H: Hasher>(&self, h: &mut H) {
        h.write_u64((self.offset + 0.0).to_bits());
        h.write_u64((self.scale + 0.0).to_bits());
    }
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Reference {
    pub asset: String,
    pub prim_path: Path,
    pub offset: LayerOffset,
    pub custom_data: Dict,
}
impl Eq for Reference {}
impl Hash for Reference {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.asset.hash(h);
        self.prim_path.hash(h);
        self.offset.hash(h);
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Hash)]
pub struct Payload {
    pub asset: String,
    pub prim_path: Path,
    pub offset: LayerOffset,
}

/// Metadata that the schema does not know, preserved as text.
#[derive(Clone, PartialEq, Debug)]
pub enum Unregistered {
    Text(String),
    Dict(Dict),
    List(ListOp<UnregisteredText>),
}
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct UnregisteredText(pub String);

pub type VariantSelections = BTreeMap<String, String>;
pub type Relocates = Vec<(Path, Path)>;
pub type TokenListOp = ListOp<Token>;

/// Time samples ordered by time.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct TimeSamples(pub Vec<(f64, Value)>);

impl TimeSamples {
    pub fn insert(&mut self, t: f64, v: Value) {
        match self.0.binary_search_by(|(x, _)| x.total_cmp(&t)) {
            Ok(i) => self.0[i].1 = v,
            Err(i) => self.0.insert(i, (t, v)),
        }
    }
    pub fn get(&self, t: f64) -> Option<&Value> {
        self.0.binary_search_by(|(x, _)| x.partial_cmp(&t).unwrap()).ok().map(|i| &self.0[i].1)
    }
    pub fn times(&self) -> impl Iterator<Item = f64> + '_ {
        self.0.iter().map(|(t, _)| *t)
    }
    /// Indices of the samples on either side of `t`, clamped at the ends.
    pub fn bracket(&self, t: f64) -> Option<(usize, usize)> {
        bracket(&self.0, |s| s.0, t)
    }
}

/// Find the entries of a sorted slice on either side of `t`, clamped at the
/// ends. Both are the same entry on an exact hit.
pub fn bracket<S>(v: &[S], time: impl Fn(&S) -> f64, t: f64) -> Option<(usize, usize)> {
    if v.is_empty() {
        return None;
    }
    let i = v.partition_point(|s| time(s) < t);
    Some(if i == v.len() {
        (i - 1, i - 1)
    } else if i == 0 || time(&v[i]) == t {
        (i, i)
    } else {
        (i - 1, i)
    })
}
