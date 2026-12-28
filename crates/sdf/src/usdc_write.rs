//! Writer for binary "crate" layers.

use crate::codec::{compress, encode_i32, encode_i64};
use crate::layer::keys::*;
use crate::types::*;
use crate::usdc_read::{Pod, Version, ARRAY, ARRAY_EDIT, COMPRESSED, IDENT, INLINED, MIN_COMPRESSED};
use crate::value::{string_to_bytes, Dict, Kind, Value};
use crate::{LayerData, ListOp, Path, Token};
use oxusd_gf::Half;
use std::collections::HashMap;

/// Serialize a layer as `usdc`.
///
/// Files are written as version 0.8, which every USD release since 2019 reads,
/// or as the oldest later version that has what the layer uses.
pub fn write_usdc(data: &LayerData) -> Vec<u8> {
    let mut version = (0, 8, 0);
    for s in data.specs.values() {
        for (_, v) in &s.fields {
            version = version.max(needed(v));
        }
    }
    let mut w = Writer { out: vec![0; 88], version, ..Default::default() };
    // The path table marks property names by negating their token index, so
    // index 0 must be something that is never a property name.
    w.token(";-)");
    w.path(&Path::root());

    let skip = |t| matches!(t, SpecType::RelationshipTarget | SpecType::Connection);
    let mut specs: Vec<_> = data.specs.iter().filter(|(_, s)| !skip(s.ty)).collect();
    // Prims before properties, each in namespace order.
    specs.sort_by(|a, b| (a.0.is_property(), a.0).cmp(&(b.0.is_property(), b.0)));

    // Pack time samples in time order across the whole layer so that all the
    // data for one frame sits together.
    let mut by_time: Vec<(f64, usize, usize, &Value)> = vec![];
    for (i, (_, s)) in specs.iter().enumerate() {
        if let Some(Value::TimeSamples(ts)) = s.get(TIME_SAMPLES) {
            by_time.extend(ts.0.iter().enumerate().map(|(k, (t, v))| (*t, i, k, v)));
        }
    }
    by_time.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut sample_reps: HashMap<(usize, usize), u64> = HashMap::with_capacity(by_time.len());
    for (_, i, k, v) in by_time {
        let r = w.pack(v);
        sample_reps.insert((i, k), r);
    }

    let mut rows = Vec::with_capacity(specs.len());
    for (i, (p, s)) in specs.iter().enumerate() {
        let path = w.path(p);
        let mut set = Vec::with_capacity(s.fields.len());
        for (name, v) in &s.fields {
            if name == TARGET_CHILDREN || name == CONNECTION_CHILDREN {
                continue;
            }
            let rep = match v {
                Value::TimeSamples(ts) => {
                    let reps: Vec<u64> =
                        (0..ts.0.len()).filter_map(|k| sample_reps.get(&(i, k)).copied()).collect();
                    w.time_samples(ts, Some(reps))
                }
                v => w.pack(v),
            };
            set.push(w.field(name, rep));
        }
        let set = w.field_set(set);
        rows.push([path, set, s.ty as u32]);
    }
    w.finish(&rows)
}

/// Oldest file version that can represent a value.
fn needed(v: &Value) -> Version {
    match v {
        Value::TimeCode(_) | Value::TimeCodeArray(_) => (0, 9, 0),
        Value::PathExpression(_) | Value::PathExpressionArray(_) => (0, 10, 0),
        Value::Relocates(_) => (0, 11, 0),
        Value::Spline(s) => match s.binary_version() {
            1 => (0, 12, 0),
            2 => (0, 13, 0),
            3 => (0, 15, 0),
            _ => (0, 16, 0),
        },
        Value::ArrayEdit(e) => needed(&e.literals).max((0, 14, 0)),
        Value::Duration(_) | Value::DurationArray(_) => (0, 16, 0),
        Value::TimeSamples(ts) => ts.0.iter().map(|(_, v)| needed(v)).max().unwrap_or_default(),
        Value::Dictionary(d) | Value::Unregistered(Unregistered::Dict(d)) => {
            d.values().map(needed).max().unwrap_or_default()
        }
        _ => (0, 0, 0),
    }
}

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    version: Version,
    tokens: Vec<Token>,
    token_index: HashMap<Token, u32>,
    strings: Vec<u32>,
    string_index: HashMap<String, u32>,
    paths: Vec<Path>,
    path_index: HashMap<Path, u32>,
    fields: Vec<(u32, u64)>,
    field_index: HashMap<(u32, u64), u32>,
    field_sets: Vec<u32>,
    field_set_index: HashMap<Vec<u32>, u32>,
    /// Packed values by kind and encoded bytes, so equal ones are shared.
    dedup: HashMap<(u8, bool, Vec<u8>), u64>,
}

