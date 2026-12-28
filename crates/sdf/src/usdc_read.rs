//! Reader for binary "crate" layers, versions 0.0.1 through 0.16.

use crate::codec::{decode_i32, decode_i64, decompress};
use crate::layer::keys::*;
use crate::types::*;
use crate::value::{bytes_to_string, Dict, Kind, Value};
use crate::{ArrayEdit, LayerData, ListOp, Path, Spec, Spline, Token};
use oxusd_gf::{Half, Mat4d, Quat};
use std::collections::HashMap;
use std::sync::Arc;

pub const IDENT: &[u8; 8] = b"PXR-USDC";
pub(crate) const ARRAY: u64 = 1 << 63;
pub(crate) const INLINED: u64 = 1 << 62;
pub(crate) const COMPRESSED: u64 = 1 << 61;
pub(crate) const ARRAY_EDIT: u64 = 1 << 60;
pub(crate) const PAYLOAD: u64 = (1 << 48) - 1;
/// Arrays shorter than this are never compressed.
pub(crate) const MIN_COMPRESSED: usize = 16;

#[derive(Clone, PartialEq, Debug)]
pub struct CrateError(pub String);
impl std::fmt::Display for CrateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "corrupt or unsupported usdc data: {}", self.0)
    }
}
impl std::error::Error for CrateError {}
type R<T> = Result<T, CrateError>;

fn bad<T>(m: impl Into<String>) -> R<T> {
    Err(CrateError(m.into()))
}

/// Types stored on disk exactly as they are in memory, little-endian.
pub(crate) trait Pod: Sized {
    const SIZE: usize;
    fn put(&self, b: &mut Vec<u8>);
    /// `b` holds at least `SIZE` bytes.
    fn take(b: &[u8]) -> Self;
}
macro_rules! pod_num {
    ($($t:ty),*) => {$(
        impl Pod for $t {
            const SIZE: usize = std::mem::size_of::<$t>();
            fn put(&self, b: &mut Vec<u8>) {
                b.extend(self.to_le_bytes());
            }
            fn take(b: &[u8]) -> Self {
                <$t>::from_le_bytes(b[..Self::SIZE].try_into().unwrap())
            }
        }
    )*};
}
pod_num!(u8, i32, u32, i64, u64, f32, f64);
macro_rules! pod_via {
    ($($t:ty as $u:ty, |$x:ident| $to:expr, |$y:ident| $from:expr);* $(;)?) => {$(
        impl Pod for $t {
            const SIZE: usize = <$u>::SIZE;
            fn put(&self, b: &mut Vec<u8>) {
                let $x = self;
                let v: $u = $to;
                v.put(b);
            }
            fn take(b: &[u8]) -> Self {
                let $y = <$u>::take(b);
                $from
            }
        }
    )*};
}
pod_via! {
    bool as u8, |x| *x as u8, |y| y != 0;
    TimeCode as f64, |x| x.0, |y| TimeCode(y);
    Duration as f64, |x| x.0, |y| Duration(y);
    Mat4d as [[f64; 4]; 4], |x| x.0, |y| Mat4d(y);
}
impl Pod for Half {
    const SIZE: usize = 2;
    fn put(&self, b: &mut Vec<u8>) {
        b.extend(self.to_bits().to_le_bytes());
    }
    fn take(b: &[u8]) -> Self {
        Half::from_bits(u16::from_le_bytes([b[0], b[1]]))
    }
}
impl<T: Pod, const N: usize> Pod for [T; N] {
    const SIZE: usize = N * T::SIZE;
    fn put(&self, b: &mut Vec<u8>) {
        self.iter().for_each(|x| x.put(b));
    }
    fn take(b: &[u8]) -> Self {
        std::array::from_fn(|i| T::take(&b[i * T::SIZE..]))
    }
}
/// Quaternions are stored with the imaginary part first.
impl<T: Pod> Pod for Quat<T> {
    const SIZE: usize = 4 * T::SIZE;
    fn put(&self, b: &mut Vec<u8>) {
        self.imag.put(b);
        self.real.put(b);
    }
    fn take(b: &[u8]) -> Self {
        Quat { imag: Pod::take(b), real: T::take(&b[3 * T::SIZE..]) }
    }
}

