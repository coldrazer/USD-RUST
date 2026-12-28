//! Sparse array edits (`VtArrayEdit`): a small program that modifies whatever
//! array a weaker opinion provides.

use crate::value::{Kind, Value};
use std::sync::Arc;

/// Insert position meaning "at the end".
pub const END: i64 = i64::MIN;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Edit {
    /// literal index -> array index
    Write(i64, i64),
    WriteRef(i64, i64),
    Insert(i64, i64),
    InsertRef(i64, i64),
    Erase(i64),
    MinSize(i64),
    /// size, literal index
    MinSizeFill(i64, i64),
    Resize(i64),
    ResizeFill(i64, i64),
    MaxSize(i64),
}

#[derive(Clone, PartialEq, Debug)]
pub struct ArrayEdit {
    /// Array value holding the literals that edits refer to.
    pub literals: Value,
    pub edits: Vec<Edit>,
}

impl ArrayEdit {
    pub fn new(kind: Kind) -> Option<Self> {
        Some(ArrayEdit { literals: Value::empty_array(kind)?, edits: vec![] })
    }
    pub fn literal(&mut self, v: Value) -> Option<i64> {
        let i = self.literals.len()? as i64;
        self.literals.push(v).then_some(i)
    }

    pub fn text(&self, out: &mut String) {
        let lit = |i: i64| self.literals.element(i as usize).map(|v| v.to_text()).unwrap_or_default();
        let ins = |what: String, at: i64| match at {
            0 => format!("prepend {what}"),
            END => format!("append {what}"),
            _ => format!("insert {what} at [{at}]"),
        };
        out.push_str("edit [");
        for (i, e) in self.edits.iter().enumerate() {
            if i > 0 {
                out.push_str("; ");
            }
            out.push_str(&match *e {
                Edit::Write(l, d) => format!("write {} to [{d}]", lit(l)),
                Edit::WriteRef(s, d) => format!("write [{s}] to [{d}]"),
                Edit::Insert(l, d) => ins(lit(l), d),
                Edit::InsertRef(s, d) => ins(format!("[{s}]"), d),
                Edit::Erase(i) => format!("erase [{i}]"),
                Edit::MinSize(n) => format!("minsize {n}"),
                Edit::MinSizeFill(n, l) => format!("minsize {n} fill {}", lit(l)),
                Edit::Resize(n) => format!("resize {n}"),
                Edit::ResizeFill(n, l) => format!("resize {n} fill {}", lit(l)),
                Edit::MaxSize(n) => format!("maxsize {n}"),
            });
        }
        out.push(']');
    }

    /// Run the edits on `weaker`. Out-of-range edits are skipped, as in the
    /// reference.
    pub fn apply(&self, weaker: &Value) -> Option<Value> {
        macro_rules! go {
            ($(($v:ident, $a:ident, $t:ty, $id:literal, $name:literal, [$($d:literal),*])),* $(,)?) => {
                match (&self.literals, weaker) {
                    $((Value::$a(l), Value::$a(w)) => {
                        let mut r = (**w).clone();
                        self.run(l, &mut r, default_elem(Kind::$v).and_then(|v| match v {
                            Value::$v(x) => Some(x),
                            _ => None,
                        })?);
                        Some(Value::$a(Arc::new(r)))
                    })*
                    _ => None,
                }
            };
        }
        crate::with_elem_types!(go)
    }