impl Writer {
    // --- tables ---

    fn token(&mut self, t: &str) -> u32 {
        if let Some(i) = self.token_index.get(t) {
            return *i;
        }
        let i = self.tokens.len() as u32;
        let t = Token::new(t);
        self.tokens.push(t.clone());
        self.token_index.insert(t, i);
        i
    }
    fn string(&mut self, s: &str) -> u32 {
        if let Some(i) = self.string_index.get(s) {
            return *i;
        }
        let t = self.token(s);
        let i = self.strings.len() as u32;
        self.strings.push(t);
        self.string_index.insert(s.into(), i);
        i
    }
    /// Index of a path, adding its ancestors and element names as well.
    fn path(&mut self, p: &Path) -> u32 {
        if let Some(i) = self.path_index.get(p) {
            return *i;
        }
        if !p.is_empty() && !p.is_root() {
            self.path(&p.parent());
            if p.is_prim_property() {
                self.token(p.name());
            } else {
                self.token(&p.element_string());
            }
        }
        let i = self.paths.len() as u32;
        self.paths.push(p.clone());
        self.path_index.insert(p.clone(), i);
        i
    }
    fn field(&mut self, name: &Token, rep: u64) -> u32 {
        let key = (self.token(name), rep);
        let next = self.fields.len() as u32;
        *self.field_index.entry(key).or_insert_with(|| {
            self.fields.push(key);
            next
        })
    }
    fn field_set(&mut self, set: Vec<u32>) -> u32 {
        let next = self.field_sets.len() as u32;
        *self.field_set_index.entry(set).or_insert_with_key(|set| {
            self.field_sets.extend(set);
            self.field_sets.push(!0);
            next
        })
    }

    // --- values ---

    fn rep(kind: Kind, flags: u64, payload: u64) -> u64 {
        flags | (kind as u8 as u64) << 48 | payload
    }

    /// Append encoded bytes, unless an equal value was already written.
    fn store(&mut self, kind: Kind, array: bool, flags: u64, bytes: Vec<u8>) -> u64 {
        let key = (kind as u8, array, bytes);
        if let Some(r) = self.dedup.get(&key) {
            return *r;
        }
        if array {
            self.out.resize(self.out.len().next_multiple_of(8), 0);
        }
        let r = Self::rep(kind, flags, self.out.len() as u64);
        self.out.extend_from_slice(&key.2);
        self.dedup.insert(key, r);
        r
    }