pub(crate) type Version = (u8, u8, u8);

struct Crate<'a> {
    b: &'a [u8],
    version: Version,
    tokens: Vec<Token>,
    strings: Vec<u32>,
    paths: Vec<Path>,
}

/// A cursor over the file.
#[derive(Clone, Copy)]
struct Cur<'a> {
    b: &'a [u8],
    i: usize,
}
impl<'a> Cur<'a> {
    fn bytes(&mut self, n: usize) -> R<&'a [u8]> {
        match self.i.checked_add(n).and_then(|e| self.b.get(self.i..e)) {
            Some(s) => {
                self.i += n;
                Ok(s)
            }
            None => bad(format!("read past the end of the file at offset {}", self.i)),
        }
    }
    fn get<T: Pod>(&mut self) -> R<T> {
        self.bytes(T::SIZE).map(T::take)
    }
    /// `n` packed values. The size is checked before anything is allocated.
    fn many<T: Pod>(&mut self, n: usize) -> R<Vec<T>> {
        let Some(len) = n.checked_mul(T::SIZE) else { return bad("array size overflows") };
        Ok(self.bytes(len)?.chunks_exact(T::SIZE).map(T::take).collect())
    }
    fn len(&mut self) -> R<usize> {
        let n = self.get::<u64>()?;
        if n > self.b.len() as u64 * 256 {
            return bad(format!("implausible count {n}"));
        }
        Ok(n as usize)
    }
    fn ints(&mut self, count: usize) -> R<Vec<i32>> {
        let n = self.len()?;
        let src = self.bytes(n)?;
        decode_i32(src, count).ok_or(CrateError("bad compressed integers".into()))
    }
    /// Follow a relative forward offset written ahead of nested data.
    fn skip_nested(&mut self) -> R<()> {
        let at = self.i;
        let off = self.get::<i64>()?;
        match usize::try_from(off).ok().and_then(|o| at.checked_add(o)) {
            Some(i) if i <= self.b.len() && off >= 8 => {
                self.i = i;
                Ok(())
            }
            _ => bad("bad nested data offset"),
        }
    }
}

/// Parse a binary layer.
pub fn parse_usdc(b: &[u8]) -> R<LayerData> {
    let mut c = Cur { b, i: 0 };
    if c.bytes(8)? != IDENT {
        return bad("missing PXR-USDC header");
    }
    let v: [u8; 8] = c.get()?;
    let version = (v[0], v[1], v[2]);
    if version.0 != 0 || version.1 > 16 {
        return bad(format!("version {}.{}.{} is too new", v[0], v[1], v[2]));
    }
    let toc = c.get::<i64>()?;
    c.i = usize::try_from(toc).unwrap_or(usize::MAX);
    let mut sections = HashMap::new();
    for _ in 0..c.len()? {
        let name = c.bytes(16)?;
        let name = name.split(|b| *b == 0).next().unwrap_or(&[]).to_vec();
        let (start, size) = (c.get::<i64>()?, c.get::<i64>()?);
        sections.insert(name, (start, size));
    }
    let section = |name: &str| -> R<Cur> {
        match sections.get(name.as_bytes()) {
            Some(&(start, size)) if start >= 0 && size >= 0 && start as usize <= b.len() => {
                Ok(Cur { b, i: start as usize })
            }
            Some(_) => bad(format!("bad extent for section {name}")),
            None => bad(format!("missing section {name}")),
        }
    };
    let mut f = Crate { b, version, tokens: vec![], strings: vec![], paths: vec![] };
    f.read_tokens(section("TOKENS")?)?;
    f.strings = {
        let mut c = section("STRINGS")?;
        let n = c.len()?;
        c.many(n)?
    };
    let fields = f.read_fields(section("FIELDS")?)?;
    let field_sets: Vec<u32> = {
        let mut c = section("FIELDSETS")?;
        let n = c.len()?;
        if version < (0, 4, 0) { c.many(n)? } else { c.ints(n)?.iter().map(|v| *v as u32).collect() }
    };
    f.read_paths(section("PATHS")?)?;
    f.read_specs(section("SPECS")?, &fields, &field_sets)
}

