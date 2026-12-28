//! Primvars: values that vary over a surface.

use oxusd_sdf::{Path, Value};
use oxusd_stage::{Prim, Time};

/// A primvar's value and how to spread it over geometry.
#[derive(Clone, Debug)]
pub struct Primvar {
    /// Name without the `primvars:` prefix.
    pub name: String,
    /// The prim it is authored on, which may be an ancestor.
    pub prim: Path,
    pub type_name: String,
    /// `constant`, `uniform`, `varying`, `vertex` or `faceVarying`.
    pub interpolation: String,
    /// Values per element.
    pub element_size: usize,
    pub value: Value,
    /// Picks from `value`, one entry per element.
    pub indices: Option<Vec<i32>>,
}

impl Primvar {
    /// One value per element with indices applied. `None` when an index is
    /// out of range.
    pub fn flattened(&self) -> Option<Value> {
        let Some(indices) = &self.indices else { return Some(self.value.clone()) };
        let mut out = Value::empty_array(self.value.kind())?;
        for i in indices {
            for k in 0..self.element_size {
                let at = usize::try_from(*i).ok()? * self.element_size + k;
                out.push(self.value.element(at)?);
            }
        }
        Some(out)
    }
}

fn local(prim: &Prim, time: Time) -> Vec<Primvar> {
    let mut v = vec![];
    for p in prim.properties() {
        let Some(name) = p.name().strip_prefix("primvars:") else { continue };
        if !p.is_attribute() || name.ends_with(":indices") {
            continue;
        }
        let Some(value) = p.get(time) else { continue };
        let indices = prim.get(&format!("primvars:{name}:indices"), time);
        v.push(Primvar {
            name: name.into(),
            prim: prim.path().clone(),
            type_name: p.type_name(),
            interpolation: p.metadata("interpolation").and_then(|v| v.as_str().map(String::from)).unwrap_or("constant".into()),
            element_size: p.metadata("elementSize").and_then(|v| v.as_f64()).map_or(1, |n| n.max(1.0) as usize),
            value,
            indices: indices.as_ref().and_then(|v| v.slice::<i32>()).filter(|v| !v.is_empty()).map(<[i32]>::to_vec),
        });
    }
    v
}

/// Primvars that apply to a prim: its own, and constant ones authored on its
/// ancestors.
pub fn primvars(prim: &Prim, time: impl Into<Time>) -> Vec<Primvar> {
    let time = time.into();
    let mut all = local(prim, time);
    let mut p = prim.parent();
    while let Some(x) = p.filter(|x| !x.is_root()) {
        for v in local(&x, time) {
            if v.interpolation == "constant" && !all.iter().any(|a| a.name == v.name) {
                all.push(v);
            }
        }
        p = x.parent();
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}