    fn pack(&mut self, v: &Value) -> u64 {
        let k = v.kind();
        if v.is_array() {
            return self.pack_array(k, v);
        }
        if let Some(i) = self.inline(v) {
            return Self::rep(k, INLINED, i as u64);
        }
        macro_rules! fixed {
            ($($n:ident),*) => {
                match v {
                    $(Value::$n(x) => {
                        let mut b = vec![];
                        x.put(&mut b);
                        return self.store(k, false, 0, b);
                    })*
                    _ => {}
                }
            };
        }
        fixed!(
            Int64, UInt64, Double, TimeCode, Duration, Matrix2d, Matrix3d, Matrix4d, Quatd, Quatf,
            Quath, Vec2d, Vec2f, Vec2i, Vec3d, Vec3f, Vec3h, Vec3i, Vec4d, Vec4f, Vec4h, Vec4i
        );
        let mut b: Vec<u8> = vec![];
        match v {
            Value::PathExpression(e) => self.string(&e.0).put(&mut b),
            Value::TokenListOp(l) => self.list_op(&mut b, l, |w, b, t| w.token(t).put(b)),
            Value::StringListOp(l) => self.list_op(&mut b, l, |w, b, t| w.string(t).put(b)),
            Value::PathListOp(l) => self.list_op(&mut b, l, |w, b, t| w.path(t).put(b)),
            Value::IntListOp(l) => self.list_op(&mut b, l, |_, b, t| t.put(b)),
            Value::Int64ListOp(l) => self.list_op(&mut b, l, |_, b, t| t.put(b)),
            Value::UIntListOp(l) => self.list_op(&mut b, l, |_, b, t| t.put(b)),
            Value::UInt64ListOp(l) => self.list_op(&mut b, l, |_, b, t| t.put(b)),
            Value::PayloadListOp(l) => self.list_op(&mut b, l, |w, b, p| {
                w.string(&p.asset).put(b);
                w.path(&p.prim_path).put(b);
                [p.offset.offset, p.offset.scale].put(b);
            }),
            Value::PathVector(v) => self.vector(&mut b, v, |w, b, t| w.path(t).put(b)),
            Value::TokenVector(v) => self.vector(&mut b, v, |w, b, t| w.token(t).put(b)),
            Value::StringVector(v) => self.vector(&mut b, v, |w, b, t| w.string(t).put(b)),
            Value::DoubleVector(v) => self.vector(&mut b, v, |_, b, t| t.put(b)),
            Value::LayerOffsetVector(v) => {
                self.vector(&mut b, v, |_, b, o| [o.offset, o.scale].put(b));
            }
            Value::Relocates(v) => self.vector(&mut b, v, |w, b, (s, t)| {
                w.path(s).put(b);
                w.path(t).put(b);
            }),
            Value::VariantSelections(m) => {
                (m.len() as u64).put(&mut b);
                for (s, v) in m {
                    self.string(s).put(&mut b);
                    self.string(v).put(&mut b);
                }
            }
            // Values below contain other values. Those are written first, and
            // the bytes here refer to them.
            Value::Dictionary(d) => self.dict(&mut b, d),
            Value::ReferenceListOp(l) => self.list_op(&mut b, l, |w, b, r| {
                w.string(&r.asset).put(b);
                w.path(&r.prim_path).put(b);
                [r.offset.offset, r.offset.scale].put(b);
                w.dict(b, &r.custom_data);
            }),
            Value::Unregistered(Unregistered::Text(t)) => self.nested(&mut b, &Value::String(t.clone())),
            Value::Unregistered(Unregistered::Dict(d)) => self.nested(&mut b, &Value::Dictionary(d.clone())),
            Value::Unregistered(Unregistered::List(l)) => {
                let mut inner = vec![];
                self.list_op(&mut inner, l, |w, b, t| w.nested(b, &Value::String(t.0.clone())));
                let r = self.store(Kind::UnregisteredListOp, false, 0, inner);
                nested_rep(&mut b, r);
            }
            Value::Spline(s) => {
                let blob = s.to_binary();
                (blob.len() as u64).put(&mut b);
                b.extend(blob);
                let custom = s.custom_data();
                (custom.len() as u64).put(&mut b);
                for (t, d) in custom {
                    f64::from_bits(t).put(&mut b);
                    self.dict(&mut b, d);
                }
            }
            Value::TimeSamples(ts) => return self.time_samples(ts, None),
            Value::ArrayEdit(e) => {
                if e.edits.is_empty() {
                    return Self::rep(k, ARRAY_EDIT, 0);
                }
                let literals = self.pack(&e.literals);
                let ins = self.pack(&e.encode().into());
                [literals, ins].put(&mut b);
                b.push(0);
                // Tag the key so it cannot match a plain value's bytes.
                b.push(0xE0);
                return self.store(k, false, ARRAY_EDIT, b);
            }
            // The format has no type for a bare path; keep it as a string.
            Value::Path(p) => return self.pack(&Value::String(p.to_string())),
            _ => {}
        }
        self.store(k, false, 0, b)
    }