impl<'a> Crate<'a> {
    fn read_tokens(&mut self, mut c: Cur<'a>) -> R<()> {
        let n = c.len()?;
        let size = c.len()?;
        let data = if self.version < (0, 4, 0) {
            c.bytes(size)?.to_vec()
        } else {
            let packed = c.len()?;
            match decompress(c.bytes(packed)?, size) {
                Some(d) if d.len() == size => d,
                _ => return bad("bad compressed tokens"),
            }
        };
        self.tokens = data.split(|b| *b == 0).take(n).map(|t| bytes_to_string(t).into()).collect();
        if self.tokens.len() != n { bad("token count mismatch") } else { Ok(()) }
    }

    fn read_fields(&self, mut c: Cur<'a>) -> R<Vec<(Token, u64)>> {
        let n = c.len()?;
        let pairs: Vec<(u32, u64)> = if self.version < (0, 4, 0) {
            let raw: Vec<[u32; 4]> = c.many(n)?;
            raw.iter().map(|r| (r[1], r[2] as u64 | (r[3] as u64) << 32)).collect()
        } else {
            let names = c.ints(n)?;
            let packed = c.len()?;
            let reps = decompress(c.bytes(packed)?, n.saturating_mul(8));
            let Some(reps) = reps.filter(|r| r.len() == n * 8) else { return bad("bad compressed fields") };
            names.iter().zip(reps.chunks_exact(8)).map(|(t, r)| (*t as u32, u64::take(r))).collect()
        };
        pairs.into_iter().map(|(t, r)| Ok((self.token(t)?, r))).collect()
    }

    fn read_paths(&mut self, mut c: Cur<'a>) -> R<()> {
        let n = c.len()?;
        self.paths = vec![Path::EMPTY; n];
        if self.version < (0, 4, 0) {
            return self.read_path_tree(c);
        }
        let n = c.len()?;
        let index = c.ints(n)?;
        let elems = c.ints(n)?;
        let jumps = c.ints(n)?;
        let mut pending = vec![(0usize, Path::EMPTY)];
        let mut budget = n;
        while let Some((mut i, mut parent)) = pending.pop() {
            loop {
                if i >= n || budget == 0 {
                    if n == 0 {
                        return Ok(());
                    }
                    return bad("bad path table");
                }
                budget -= 1;
                let e = elems[i];
                let p = self.make_path(&parent, e.unsigned_abs(), e < 0)?;
                let slot = self.paths.get_mut(index[i] as u32 as usize);
                *slot.ok_or(CrateError("bad path index".into()))? = p.clone();
                let j = jumps[i];
                let (child, sibling) = (j > 0 || j == -1, j >= 0);
                if child {
                    if sibling {
                        pending.push((i + j as usize, parent.clone()));
                    }
                    parent = p;
                }
                if !child && !sibling {
                    break;
                }
                // The very first entry is the root itself.
                if parent.is_empty() {
                    parent = Path::root();
                }
                i += 1;
            }
        }
        Ok(())
    }
    fn make_path(&self, parent: &Path, token: u32, property: bool) -> R<Path> {
        if parent.is_empty() {
            return Ok(Path::root());
        }
        let t = self.token(token)?;
        let p = if property { Some(parent.property(t)) } else { parent.append_element_string(&t) };
        p.filter(|p| !p.is_empty()).ok_or(CrateError("bad path element".into()))
    }
    /// Uncompressed path table from before version 0.4.
    fn read_path_tree(&mut self, c: Cur<'a>) -> R<()> {
        let mut pending = vec![(c, Path::EMPTY)];
        let mut budget = self.paths.len() + 1;
        while let Some((mut c, mut parent)) = pending.pop() {
            loop {
                if budget == 0 {
                    return bad("bad path table");
                }
                budget -= 1;
                if self.version == (0, 0, 1) {
                    c.bytes(4)?;
                }
                let (index, token) = (c.get::<u32>()?, c.get::<u32>()?);
                let bits = c.get::<[u8; 4]>()?[0];
                let p = self.make_path(&parent, token, bits & 4 != 0)?;
                let slot = self.paths.get_mut(index as usize);
                *slot.ok_or(CrateError("bad path index".into()))? = p.clone();
                let (child, sibling) = (bits & 1 != 0, bits & 2 != 0);
                if child {
                    if sibling {
                        let at = c.get::<i64>()?;
                        let i = usize::try_from(at).unwrap_or(usize::MAX);
                        pending.push((Cur { b: self.b, i }, parent.clone()));
                    }
                    parent = p;
                }
                if !child && !sibling {
                    break;
                }
                if parent.is_empty() {
                    parent = Path::root();
                }
            }
        }
        Ok(())
    }

