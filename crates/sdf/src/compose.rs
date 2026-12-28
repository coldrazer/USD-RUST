//! Combining a stronger opinion with a weaker one, for the value types where
//! the stronger does not simply win.

use crate::pathexpr::Expr;
use crate::{Dict, ListOp, PathExpression, TimeSamples, Value};
use std::sync::Arc;

fn over_dict(strong: &Dict, weak: &Dict) -> Dict {
    let mut d = weak.clone();
    for (k, s) in strong {
        let v = match weak.get(k) {
            Some(w) => match (s, w) {
                (Value::Dictionary(_), Value::Dictionary(_)) => s.over(w),
                _ => None,
            },
            None => None,
        };
        d.insert(k.clone(), v.unwrap_or_else(|| s.clone()));
    }
    d
}

fn over_list<T: Clone + Eq + std::hash::Hash>(s: &ListOp<T>, w: &ListOp<T>) -> ListOp<T> {
    // Ops using `add` or `reorder` do not combine; the stronger is kept.
    s.compose(w).unwrap_or_else(|| s.clone())
}
fn finish_list<T: Clone + Eq + std::hash::Hash>(s: &ListOp<T>) -> ListOp<T> {
    let mut v = vec![];
    s.apply(&mut v);
    ListOp::explicit(v)
}

/// Replace `%_` with the weaker expression. `None` stands for no match.
fn substitute(e: &Expr, weak: &Option<Expr>) -> Option<Expr> {
    let all = |e: &Option<Expr>| matches!(e, Some(Expr::Pattern(p)) if p == "//");
    match e {
        Expr::Ref { path, name } if path.is_empty() && name == "_" => weak.clone(),
        Expr::Complement(a) => {
            let a = substitute(a, weak);
            match a {
                None => Some(Expr::Pattern("//".into())),
                Some(Expr::Complement(x)) => Some(*x),
                a if all(&a) => None,
                Some(a) => Some(Expr::Complement(Box::new(a))),
            }
        }
        Expr::Binary(op, a, b) => {
            let (a, b) = (substitute(a, weak), substitute(b, weak));
            let union = matches!(op, ' ' | '+');
            match (a, b) {
                (None, b) if union => b,
                (a, None) if union || *op == '-' => a,
                (None, _) | (_, None) => None,
                (a, b) if union && (all(&a) || all(&b)) => Some(Expr::Pattern("//".into())),
                (a, b) if *op == '&' && all(&a) => b,
                (a, b) if *op == '&' && all(&b) => a,
                (_, b) if *op == '-' && all(&b) => None,
                (a, Some(b)) if *op == '-' && all(&a) => Some(Expr::Complement(Box::new(b))),
                (Some(a), Some(b)) => Some(Expr::Binary(*op, Box::new(a), Box::new(b))),
            }
        }
        e => Some(e.clone()),
    }
}
fn over_expr(s: &str, w: Option<&str>) -> Option<String> {
    let strong = Expr::parse(s)?;
    let weak = w.and_then(Expr::parse).flatten();
    Some(strong.and_then(|s| substitute(&s, &weak)).map(|e| e.text()).unwrap_or_default())
}

impl TimeSamples {
    /// Combine samples with weaker ones, each holding its value until the
    /// next. Weaker times count only where the stronger value can combine.
    pub fn over(&self, weak: &TimeSamples) -> TimeSamples {
        let (s, w) = (&self.0, &weak.0);
        if w.is_empty() || s.is_empty() {
            return if s.is_empty() { weak.clone() } else { self.clone() };
        }
        let eq = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let held = |v: &[(f64, Value)], i: usize, t: f64| -> Value {
            let i = if i == v.len() || (i > 0 && !eq(v[i].0, t)) { i - 1 } else { i };
            v[i].1.clone()
        };
        let mut out = vec![];
        let (mut i, mut j) = (0, 0);
        while i < s.len() || j < w.len() {
            let ts = s.get(i).map_or(f64::INFINITY, |x| x.0);
            let tw = w.get(j).map_or(f64::INFINITY, |x| x.0);
            if ts <= tw {
                out.push((ts, s[i].1.over(&held(w, j, ts)).unwrap_or_else(|| s[i].1.clone())));
            } else if let Some(v) = held(s, i, tw).over(&w[j].1) {
                out.push((tw, v));
            }
            let same = i < s.len() && j < w.len() && eq(ts, tw);
            let step_strong = j == w.len() || (i < s.len() && ts < tw);
            if same || step_strong {
                i += 1;
            }
            if same || !step_strong {
                j += 1;
            }
        }
        TimeSamples(out)
    }
}

macro_rules! list_ops {
    ($s:expr, $w:expr, $($v:ident)*) => {
        match ($s, $w) {
            $((Value::$v(a), Value::$v(b)) => return Some(Value::$v(over_list(a, b))),)*
            _ => {}
        }
    };
}
macro_rules! finish_ops {
    ($s:expr, $($v:ident)*) => {
        match $s {
            $(Value::$v(a) => return Some(Value::$v(finish_list(a))),)*
            _ => {}
        }
    };
}