    fn run<T: Clone>(&self, lits: &[T], r: &mut Vec<T>, zero: T) {
        let reference = |i: i64, n: usize| {
            let i = if i < 0 { i + n as i64 } else { i };
            (0..n as i64).contains(&i).then_some(i as usize)
        };
        let position = |i: i64, n: usize| {
            let i = if i == END { n as i64 } else if i < 0 { i + n as i64 } else { i };
            (0..=n as i64).contains(&i).then_some(i as usize)
        };
        let lit = |i: i64| usize::try_from(i).ok().and_then(|i| lits.get(i)).cloned();
        for e in &self.edits {
            let n = r.len();
            match *e {
                Edit::Write(l, d) => {
                    if let (Some(v), Some(d)) = (lit(l), reference(d, n)) {
                        r[d] = v;
                    }
                }
                Edit::WriteRef(s, d) => {
                    if let (Some(s), Some(d)) = (reference(s, n), reference(d, n)) {
                        r[d] = r[s].clone();
                    }
                }
                Edit::Insert(l, d) => {
                    if let (Some(v), Some(d)) = (lit(l), position(d, n)) {
                        r.insert(d, v);
                    }
                }
                Edit::InsertRef(s, d) => {
                    if let (Some(s), Some(d)) = (reference(s, n), position(d, n)) {
                        let v = r[s].clone();
                        r.insert(d, v);
                    }
                }
                Edit::Erase(i) => {
                    if let Some(i) = reference(i, n) {
                        r.remove(i);
                    }
                }
                Edit::MinSize(k) if k >= 0 && n < k as usize => r.resize(k as usize, zero.clone()),
                Edit::MinSizeFill(k, l) if k >= 0 && n < k as usize => {
                    if let Some(v) = lit(l) {
                        r.resize(k as usize, v);
                    }
                }
                Edit::Resize(k) if k >= 0 => r.resize(k as usize, zero.clone()),
                Edit::ResizeFill(k, l) if k >= 0 => {
                    if let Some(v) = lit(l) {
                        r.resize(k as usize, v);
                    }
                }
                Edit::MaxSize(k) if k >= 0 => r.truncate(k as usize),
                _ => {}
            }
        }
    }

    /// The edit equivalent to `weaker` followed by `self`.
    pub fn compose(&self, weaker: &ArrayEdit) -> Option<ArrayEdit> {
        let offset = weaker.literals.len()? as i64;
        let mut out = weaker.clone();
        for i in 0..self.literals.len()? {
            if !out.literals.push(self.literals.element(i)?) {
                return None;
            }
        }
        out.edits.extend(self.edits.iter().map(|e| match *e {
            Edit::Write(l, d) => Edit::Write(l + offset, d),
            Edit::Insert(l, d) => Edit::Insert(l + offset, d),
            Edit::MinSizeFill(n, l) => Edit::MinSizeFill(n, l + offset),
            Edit::ResizeFill(n, l) => Edit::ResizeFill(n, l + offset),
            e => e,
        }));
        Some(out)
    }

    /// Instruction stream as crate files store it: runs of one opcode, each
    /// led by a word with the count in the low 56 bits and the opcode on top.
    pub fn encode(&self) -> Vec<i64> {
        let mut out: Vec<i64> = Vec::new();
        let mut run: Option<(i64, usize)> = None;
        for e in &self.edits {
            let (op, a, b) = match *e {
                Edit::Write(a, b) => (0, a, Some(b)),
                Edit::WriteRef(a, b) => (1, a, Some(b)),
                Edit::Insert(a, b) => (2, a, Some(b)),
                Edit::InsertRef(a, b) => (3, a, Some(b)),
                Edit::Erase(a) => (4, a, None),
                Edit::MinSize(a) => (5, a, None),
                Edit::MinSizeFill(a, b) => (6, a, Some(b)),
                Edit::Resize(a) => (7, a, None),
                Edit::ResizeFill(a, b) => (8, a, Some(b)),
                Edit::MaxSize(a) => (9, a, None),
            };
            match run {
                Some((o, at)) if o == op => out[at] += 1,
                _ => {
                    run = Some((op, out.len()));
                    out.push((op << 56) | 1);
                }
            }
            out.push(a);
            out.extend(b);
        }
        out
    }