    /// The 32-bit form of a value, if it has one.
    fn inline(&mut self, v: &Value) -> Option<u32> {
        fn small(v: &[f64]) -> Option<u32> {
            let mut b = [0u8; 4];
            for (x, o) in v.iter().zip(&mut b) {
                if *x != (*x as i8) as f64 {
                    return None;
                }
                *o = *x as i8 as u8;
            }
            Some(u32::from_le_bytes(b))
        }
        fn diagonal<const N: usize>(m: &[[f64; N]; N]) -> Option<u32> {
            for (i, r) in m.iter().enumerate() {
                if r.iter().enumerate().any(|(j, x)| i != j && *x != 0.0) {
                    return None;
                }
            }
            small(&std::array::from_fn::<f64, N, _>(|i| m[i][i]))
        }
        Some(match v {
            Value::Bool(b) => *b as u32,
            Value::UChar(b) => *b as u32,
            Value::Int(i) => *i as u32,
            Value::UInt(i) => *i,
            Value::Int64(i) => i32::try_from(*i).ok()? as u32,
            Value::UInt64(i) => u32::try_from(*i).ok()?,
            Value::Half(h) => h.to_bits() as u32,
            Value::Float(f) => f.to_bits(),
            Value::Double(d) => {
                let f = *d as f32;
                (f as f64 == *d && f.is_finite()).then(|| f.to_bits())?
            }
            Value::String(s) => self.string(s),
            Value::Token(t) => self.token(t),
            Value::Asset(a) => self.token(&a.path),
            Value::Vec2h(h) => h[0].to_bits() as u32 | (h[1].to_bits() as u32) << 16,
            Value::Vec2d(v) => small(v)?,
            Value::Vec2f(v) => small(&v.map(f64::from))?,
            Value::Vec2i(v) => small(&v.map(f64::from))?,
            Value::Vec3d(v) => small(v)?,
            Value::Vec3f(v) => small(&v.map(f64::from))?,
            Value::Vec3h(v) => small(&v.map(Half::to_f64))?,
            Value::Vec3i(v) => small(&v.map(f64::from))?,
            Value::Vec4d(v) => small(v)?,
            Value::Vec4f(v) => small(&v.map(f64::from))?,
            Value::Vec4h(v) => small(&v.map(Half::to_f64))?,
            Value::Vec4i(v) => small(&v.map(f64::from))?,
            Value::Matrix2d(m) => diagonal(m)?,
            Value::Matrix3d(m) => diagonal(m)?,
            Value::Matrix4d(m) => diagonal(&m.0)?,
            Value::Dictionary(d) if d.is_empty() => 0,
            Value::Specifier(s) => *s as u32,
            Value::Permission(p) => *p as u32,
            Value::Variability(v) => *v as u32,
            Value::Block | Value::AnimationBlock => 0,
            _ => return None,
        })
    }

    fn pack_array(&mut self, k: Kind, v: &Value) -> u64 {
        if v.is_empty() {
            return Self::rep(k, ARRAY, 0);
        }
        let n = v.len().unwrap_or(0);
        let mut b = vec![];
        (n as u64).put(&mut b);
        macro_rules! plain {
            ($($a:ident),*) => {
                match v {
                    $(Value::$a(x) => {
                        x.iter().for_each(|x| x.put(&mut b));
                        return self.store(k, true, ARRAY, b);
                    })*
                    _ => {}
                }
            };
        }
        plain!(
            BoolArray, UCharArray, TimeCodeArray, DurationArray, Matrix2dArray, Matrix3dArray,
            Matrix4dArray, QuatdArray, QuatfArray, QuathArray, Vec2dArray, Vec2fArray, Vec2hArray,
            Vec2iArray, Vec3dArray, Vec3fArray, Vec3hArray, Vec3iArray, Vec4dArray, Vec4fArray,
            Vec4hArray, Vec4iArray
        );
        fn sized(b: &mut Vec<u8>, c: Vec<u8>) {
            (c.len() as u64).put(b);
            b.extend(c);
        }
        let small = n < MIN_COMPRESSED;
        macro_rules! ints {
            ($x:expr, $t:ty, $enc:ident) => {{
                if small {
                    $x.iter().for_each(|x| x.put(&mut b));
                    return self.store(k, true, ARRAY, b);
                }
                sized(&mut b, $enc(&$x.iter().map(|x| *x as $t).collect::<Vec<_>>()));
                return self.store(k, true, ARRAY | COMPRESSED, b);
            }};
        }
        match v {
            Value::IntArray(x) => ints!(x, i32, encode_i32),
            Value::UIntArray(x) => ints!(x, i32, encode_i32),
            Value::Int64Array(x) => ints!(x, i64, encode_i64),
            Value::UInt64Array(x) => ints!(x, i64, encode_i64),
            Value::HalfArray(x) => return self.pack_floats(k, x, b, Half::to_f64, |x| x.to_bits() as u64),
            Value::FloatArray(x) => return self.pack_floats(k, x, b, f64::from, |x| x.to_bits() as u64),
            Value::DoubleArray(x) => return self.pack_floats(k, x, b, |x| x, f64::to_bits),
            Value::StringArray(x) => x.iter().for_each(|s| self.string(s).put(&mut b)),
            Value::TokenArray(x) => x.iter().for_each(|s| self.token(s).put(&mut b)),
            Value::AssetArray(x) => x.iter().for_each(|s| self.string(&s.path).put(&mut b)),
            Value::PathExpressionArray(x) => x.iter().for_each(|s| self.string(&s.0).put(&mut b)),
            _ => {}
        }
        self.store(k, true, ARRAY, b)
    }