impl Value {
    /// Whether a weaker opinion can still affect this one.
    pub fn can_compose(&self) -> bool {
        matches!(
            self,
            Value::Dictionary(_)
                | Value::TokenListOp(_)
                | Value::StringListOp(_)
                | Value::PathListOp(_)
                | Value::ReferenceListOp(_)
                | Value::PayloadListOp(_)
                | Value::IntListOp(_)
                | Value::Int64ListOp(_)
                | Value::UIntListOp(_)
                | Value::UInt64ListOp(_)
                | Value::PathExpression(_)
                | Value::ArrayEdit(_)
                | Value::TimeSamples(_)
        )
    }

    /// Combine with a weaker opinion. `None` means this one stands alone.
    pub fn over(&self, weak: &Value) -> Option<Value> {
        list_ops!(self, weak, TokenListOp StringListOp PathListOp ReferenceListOp PayloadListOp
            IntListOp Int64ListOp UIntListOp UInt64ListOp);
        match (self, weak) {
            (Value::Dictionary(a), Value::Dictionary(b)) => Some(Value::Dictionary(over_dict(a, b))),
            (Value::PathExpression(a), Value::PathExpression(b)) => {
                over_expr(&a.0, Some(&b.0)).map(|s| Value::PathExpression(PathExpression(s)))
            }
            (Value::ArrayEdit(a), Value::ArrayEdit(b)) => a.compose(b).map(|e| Value::ArrayEdit(Arc::new(e))),
            (Value::ArrayEdit(a), b) if b.is_array() => a.apply(b),
            (Value::TimeSamples(a), Value::TimeSamples(b)) => Some(Value::TimeSamples(Arc::new(a.over(b)))),
            _ => None,
        }
    }

    /// Settle a value that nothing weaker remains to combine with.
    pub fn finish(self) -> Value {
        let r = (|| {
            finish_ops!(&self, TokenListOp StringListOp PathListOp ReferenceListOp PayloadListOp
                IntListOp Int64ListOp UIntListOp UInt64ListOp);
            match &self {
                Value::Dictionary(d) => {
                    Some(Value::Dictionary(d.iter().map(|(k, v)| (k.clone(), v.clone().finish())).collect()))
                }
                Value::PathExpression(e) => {
                    over_expr(&e.0, None).map(|s| Value::PathExpression(PathExpression(s)))
                }
                Value::ArrayEdit(a) => a.apply(&Value::empty_array(a.literals.kind())?),
                Value::TimeSamples(t) => {
                    let v = t.0.iter().map(|(t, v)| (*t, v.clone().finish())).collect();
                    Some(Value::TimeSamples(Arc::new(TimeSamples(v))))
                }
                _ => None,
            }
        })();
        r.unwrap_or(self)
    }

    /// Rewrite the time codes, durations, asset paths and path expressions in
    /// this value, including those within arrays, dictionaries and samples.
    pub fn transform(&self, x: &dyn Transform) -> Option<Value> {
        use crate::{AssetPath, Duration, TimeCode};
        fn each<T: Clone>(v: &[T], f: impl Fn(&T) -> T) -> Arc<Vec<T>> {
            Arc::new(v.iter().map(f).collect())
        }
        let offset = x.offset();
        let time = |t: &TimeCode| TimeCode(offset.apply(t.0));
        let duration = |d: &Duration| Duration(d.0 * offset.scale);
        let asset = |a: &AssetPath| x.asset(a);
        let expr = |e: &PathExpression| x.expression(e);
        let moves = !offset.is_identity();
        Some(match self {
            Value::TimeCode(t) if moves => Value::TimeCode(time(t)),
            Value::TimeCodeArray(v) if moves => Value::TimeCodeArray(each(v, time)),
            Value::Duration(d) if moves => Value::Duration(duration(d)),
            Value::DurationArray(v) if moves => Value::DurationArray(each(v, duration)),
            Value::Asset(a) => Value::Asset(asset(a)),
            Value::AssetArray(v) => Value::AssetArray(each(v, asset)),
            Value::PathExpression(e) => Value::PathExpression(expr(e)),
            Value::PathExpressionArray(v) => Value::PathExpressionArray(each(v, expr)),
            Value::ArrayEdit(a) => {
                let literals = a.literals.transform(x)?;
                Value::ArrayEdit(Arc::new(crate::ArrayEdit { literals, edits: a.edits.clone() }))
            }
            Value::Dictionary(d) => Value::Dictionary(
                d.iter().map(|(k, v)| (k.clone(), v.transform(x).unwrap_or_else(|| v.clone()))).collect(),
            ),
            Value::TimeSamples(t) => {
                let mut out = TimeSamples::default();
                for (t, v) in &t.0 {
                    out.insert(offset.apply(*t), v.transform(x).unwrap_or_else(|| v.clone()));
                }
                Value::TimeSamples(Arc::new(out))
            }
            Value::Spline(s) if moves => Value::Spline(Arc::new(s.retime(&offset))),
            _ => return None,
        })
    }
}

/// How values change on the way from a layer to a stage.
pub trait Transform {
    fn offset(&self) -> crate::LayerOffset;
    fn asset(&self, a: &crate::AssetPath) -> crate::AssetPath;
    fn expression(&self, e: &PathExpression) -> PathExpression;
}
