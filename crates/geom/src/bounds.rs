//! Extents and bounding boxes.

use crate::Geometry;
use oxusd_gf::{BBox3d, Mat4d, Range3d};
use oxusd_sdf::Value;
use oxusd_stage::{Prim, Time};
use std::collections::{BTreeMap, HashSet};

/// Bounds in a prim's own space, by purpose.
pub(crate) type Entry = BTreeMap<String, BBox3d>;

fn is_component(prim: &Prim) -> bool {
    matches!(prim.kind().as_deref(), Some("component" | "subcomponent"))
}
fn is_drawn(p: &Prim) -> bool {
    p.is_active() && p.is_defined() && !p.is_abstract()
}
/// Extents are stored in single precision.
fn single(p: [f64; 3]) -> [f64; 3] {
    p.map(|x| x as f32 as f64)
}
fn symmetric(half: [f64; 3]) -> Range3d {
    let h = single(half);
    Range3d::new(h.map(|x| -x), h)
}

impl Geometry {
    fn number(&self, prim: &Prim, name: &str) -> Option<f64> {
        prim.get(name, self.time)?.as_f64()
    }
    fn points(&self, prim: &Prim) -> Option<Range3d> {
        let mut r = Range3d::default();
        prim.get("points", self.time)?.as_vec3_array()?.into_iter().for_each(|p| r.extend(p));
        Some(r)
    }

    /// The box around a boundable prim's geometry in its own space: the
    /// authored extent if there is one, or else computed from the shape.
    pub fn extent(&self, prim: &Prim) -> Option<Range3d> {
        let a = prim.attribute("extent").filter(|a| a.has_authored_value());
        if let Some([lo, hi]) = a.and_then(|a| a.get(self.time)?.as_vec3_array()).as_deref() {
            return Some(Range3d::new(*lo, *hi));
        }
        self.computed_extent(prim)
    }

    /// The extent worked out from the shape, whatever is authored.
    pub fn computed_extent(&self, prim: &Prim) -> Option<Range3d> {
        let n = |name| self.number(prim, name);
        // Place a radius and a length along the prim's axis.
        let along = |r: f64, length: f64| -> Option<[f64; 3]> {
            let axis = prim.get("axis", self.time)?;
            let i = ["X", "Y", "Z"].iter().position(|a| Some(*a) == axis.as_str())?;
            let mut v = [r; 3];
            v[i] = length;
            Some(v)
        };
        Some(match prim.type_name().as_str() {
            "Cube" => symmetric([n("size")? * 0.5; 3]),
            "Sphere" => symmetric([n("radius")?; 3]),
            "Cone" | "Cylinder" => symmetric(along(n("radius")?, n("height")? * 0.5)?),
            "Capsule" => symmetric(along(n("radius")?, n("height")? * 0.5 + n("radius")?)?),
            "Cylinder_1" => symmetric(along(n("radiusTop")?.max(n("radiusBottom")?), n("height")? * 0.5)?),
            "Capsule_1" => {
                let (h, top, bottom) = (n("height")?, n("radiusTop")?, n("radiusBottom")?);
                if h < 0.0 || top < 0.0 || bottom < 0.0 {
                    return None;
                }
                let slope = if h > 0.0 { (bottom - top) / h } else { 0.0 };
                let secant = (slope * slope + 1.0).sqrt();
                let r = top.max(bottom) * secant;
                let hi = h * 0.5 - slope * top + top * secant;
                let lo = -h * 0.5 - slope * bottom - bottom * secant;
                Range3d::new(single(along(-r, lo)?), single(along(r, hi)?))
            }
            "Plane" => {
                let (w, l) = (n("width")? * 0.5, n("length")? * 0.5);
                symmetric(match prim.get("axis", Time::Default)?.as_str()? {
                    "X" => [0.0, l, w],
                    "Y" => [w, 0.0, l],
                    _ => [w, l, 0.0],
                })
            }
            "RectLight" | "PortalLight" => symmetric([n("inputs:width")? * 0.5, n("inputs:height")? * 0.5, 0.0]),
            "DiskLight" => symmetric([n("inputs:radius")?, n("inputs:radius")?, 0.0]),
            "SphereLight" => symmetric([n("inputs:radius")?; 3]),
            "CylinderLight" => {
                symmetric([n("inputs:length")? * 0.5, n("inputs:radius")?, n("inputs:radius")?])
            }
            "PointInstancer" => self.instancer_extent(prim)?,
            "Points" => {
                let points = prim.get("points", self.time)?.as_vec3_array()?;
                let Some(widths) = prim.get("widths", self.time) else { return self.points(prim) };
                let widths = widths.slice::<f32>()?;
                if points.len() != widths.len() {
                    return None;
                }
                let mut r = Range3d::default();
                for (p, w) in points.iter().zip(widths) {
                    let h = *w as f64 * 0.5;
                    r.extend(single(p.map(|x| x + h)));
                    r.extend(single(p.map(|x| x - h)));
                }
                r
            }
            _ if prim.is_a("Curves") => {
                let widths = prim.get("widths", self.time);
                let widest = widths.as_ref().and_then(|w| w.slice::<f32>()).unwrap_or(&[]);
                let h = widest.iter().copied().reduce(f32::max).unwrap_or(0.0) as f64 * 0.5;
                let r = self.points(prim)?;
                Range3d::new(single(r.min.map(|x| x - h)), single(r.max.map(|x| x + h)))
            }
            _ if prim.is_a("PointBased") => self.points(prim)?,
            _ => return None,
        })
    }