    /// Floats that are all whole numbers become integers, and those with few
    /// distinct values become a table and indices. Others are stored as is.
    fn pack_floats<T: Pod + Copy>(
        &mut self,
        k: Kind,
        x: &[T],
        mut b: Vec<u8>,
        to_f64: fn(T) -> f64,
        bits: fn(T) -> u64,
    ) -> u64 {
        if x.len() >= MIN_COMPRESSED {
            let whole = |v: f64| v == (v as i32) as f64 && !(v == 0.0 && v.is_sign_negative());
            if x.iter().all(|v| whole(to_f64(*v))) {
                let c = encode_i32(&x.iter().map(|v| to_f64(*v) as i32).collect::<Vec<_>>());
                b.push(b'i');
                (c.len() as u64).put(&mut b);
                b.extend(c);
                return self.store(k, true, ARRAY | COMPRESSED, b);
            }
            let max = (x.len() / 4).min(1024);
            let mut table: HashMap<u64, i32> = HashMap::new();
            let mut lut = vec![];
            let mut index = Vec::with_capacity(x.len());
            for v in x {
                let next = lut.len() as i32;
                let i = *table.entry(bits(*v)).or_insert_with(|| {
                    lut.push(*v);
                    next
                });
                index.push(i);
                if lut.len() > max {
                    break;
                }
            }
            if lut.len() <= max {
                b.push(b't');
                (lut.len() as u32).put(&mut b);
                lut.iter().for_each(|v| v.put(&mut b));
                let c = encode_i32(&index);
                (c.len() as u64).put(&mut b);
                b.extend(c);
                return self.store(k, true, ARRAY | COMPRESSED, b);
            }
        }
        x.iter().for_each(|v| v.put(&mut b));
        self.store(k, true, ARRAY, b)
    }

    fn time_samples(&mut self, ts: &TimeSamples, reps: Option<Vec<u64>>) -> u64 {
        let times = self.pack(&Value::DoubleVector(ts.times().collect()));
        let reps = reps.unwrap_or_else(|| ts.0.iter().map(|(_, v)| self.pack(v)).collect());
        let mut b = vec![];
        nested_rep(&mut b, times);
        8i64.put(&mut b);
        (reps.len() as u64).put(&mut b);
        reps.iter().for_each(|r| r.put(&mut b));
        self.store(Kind::TimeSamples, false, 0, b)
    }

    fn vector<T>(&mut self, b: &mut Vec<u8>, v: &[T], f: impl Fn(&mut Self, &mut Vec<u8>, &T)) {
        (v.len() as u64).put(b);
        for x in v {
            f(self, b, x);
        }
    }
    fn list_op<T>(&mut self, b: &mut Vec<u8>, l: &ListOp<T>, f: impl Fn(&mut Self, &mut Vec<u8>, &T)) {
        let lists = [
            (2u8, &l.explicit),
            (4, &l.added),
            (32, &l.prepended),
            (64, &l.appended),
            (8, &l.deleted),
            (16, &l.ordered),
        ];
        let bits = lists.iter().filter(|(_, v)| !v.is_empty()).map(|(b, _)| b).sum::<u8>();
        b.push(bits | l.is_explicit as u8);
        for (_, v) in lists {
            if !v.is_empty() {
                self.vector(b, v, &f);
            }
        }
    }
    fn nested(&mut self, b: &mut Vec<u8>, v: &Value) {
        let r = self.pack(v);
        nested_rep(b, r);
    }
    fn dict(&mut self, b: &mut Vec<u8>, d: &Dict) {
        (d.len() as u64).put(b);
        for (k, v) in d {
            self.string(k).put(b);
            self.nested(b, v);
        }
    }

