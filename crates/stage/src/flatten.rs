//! Writing a composed stage out as a single layer.

use crate::resolve::Source;
use crate::{map_longest, Prim, Property, Stage};
use oxusd_sdf::keys::*;
use oxusd_sdf::schema::{find_type, is_structural, metadata_type};
use oxusd_sdf::{Layer, LayerData, ListOp, Path, Reference, SpecType, Specifier, Token, Value};
use std::sync::Arc;

impl Stage {
    /// Bake composition into one layer with no references or other arcs.
    /// Instances stay instances of prims that hold the shared contents.
    pub fn flatten(&self) -> Arc<Layer> {
        let layer = Layer::anonymous("flattened.usda");
        let mut names: Vec<(Path, Path)> = vec![];
        let mut next = 1;
        for p in self.prototypes() {
            let to = loop {
                let to = Path::root().child(format!("Flattened_Prototype_{next}"));
                next += 1;
                if self.prim(&to).is_none() {
                    break to;
                }
            };
            names.push((p.path().clone(), to));
        }
        layer.edit(|out| {
            for p in self.prototypes() {
                for c in p.descendants() {
                    copy_prim(self, &c, out, &map_longest(&names, c.path()), &names);
                }
            }
            for p in self.root_prim().descendants() {
                copy_prim(self, &p, out, p.path(), &names);
            }
        });
        layer
    }
}

fn copy_prim(stage: &Stage, prim: &Prim, out: &mut LayerData, path: &Path, names: &[(Path, Path)]) {
    if !prim.is_active() {
        return;
    }
    if !path.is_root() {
        out.create_prim(path);
        out.set(path, SPECIFIER, Value::Specifier(Specifier::Over));
    }
    if let Some(p) = prim.prototype() {
        let r = Reference { prim_path: map_longest(names, p.path()), ..Default::default() };
        out.set(path, REFERENCES, Value::ReferenceListOp(ListOp::appended(vec![r])));
    }
    let ty = if path.is_root() { SpecType::PseudoRoot } else { SpecType::Prim };
    copy_metadata(ty, stage.all_metadata(prim, None, false, true), out, path);
    for p in prim.authored_properties() {
        if p.is_authored() || p.has_authored_value() {
            copy_property(stage, &p, out, &path.property(p.name().clone()), names);
        }
    }
}

/// As in the reference implementation, fields that the schema does not know
/// for this kind of object do not survive flattening.
fn copy_metadata(ty: SpecType, fields: Vec<(Token, Value)>, out: &mut LayerData, path: &Path) {
    for (k, v) in fields {
        if metadata_type(ty, &k).is_some() || is_structural(ty, &k) {
            out.set(path, k, v);
        }
    }
}

fn copy_property(stage: &Stage, prop: &Property, out: &mut LayerData, path: &Path, names: &[(Path, Path)]) {
    let mut paths = prop.targets();
    paths.iter_mut().for_each(|p| *p = map_longest(names, p));
    // Targets inside a prototype have no counterpart once flattened.
    paths.retain(|p| !p.ancestors().any(|a| a.is_root_prim() && a.name().starts_with("__Prototype_")));
    let ty = prop.type_name();
    if prop.is_attribute() {
        // Values of unknown types cannot be combined, so they are left out.
        if find_type(&ty).is_none() {
            return;
        }
        out.create_attribute(path, &ty, prop.variability(), false);
    } else {
        out.create_relationship(path, false);
    }
    let ty = if prop.is_attribute() { SpecType::Attribute } else { SpecType::Relationship };
    copy_metadata(ty, stage.all_metadata(prop.prim(), Some(prop), false, true), out, path);
    let list = if prop.is_attribute() { CONNECTION_PATHS } else { TARGET_PATHS };
    if prop.is_attribute() {
        let (source, over_animation) = stage.source(prop);
        if source == Source::Spline {
            if let Some(s) = stage.spline(prop) {
                out.set(path, SPLINE, s);
            }
        } else if over_animation || matches!(source, Source::Samples | Source::Clips) {
            let s = stage.sample_map(prop, true);
            if !s.0.is_empty() {
                out.set(path, TIME_SAMPLES, Value::TimeSamples(Arc::new(s)));
            }
        }
        let index = prop.prim().index();
        let authored = index.property_sites(prop.name(), &mut vec![]).iter().any(|&(i, k)| {
            let n = &index.nodes()[i];
            n.stack().layers[k].data.field(&n.path().property(prop.name().clone()), DEFAULT).is_some()
        });
        if authored {
            let map = stage.prototype_map(prop.prim());
            let v = stage.default_value(prop, &map, true, None).unwrap_or(Value::Block);
            out.set(path, DEFAULT, v);
        }
    }
    if !paths.is_empty() {
        out.set(path, Token::new(list), Value::PathListOp(ListOp::explicit(paths)));
    }
}