    /// Where each instance of a point instancer goes, with the index of the
    /// prototype it shows. Hidden and deactivated instances are left out.
    /// Velocities are not used to refine positions between samples.
    pub fn instance_transforms(&self, prim: &Prim) -> Option<Vec<(usize, Mat4d)>> {
        let indices = prim.get("protoIndices", self.time)?;
        let indices = indices.slice::<i32>()?;
        let positions = prim.get("positions", self.time)?.as_vec3_array()?;
        if positions.len() != indices.len() {
            return None;
        }
        let vectors = |name: &str| {
            prim.get(name, self.time).and_then(|v| v.as_vec3_array()).filter(|v| v.len() == indices.len())
        };
        let scales = vectors("scales");
        let turns = ["orientationsf", "orientations"].iter().find_map(|n| {
            let v = prim.get(n, self.time)?;
            (v.len() == Some(indices.len())).then_some(v)
        });
        let ids = prim.get("ids", self.time);
        let ids = ids.as_ref().and_then(|v| v.slice::<i64>()).filter(|v| v.len() == indices.len());
        let mut hidden: HashSet<i64> = HashSet::new();
        if let Some(v) = prim.get("invisibleIds", self.time) {
            hidden.extend(v.slice::<i64>().unwrap_or(&[]));
        }
        if let Some(Value::Int64ListOp(op)) = prim.metadata("inactiveIds") {
            hidden.extend(&op.explicit);
        }
        let prototypes: Vec<Option<Mat4d>> = prim
            .relationship("prototypes")?
            .targets()
            .iter()
            .map(|p| prim.stage().prim(p).map(|p| self.local_transform(&p).0))
            .collect();
        let mut out = vec![];
        for (i, &k) in indices.iter().enumerate() {
            let own = (*prototypes.get(k as usize)?)?;
            if hidden.contains(&ids.map_or(i as i64, |v| v[i])) {
                continue;
            }
            let mut m = own;
            if let Some(s) = &scales {
                m = m * Mat4d::scale(s[i]);
            }
            if let Some(q) = turns.as_ref().and_then(|v| v.element(i)?.as_quat()) {
                m = m * Mat4d::rotation(q.normalized());
            }
            out.push((k as usize, m * Mat4d::translation(positions[i])));
        }
        Some(out)
    }
    fn instancer_extent(&self, prim: &Prim) -> Option<Range3d> {
        let boxes: Vec<BBox3d> = prim
            .relationship("prototypes")?
            .targets()
            .iter()
            .filter_map(|p| prim.stage().prim(p))
            .map(|p| self.combined(&p, &["default", "proxy", "render"]))
            .collect();
        let mut r = Range3d::default();
        for (k, m) in self.instance_transforms(prim)? {
            let b = boxes.get(k)?;
            r.union(&BBox3d { range: b.range, matrix: b.matrix * m }.aligned_range());
        }
        Some(Range3d::new(single(r.min), single(r.max)))
    }

