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
    /// `None` when it has no value at the time asked for.
    pub value: Option<Value>,
    /// Whether indices are authored, even if not at this time.
    pub is_indexed: bool,
    /// Picks from `value`, one entry per element.
    pub indices: Option<Vec<i32>>,
}

impl Primvar {
    /// One value per element with indices applied. `None` when there is no
    /// value or an index is out of range.
    pub fn flattened(&self) -> Option<Value> {
        let value = self.value.as_ref()?;
        if !value.is_array() || !self.is_indexed {
            return Some(value.clone());
        }
        let mut out = Value::empty_array(value.kind())?;
        for i in self.indices.as_ref()? {
            for k in 0..self.element_size {
                let at = usize::try_from(*i).ok()? * self.element_size + k;
                out.push(value.element(at)?);
            }
        }
        Some(out)
    }
}

fn local(prim: &Prim, time: Time) -> Vec<Primvar> {
    let mut v = vec![];
    for p in prim.authored_properties() {
        let Some(name) = p.name().strip_prefix("primvars:") else { continue };
        if !p.is_attribute() || name.ends_with(":indices") || !p.has_authored_value() {
            continue;
        }
        let indices = prim.attribute(&format!("primvars:{name}:indices")).filter(|i| i.has_authored_value());
        let text = |f: &str| p.metadata(f).and_then(|v| v.as_str().map(String::from));
        v.push(Primvar {
            name: name.into(),
            prim: prim.path().clone(),
            type_name: p.type_name(),
            interpolation: text("interpolation").unwrap_or("constant".into()),
            element_size: p.metadata("elementSize").and_then(|v| v.as_f64()).map_or(1, |n| n.max(1.0) as usize),
            value: p.get(time),
            is_indexed: indices.is_some(),
            indices: indices.and_then(|i| i.get(time)?.slice::<i32>().map(<[i32]>::to_vec)),
        });
    }
    v
}

/// Primvars that apply to a prim: its own, and constant ones authored on its
/// ancestors. One that is not constant hides any of the same name above it.
pub fn primvars(prim: &Prim, time: impl Into<Time>) -> Vec<Primvar> {
    let time = time.into();
    let mut all: Vec<Primvar> = vec![];
    let mut next = Some(prim.clone());
    while let Some(p) = next.filter(|p| !p.is_root()) {
        for v in local(&p, time) {
            if !all.iter().any(|a| a.name == v.name) {
                all.push(v);
            }
        }
        next = p.parent();
    }
    all.retain(|v| v.interpolation == "constant" || v.prim == *prim.path());
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}