    // --- file structure ---

    fn finish(mut self, specs: &[[u32; 3]]) -> Vec<u8> {
        let mut toc: Vec<(&str, usize, usize)> = vec![];
        let mut out = std::mem::take(&mut self.out);
        let ints = |out: &mut Vec<u8>, v: Vec<i32>| {
            let c = encode_i32(&v);
            (c.len() as u64).put(out);
            out.extend(c);
        };
        let mut section = |out: &mut Vec<u8>, name, f: &dyn Fn(&mut Vec<u8>)| {
            let start = out.len();
            f(out);
            toc.push((name, start, out.len() - start));
        };

        // Names for the path table have to exist before tokens are written.
        let mut sorted: Vec<(&Path, u32)> =
            self.paths.iter().enumerate().filter(|(_, p)| !p.is_empty()).map(|(i, p)| (p, i as u32)).collect();
        sorted.sort();
        let n = sorted.len();
        // For each path, where the next one that is not below it starts.
        let mut end = vec![n; n];
        let mut open: Vec<usize> = vec![];
        for (i, (p, _)) in sorted.iter().enumerate() {
            while open.last().is_some_and(|&o| sorted[o].0.depth() >= p.depth()) {
                end[open.pop().unwrap()] = i;
            }
            open.push(i);
        }
        let mut elems = Vec::with_capacity(n);
        let mut jumps = Vec::with_capacity(n);
        for (i, (p, _)) in sorted.iter().enumerate() {
            elems.push(if p.is_root() {
                0
            } else if p.is_prim_property() {
                -(self.token_index[p.name()] as i32)
            } else {
                self.token_index[p.element_string().as_str()] as i32
            });
            let child = i + 1 < end[i];
            let sibling = end[i] < n && sorted[end[i]].0.depth() == p.depth();
            jumps.push(match (child, sibling) {
                (true, true) => (end[i] - i) as i32,
                (false, true) => 0,
                (true, false) => -1,
                (false, false) => -2,
            });
        }

        section(&mut out, "TOKENS", &|o| {
            let mut text = vec![];
            for t in &self.tokens {
                text.extend(string_to_bytes(t));
                text.push(0);
            }
            let c = compress(&text);
            [self.tokens.len() as u64, text.len() as u64, c.len() as u64].put(o);
            o.extend(c);
        });
        section(&mut out, "STRINGS", &|o| {
            (self.strings.len() as u64).put(o);
            self.strings.iter().for_each(|s| s.put(o));
        });
        section(&mut out, "FIELDS", &|o| {
            (self.fields.len() as u64).put(o);
            ints(o, self.fields.iter().map(|f| f.0 as i32).collect());
            let mut reps = vec![];
            self.fields.iter().for_each(|f| f.1.put(&mut reps));
            let c = compress(&reps);
            (c.len() as u64).put(o);
            o.extend(c);
        });
        section(&mut out, "FIELDSETS", &|o| {
            (self.field_sets.len() as u64).put(o);
            ints(o, self.field_sets.iter().map(|f| *f as i32).collect());
        });
        section(&mut out, "PATHS", &|o| {
            [self.paths.len() as u64, n as u64].put(o);
            ints(o, sorted.iter().map(|(_, i)| *i as i32).collect());
            ints(o, elems.clone());
            ints(o, jumps.clone());
        });
        section(&mut out, "SPECS", &|o| {
            (specs.len() as u64).put(o);
            for c in 0..3 {
                ints(o, specs.iter().map(|s| s[c] as i32).collect());
            }
        });

        let toc_at = out.len() as i64;
        (toc.len() as u64).put(&mut out);
        for (name, start, size) in toc {
            let mut n = [0u8; 16];
            n[..name.len()].copy_from_slice(name.as_bytes());
            out.extend(n);
            [start as i64, size as i64].put(&mut out);
        }
        let v = self.version;
        out[..8].copy_from_slice(IDENT);
        out[8..11].copy_from_slice(&[v.0, v.1, v.2]);
        out[16..24].copy_from_slice(&toc_at.to_le_bytes());
        out
    }
}

/// Reference to a value that has already been written: a forward offset past
/// itself, since no nested data follows, then the value's rep.
fn nested_rep(b: &mut Vec<u8>, rep: u64) {
    8i64.put(b);
    rep.put(b);
}