    fn combined(&self, prim: &Prim, purposes: &[&str]) -> BBox3d {
        let entry = self.resolve(prim, None, None);
        purposes.iter().filter_map(|p| entry.get(*p)).fold(BBox3d::default(), |a, b| a.combine(b))
    }

    /// The box around a prim and its descendants in world space, counting
    /// geometry of the given purposes.
    pub fn world_bound(&self, prim: &Prim, purposes: &[&str]) -> BBox3d {
        let b = self.combined(prim, purposes);
        BBox3d { range: b.range, matrix: b.matrix * self.world_transform(prim) }
    }

    /// `component` is the inverse world transform of the nearest component
    /// above. Boxes merge in its space, which tends to fit models tightly.
    ///
    /// Instances share the boxes of their prototype's prims. `inherited` is
    /// the purpose that an instance passes on to those.
    fn resolve(&self, prim: &Prim, component: Option<Mat4d>, inherited: Option<&str>) -> Entry {
        let key = (prim.path().clone(), inherited.map(String::from));
        if let Some(e) = self.bounds.borrow().get(&key) {
            return e.clone();
        }
        let inverse = |p: &Prim| self.world_transform(p).inverse().unwrap_or_default();
        let purpose = || self.authored_purpose(prim).or(inherited.map(String::from));
        let mut out = Entry::new();
        if prim.is_a("Boundable") {
            if let Some(range) = self.extent(prim) {
                let purpose = purpose().unwrap_or_else(|| self.purpose(prim));
                out.insert(purpose, BBox3d { range, matrix: Mat4d::IDENTITY });
            }
        } else {
            let component = if is_component(prim) {
                inverse(prim)
            } else {
                component.unwrap_or_else(|| {
                    let mut p = prim.parent();
                    while let Some(x) = p.clone().filter(|x| !is_component(x)) {
                        p = x.parent();
                    }
                    p.map_or(Mat4d::IDENTITY, |p| inverse(&p))
                })
            };
            let to_component = self.world_transform(prim) * component;
            let shared = prim.prototype();
            let passed = if shared.is_some() { purpose() } else { inherited.map(String::from) };
            let mut merged: BTreeMap<String, Range3d> = BTreeMap::new();
            for c in shared.as_ref().unwrap_or(prim).all_children() {
                // Untyped prims pass through; other non-geometry does not.
                let counts = !c.is_a("Typed") || (c.is_a("Imageable") && !self.is_hidden(&c));
                if !is_drawn(&c) || !counts {
                    continue;
                }
                let within = if shared.is_some() { Mat4d::IDENTITY } else { component };
                let child = self.resolve(&c, Some(within), passed.as_deref());
                if child.is_empty() {
                    continue;
                }
                let to = if shared.is_some() {
                    self.local_transform(&c).0 * to_component
                } else {
                    self.world_transform(&c) * component
                };
                for (purpose, b) in child {
                    let b = BBox3d { range: b.range, matrix: b.matrix * to };
                    merged.entry(purpose).or_default().union(&b.aligned_range());
                }
            }
            if !merged.is_empty() {
                let back = to_component.inverse().unwrap_or_default();
                out.extend(merged.into_iter().map(|(k, range)| (k, BBox3d { range, matrix: back })));
            }
        }
        self.bounds.borrow_mut().insert(key, out.clone());
        out
    }
}