    pub fn decode(literals: Value, ins: &[i64]) -> Option<ArrayEdit> {
        let mut edits = vec![];
        let mut it = ins.iter().copied();
        while let Some(w) = it.next() {
            let (op, count) = ((w >> 56) & 0xff, w & ((1 << 56) - 1));
            for _ in 0..count {
                let a = it.next()?;
                edits.push(match op {
                    0 => Edit::Write(a, it.next()?),
                    1 => Edit::WriteRef(a, it.next()?),
                    2 => Edit::Insert(a, it.next()?),
                    3 => Edit::InsertRef(a, it.next()?),
                    4 => Edit::Erase(a),
                    5 => Edit::MinSize(a),
                    6 => Edit::MinSizeFill(a, it.next()?),
                    7 => Edit::Resize(a),
                    8 => Edit::ResizeFill(a, it.next()?),
                    9 => Edit::MaxSize(a),
                    _ => return None,
                });
            }
        }
        Some(ArrayEdit { literals, edits })
    }
}

/// `VtZero`-like default for one element.
pub fn default_elem(kind: Kind) -> Option<Value> {
    use oxusd_gf::{Half, Mat4d, Quat};
    let h = Half::default();
    Some(match kind {
        Kind::Bool => Value::Bool(false),
        Kind::UChar => Value::UChar(0),
        Kind::Int => Value::Int(0),
        Kind::UInt => Value::UInt(0),
        Kind::Int64 => Value::Int64(0),
        Kind::UInt64 => Value::UInt64(0),
        Kind::Half => Value::Half(h),
        Kind::Float => Value::Float(0.0),
        Kind::Double => Value::Double(0.0),
        Kind::String => Value::String(String::new()),
        Kind::Token => Value::Token("".into()),
        Kind::Asset => Value::Asset(Default::default()),
        Kind::Matrix2d => Value::Matrix2d([[1.0, 0.0], [0.0, 1.0]]),
        Kind::Matrix3d => Value::Matrix3d([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
        Kind::Matrix4d => Value::Matrix4d(Mat4d::IDENTITY),
        Kind::Quatd => Value::Quatd(Quat::new(1.0, 0.0, 0.0, 0.0)),
        Kind::Quatf => Value::Quatf(Quat::new(1.0, 0.0, 0.0, 0.0)),
        Kind::Quath => Value::Quath(Quat::new(Half::from_f32(1.0), h, h, h)),
        Kind::Vec2d => Value::Vec2d([0.0; 2]),
        Kind::Vec2f => Value::Vec2f([0.0; 2]),
        Kind::Vec2h => Value::Vec2h([h; 2]),
        Kind::Vec2i => Value::Vec2i([0; 2]),
        Kind::Vec3d => Value::Vec3d([0.0; 3]),
        Kind::Vec3f => Value::Vec3f([0.0; 3]),
        Kind::Vec3h => Value::Vec3h([h; 3]),
        Kind::Vec3i => Value::Vec3i([0; 3]),
        Kind::Vec4d => Value::Vec4d([0.0; 4]),
        Kind::Vec4f => Value::Vec4f([0.0; 4]),
        Kind::Vec4h => Value::Vec4h([h; 4]),
        Kind::Vec4i => Value::Vec4i([0; 4]),
        Kind::TimeCode => Value::TimeCode(Default::default()),
        Kind::Duration => Value::Duration(Default::default()),
        Kind::PathExpression => Value::PathExpression(Default::default()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_apply_and_encode() {
        let e = ArrayEdit {
            literals: vec![10i32, 20].into(),
            edits: vec![Edit::Insert(0, 0), Edit::Insert(1, END), Edit::Write(1, -2), Edit::Erase(1), Edit::MinSize(6)],
        };
        let r = e.apply(&vec![1i32, 2, 3].into()).unwrap();
        assert_eq!(r, vec![10i32, 2, 20, 20, 0, 0].into());
        assert_eq!(ArrayEdit::decode(e.literals.clone(), &e.encode()).unwrap(), e);
        let mut s = String::new();
        e.text(&mut s);
        assert_eq!(s, "edit [prepend 10; append 20; write 20 to [-2]; erase [1]; minsize 6]");
    }
}