    fn read_specs(&self, mut c: Cur<'a>, fields: &[(Token, u64)], sets: &[u32]) -> R<LayerData> {
        let n = c.len()?;
        let specs: Vec<[u32; 3]> = if self.version == (0, 0, 1) {
            c.many::<[u32; 4]>(n)?.iter().map(|s| [s[1], s[2], s[3]]).collect()
        } else if self.version < (0, 4, 0) {
            c.many(n)?
        } else {
            let (a, b, t) = (c.ints(n)?, c.ints(n)?, c.ints(n)?);
            (0..n).map(|i| [a[i] as u32, b[i] as u32, t[i] as u32]).collect()
        };
        let mut data = LayerData { specs: HashMap::with_capacity(n) };
        // Specs with equal contents share a field set, so decode each once.
        let mut cache: HashMap<u32, Vec<(Token, Value)>> = HashMap::new();
        for [path, set, ty] in specs {
            let path = self.path(path)?;
            let ty = SpecType::from_u32(ty);
            // Target and connection specs carry nothing that the owning
            // property's list does not.
            if matches!(ty, SpecType::RelationshipTarget | SpecType::Connection) {
                continue;
            }
            if let std::collections::hash_map::Entry::Vacant(e) = cache.entry(set) {
                let mut v = vec![];
                for &i in sets.get(set as usize..).unwrap_or(&[]).iter().take_while(|i| **i != !0) {
                    let Some((name, rep)) = fields.get(i as usize) else { return bad("bad field index") };
                    if name == TARGET_CHILDREN || name == CONNECTION_CHILDREN {
                        continue;
                    }
                    v.push((name.clone(), self.value(*rep, 0)?));
                }
                e.insert(v);
            }
            let spec = Spec { ty, fields: cache[&set].clone() };
            if let Some(Value::TokenVector(kids)) = spec.get(PRIM_CHILDREN) {
                let mut seen = std::collections::HashSet::new();
                if !kids.iter().all(|k| Path::is_valid_identifier(k) && seen.insert(k)) {
                    return bad(format!("invalid children for path '{path}'"));
                }
            }
            data.specs.insert(path, spec);
        }
        if !data.has_spec(&Path::root()) {
            return bad("no pseudo-root spec");
        }
        Ok(data)
    }

    // --- indexed lookups ---

    fn token(&self, i: u32) -> R<Token> {
        self.tokens.get(i as usize).cloned().ok_or(CrateError(format!("bad token index {i}")))
    }
    fn string(&self, i: u32) -> R<String> {
        match self.strings.get(i as usize) {
            Some(t) => self.token(*t).map(|t| t.to_string()),
            None => bad(format!("bad string index {i}")),
        }
    }
    fn path(&self, i: u32) -> R<Path> {
        self.paths.get(i as usize).cloned().ok_or(CrateError(format!("bad path index {i}")))
    }

    // --- values ---

    fn at(&self, payload: u64) -> Cur<'a> {
        Cur { b: self.b, i: payload as usize }
    }

    fn value(&self, rep: u64, depth: u32) -> R<Value> {
        // Values can nest through dictionaries; a corrupt file could loop.
        if depth > 64 {
            return bad("values nested too deeply");
        }
        let Some(kind) = Kind::from_u8((rep >> 48) as u8) else {
            return bad(format!("unknown value type {}", (rep >> 48) as u8));
        };
        if rep & ARRAY != 0 {
            return self.array(kind, rep);
        }
        if rep & ARRAY_EDIT != 0 {
            return self.array_edit(kind, rep, depth);
        }
        let payload = rep & PAYLOAD;
        let mut c = self.at(payload);
        if rep & INLINED != 0 {
            return self.inlined(kind, payload as u32);
        }
        macro_rules! fixed {
            ($($k:ident),*) => {
                match kind {
                    $(Kind::$k => return Ok(Value::$k(c.get()?)),)*
                    _ => {}
                }
            };
        }
        fixed!(
            Int64, UInt64, Double, TimeCode, Duration, Matrix2d, Matrix3d, Matrix4d, Quatd, Quatf,
            Quath, Vec2d, Vec2f, Vec2i, Vec3d, Vec3f, Vec3h, Vec3i, Vec4d, Vec4f, Vec4h, Vec4i
        );
        Ok(match kind {
            Kind::PathExpression => Value::PathExpression(PathExpression(self.string(c.get()?)?)),
            Kind::Dictionary => Value::Dictionary(self.dict(&mut c, depth)?),
            Kind::TokenListOp => Value::TokenListOp(self.list_op(&mut c, |s, c| s.token(c.get()?))?),
            Kind::StringListOp => Value::StringListOp(self.list_op(&mut c, |s, c| s.string(c.get()?))?),
            Kind::PathListOp => Value::PathListOp(self.list_op(&mut c, |s, c| s.path(c.get()?))?),
            Kind::ReferenceListOp => {
                Value::ReferenceListOp(self.list_op(&mut c, |s, c| s.reference(c, depth))?)
            }
            Kind::PayloadListOp => Value::PayloadListOp(self.list_op(&mut c, |s, c| s.payload(c))?),
            Kind::IntListOp => Value::IntListOp(self.list_op(&mut c, |_, c| c.get())?),
            Kind::Int64ListOp => Value::Int64ListOp(self.list_op(&mut c, |_, c| c.get())?),
            Kind::UIntListOp => Value::UIntListOp(self.list_op(&mut c, |_, c| c.get())?),
            Kind::UInt64ListOp => Value::UInt64ListOp(self.list_op(&mut c, |_, c| c.get())?),
            Kind::PathVector => Value::PathVector(self.vector(&mut c, |s, c| s.path(c.get()?))?),
            Kind::TokenVector => Value::TokenVector(self.vector(&mut c, |s, c| s.token(c.get()?))?),
            Kind::StringVector => Value::StringVector(self.vector(&mut c, |s, c| s.string(c.get()?))?),
            Kind::DoubleVector => {
                let n = c.len()?;
                Value::DoubleVector(c.many(n)?)
            }
            Kind::LayerOffsetVector => Value::LayerOffsetVector(self.vector(&mut c, |_, c| offset(c))?),
            Kind::VariantSelectionMap => {
                let mut m = VariantSelections::new();
                for _ in 0..c.len()? {
                    m.insert(self.string(c.get()?)?, self.string(c.get()?)?);
                }
                Value::VariantSelections(m)
            }
            Kind::TimeSamples => Value::TimeSamples(Arc::new(self.time_samples(&mut c, depth)?)),
            // Old files hold one payload where newer ones hold a list op.
            Kind::Payload => {
                let p = self.payload(&mut c)?;
                let empty = p.asset.is_empty() && p.prim_path.is_empty();
                Value::PayloadListOp(ListOp::explicit(if empty { vec![] } else { vec![p] }))
            }
            Kind::Value => self.nested(&mut c, depth)?,
            Kind::UnregisteredValue => Value::Unregistered(self.unregistered(&mut c, depth)?),
            Kind::UnregisteredListOp => Value::Unregistered(Unregistered::List(self.list_op(
                &mut c,
                |s, c| match s.unregistered(c, depth)? {
                    Unregistered::Text(t) => Ok(UnregisteredText(t)),
                    _ => bad("unexpected unregistered list item"),
                },
            )?)),
            Kind::Relocates => {
                Value::Relocates(self.vector(&mut c, |s, c| Ok((s.path(c.get()?)?, s.path(c.get()?)?)))?)
            }
            Kind::Spline => {
                let n = c.len()?;
                let blob = c.bytes(n)?;
                let mut custom = HashMap::new();
                for _ in 0..c.len()? {
                    let t = c.get::<f64>()?;
                    custom.insert(t.to_bits(), self.dict(&mut c, depth)?);
                }
                match Spline::from_binary(blob, |t| custom.remove(&t.to_bits()).unwrap_or_default()) {
                    Some(s) => Value::Spline(Arc::new(s)),
                    None => return bad("bad spline data"),
                }
            }
            Kind::ValueBlock => Value::Block,
            Kind::AnimationBlock => Value::AnimationBlock,
            k => return bad(format!("{k:?} value is not inlined")),
        })
    }

    fn inlined(&self, kind: Kind, v: u32) -> R<Value> {
        let raw = v.to_le_bytes();
        let i8s = raw.map(|b| b as i8);
        fn diagonal<const N: usize>(d: [i8; 4]) -> [[f64; N]; N] {
            std::array::from_fn(|i| std::array::from_fn(|j| if i == j { d[i] as f64 } else { 0.0 }))
        }
        macro_rules! small {
            ($k:ident, $n:literal, $f:expr) => {
                Value::$k(std::array::from_fn::<_, $n, _>(|i| $f(i8s[i])))
            };
        }
        let half = |x: i8| Half::from_f32(x as f32);
        Ok(match kind {
            Kind::Bool => Value::Bool(raw[0] != 0),
            Kind::UChar => Value::UChar(raw[0]),
            Kind::Int => Value::Int(v as i32),
            Kind::UInt => Value::UInt(v),
            Kind::Int64 => Value::Int64(v as i32 as i64),
            Kind::UInt64 => Value::UInt64(v as u64),
            Kind::Half => Value::Half(Half::take(&raw)),
            Kind::Float => Value::Float(f32::from_bits(v)),
            Kind::Double => Value::Double(f32::from_bits(v) as f64),
            Kind::String => Value::String(self.string(v)?),
            Kind::Token => Value::Token(self.token(v)?),
            Kind::Asset => Value::Asset(AssetPath::new(self.token(v)?.as_str())),
            Kind::Matrix2d => Value::Matrix2d(diagonal(i8s)),
            Kind::Matrix3d => Value::Matrix3d(diagonal(i8s)),
            Kind::Matrix4d => Value::Matrix4d(Mat4d(diagonal(i8s))),
            // Small enough to be stored whole rather than as int8s.
            Kind::Vec2h => Value::Vec2h(Pod::take(&raw)),
            Kind::Vec2d => small!(Vec2d, 2, |x| x as f64),
            Kind::Vec2f => small!(Vec2f, 2, |x| x as f32),
            Kind::Vec2i => small!(Vec2i, 2, |x| x as i32),
            Kind::Vec3d => small!(Vec3d, 3, |x| x as f64),
            Kind::Vec3f => small!(Vec3f, 3, |x| x as f32),
            Kind::Vec3h => small!(Vec3h, 3, half),
            Kind::Vec3i => small!(Vec3i, 3, |x| x as i32),
            Kind::Vec4d => small!(Vec4d, 4, |x| x as f64),
            Kind::Vec4f => small!(Vec4f, 4, |x| x as f32),
            Kind::Vec4h => small!(Vec4h, 4, half),
            Kind::Vec4i => small!(Vec4i, 4, |x| x as i32),
            Kind::Dictionary => Value::Dictionary(Dict::new()),
            Kind::Specifier => Value::Specifier(match v {
                0 => Specifier::Def,
                1 => Specifier::Over,
                2 => Specifier::Class,
                _ => return bad("bad specifier"),
            }),
            Kind::Permission => {
                Value::Permission(if v == 1 { Permission::Private } else { Permission::Public })
            }
            // 2 was "config", since folded into uniform.
            Kind::Variability => {
                Value::Variability(if v == 0 { Variability::Varying } else { Variability::Uniform })
            }
            Kind::ValueBlock => Value::Block,
            Kind::AnimationBlock => Value::AnimationBlock,
            k => return bad(format!("{k:?} cannot be inlined")),
        })
    }

    fn array(&self, kind: Kind, rep: u64) -> R<Value> {
        let payload = rep & PAYLOAD;
        if payload == 0 {
            return Value::empty_array(kind).ok_or(CrateError(format!("no arrays of {kind:?}")));
        }
        let mut c = self.at(payload);
        if self.version < (0, 5, 0) {
            c.bytes(4)?; // Rank, always 1.
        }
        let n = if self.version < (0, 7, 0) { c.get::<u32>()? as usize } else { c.len()? };
        let packed = rep & COMPRESSED != 0 && n >= MIN_COMPRESSED;
        let int_packed = packed && self.version >= (0, 5, 0);
        let float_packed = packed && self.version >= (0, 6, 0);

        macro_rules! ints {
            ($v:ident, $t:ty, $d:ident) => {{
                let v: Vec<$t> = if int_packed {
                    let size = c.len()?;
                    let v = $d(c.bytes(size)?, n).ok_or(CrateError("bad compressed integers".into()))?;
                    v.into_iter().map(|x| x as $t).collect()
                } else {
                    c.many(n)?
                };
                Value::$v(Arc::new(v))
            }};
        }
        macro_rules! floats {
            ($v:ident, $t:ty, $from:expr) => {{
                let v: Vec<$t> = if float_packed { self.packed_floats(&mut c, n, $from)? } else { c.many(n)? };
                Value::$v(Arc::new(v))
            }};
        }
        macro_rules! plain {
            ($($k:ident => $v:ident),*) => {
                match kind {
                    $(Kind::$k => return Ok(Value::$v(Arc::new(c.many(n)?))),)*
                    _ => {}
                }
            };
        }
        plain!(
            Bool => BoolArray, UChar => UCharArray, TimeCode => TimeCodeArray,
            Duration => DurationArray, Matrix2d => Matrix2dArray, Matrix3d => Matrix3dArray,
            Matrix4d => Matrix4dArray, Quatd => QuatdArray, Quatf => QuatfArray, Quath => QuathArray,
            Vec2d => Vec2dArray, Vec2f => Vec2fArray, Vec2h => Vec2hArray, Vec2i => Vec2iArray,
            Vec3d => Vec3dArray, Vec3f => Vec3fArray, Vec3h => Vec3hArray, Vec3i => Vec3iArray,
            Vec4d => Vec4dArray, Vec4f => Vec4fArray, Vec4h => Vec4hArray, Vec4i => Vec4iArray
        );
        Ok(match kind {
            Kind::Int => ints!(IntArray, i32, decode_i32),
            Kind::UInt => ints!(UIntArray, u32, decode_i32),
            Kind::Int64 => ints!(Int64Array, i64, decode_i64),
            Kind::UInt64 => ints!(UInt64Array, u64, decode_i64),
            Kind::Half => floats!(HalfArray, Half, |i: i32| Half::from_f32(i as f32)),
            Kind::Float => floats!(FloatArray, f32, |i: i32| i as f32),
            Kind::Double => floats!(DoubleArray, f64, |i: i32| i as f64),
            Kind::String => Value::StringArray(Arc::new(self.each(&mut c, n, |s, i| s.string(i))?)),
            Kind::Token => Value::TokenArray(Arc::new(self.each(&mut c, n, |s, i| s.token(i))?)),
            Kind::Asset => {
                Value::AssetArray(Arc::new(self.each(&mut c, n, |s, i| s.string(i).map(AssetPath::new))?))
            }
            Kind::PathExpression => Value::PathExpressionArray(Arc::new(
                self.each(&mut c, n, |s, i| s.string(i).map(PathExpression))?,
            )),
            k => return bad(format!("no arrays of {k:?}")),
        })
    }
    fn each<T>(&self, c: &mut Cur, n: usize, f: impl Fn(&Self, u32) -> R<T>) -> R<Vec<T>> {
        c.many::<u32>(n)?.into_iter().map(|i| f(self, i)).collect()
    }
    fn packed_floats<T: Pod + Clone>(&self, c: &mut Cur, n: usize, from: fn(i32) -> T) -> R<Vec<T>> {
        match c.get::<u8>()? {
            b'i' => Ok(c.ints(n)?.into_iter().map(from).collect()),
            b't' => {
                let k = c.get::<u32>()? as usize;
                let table: Vec<T> = c.many(k)?;
                c.ints(n)?
                    .into_iter()
                    .map(|i| table.get(i as u32 as usize).cloned().ok_or(CrateError("bad table index".into())))
                    .collect()
            }
            _ => bad("unknown array encoding"),
        }
    }

    fn array_edit(&self, kind: Kind, rep: u64, depth: u32) -> R<Value> {
        let identity = || ArrayEdit::new(kind).ok_or(CrateError("bad array edit".into()));
        if rep & PAYLOAD == 0 {
            return Ok(Value::ArrayEdit(Arc::new(identity()?)));
        }
        let mut c = self.at(rep & PAYLOAD);
        let literals = self.value(c.get()?, depth + 1)?;
        let ins = self.value(c.get()?, depth + 1)?;
        let Some(ins) = ins.slice::<i64>() else { return bad("bad array edit") };
        if literals.kind() != kind || !literals.is_array() {
            return bad("bad array edit literals");
        }
        match ArrayEdit::decode(literals, ins) {
            Some(e) => Ok(Value::ArrayEdit(Arc::new(e))),
            None => bad("bad array edit instructions"),
        }
    }

    fn vector<T>(&self, c: &mut Cur<'a>, f: impl Fn(&Self, &mut Cur<'a>) -> R<T>) -> R<Vec<T>> {
        let n = c.len()?;
        let mut v = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            v.push(f(self, c)?);
        }
        Ok(v)
    }
    fn list_op<T>(&self, c: &mut Cur<'a>, f: impl Fn(&Self, &mut Cur<'a>) -> R<T>) -> R<ListOp<T>> {
        let bits = c.get::<u8>()?;
        let mut l = ListOp { is_explicit: bits & 1 != 0, ..Default::default() };
        for (bit, slot) in [
            (2, &mut l.explicit),
            (4, &mut l.added),
            (32, &mut l.prepended),
            (64, &mut l.appended),
            (8, &mut l.deleted),
            (16, &mut l.ordered),
        ] {
            if bits & bit != 0 {
                *slot = self.vector(c, &f)?;
            }
        }
        Ok(l)
    }
    fn nested(&self, c: &mut Cur<'a>, depth: u32) -> R<Value> {
        c.skip_nested()?;
        self.value(c.get()?, depth + 1)
    }
    fn dict(&self, c: &mut Cur<'a>, depth: u32) -> R<Dict> {
        let mut d = Dict::new();
        for _ in 0..c.len()? {
            let k = self.string(c.get()?)?;
            d.insert(k, self.nested(c, depth)?);
        }
        Ok(d)
    }
    fn unregistered(&self, c: &mut Cur<'a>, depth: u32) -> R<Unregistered> {
        match self.nested(c, depth)? {
            Value::String(s) => Ok(Unregistered::Text(s)),
            Value::Dictionary(d) => Ok(Unregistered::Dict(d)),
            Value::Unregistered(l @ Unregistered::List(_)) => Ok(l),
            _ => bad("unexpected unregistered value"),
        }
    }
    fn reference(&self, c: &mut Cur<'a>, depth: u32) -> R<Reference> {
        Ok(Reference {
            asset: self.string(c.get()?)?,
            prim_path: self.path(c.get()?)?,
            offset: offset(c)?,
            custom_data: self.dict(c, depth)?,
        })
    }
    fn payload(&self, c: &mut Cur<'a>) -> R<Payload> {
        Ok(Payload {
            asset: self.string(c.get()?)?,
            prim_path: self.path(c.get()?)?,
            offset: if self.version >= (0, 8, 0) { offset(c)? } else { LayerOffset::IDENTITY },
        })
    }
    fn time_samples(&self, c: &mut Cur<'a>, depth: u32) -> R<TimeSamples> {
        c.skip_nested()?;
        let times = match self.value(c.get()?, depth + 1)? {
            Value::DoubleVector(v) => v,
            Value::DoubleArray(v) => v.to_vec(),
            _ => return bad("bad time sample times"),
        };
        c.skip_nested()?;
        let n = c.len()?;
        let reps: Vec<u64> = c.many(n)?;
        if reps.len() != times.len() {
            return bad("time sample count mismatch");
        }
        let mut s = TimeSamples(Vec::with_capacity(n));
        for (t, r) in times.into_iter().zip(reps) {
            s.0.push((t, self.value(r, depth + 1)?));
        }
        Ok(s)
    }
}

fn offset(c: &mut Cur) -> R<LayerOffset> {
    Ok(LayerOffset { offset: c.get()?, scale: c.get()? })
}
