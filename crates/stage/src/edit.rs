//! Editing a stage's root layer.

use crate::schema::registry;
use crate::Stage;
use oxusd_sdf::keys::*;
use oxusd_sdf::schema::find_type;
use oxusd_sdf::{parse_value, LayerData, LayerOffset, ListOp, Path, Reference, Specifier, TimeSamples, Token, Value, Variability};
use std::sync::Arc;

/// Changes to a root layer, made through [`Stage::edit`].
pub struct Editor<'a> {
    stage: &'a Stage,
    /// The layer being edited, for changes there is no shorthand for.
    pub data: LayerData,
}

type Done = Result<(), String>;

impl Stage {
    /// Change the root layer and compose the stage again. Nothing is changed
    /// if the function returns an error.
    ///
    /// ```
    /// use oxusd_sdf::Path;
    /// use oxusd_stage::Stage;
    ///
    /// let mut stage = Stage::in_memory();
    /// stage.edit(|e| {
    ///     e.define("/World", "Xform")?;
    ///     e.define("/World/Ball", "Sphere")?;
    ///     e.set("/World/Ball.radius", 2.0)
    /// })?;
    /// let ball = stage.prim(&Path::new("/World/Ball")).unwrap();
    /// assert_eq!(ball.get("radius", 0.0).unwrap().as_f64(), Some(2.0));
    /// # Ok::<(), String>(())
    /// ```
    pub fn edit<R>(&mut self, f: impl FnOnce(&mut Editor) -> Result<R, String>) -> Result<R, String> {
        let mut e = Editor { stage: self, data: (*self.root_layer().data()).clone() };
        let r = f(&mut e)?;
        let data = e.data;
        self.root_layer().edit(|d| *d = data);
        self.refresh();
        Ok(r)
    }
}

fn path(p: &str) -> Result<Path, String> {
    Path::parse(p).filter(Path::is_absolute).ok_or(format!("{p} is not an absolute path"))
}

impl Editor<'_> {
    /// Define a prim of a type, which may be empty. Ancestors that do not
    /// exist yet are defined too, without a type.
    pub fn define(&mut self, prim: &str, type_name: &str) -> Done {
        let p = path(prim)?;
        let new: Vec<Path> = p
            .ancestors()
            .filter(|a| a.is_prim() && !self.data.has_spec(a) && self.stage.prim(a).is_none())
            .cloned()
            .collect();
        if !p.is_prim() || !self.data.create_prim(&p) {
            return Err(format!("{prim} cannot hold a prim"));
        }
        for a in new.iter().chain([&p]) {
            self.data.set(a, SPECIFIER, Value::Specifier(Specifier::Def));
        }
        if !type_name.is_empty() {
            self.data.set(&p, TYPE_NAME, Token::new(type_name));
        }
        Ok(())
    }

    /// Declare an attribute that no schema provides.
    pub fn create(&mut self, attribute: &str, type_name: &str) -> Done {
        find_type(type_name).ok_or(format!("unknown type {type_name}"))?;
        let p = path(attribute)?;
        if !self.data.create_attribute(&p, type_name, Variability::Varying, false) {
            return Err(format!("{attribute} cannot hold an attribute"));
        }
        self.data.set(&p, TYPE_NAME, Token::new(type_name));
        Ok(())
    }

    /// Make sure there is an attribute spec, taking its type from the stage
    /// or the prim's schema, and convert a value to that type.
    fn prepare(&mut self, p: &Path, v: Value) -> Result<Value, String> {
        let name = p.name();
        let prim = p.prim_or_variant_path();
        if self.data.get::<Token>(p, TYPE_NAME).is_none() {
            let known = self.stage.prim(&p.prim_path()).and_then(|x| x.attribute(name));
            let known = known.map(|a| (a.type_name(), a.variability(), a.is_custom()));
            let from_schema = || {
                let ty = self.data.get::<Token>(&prim, TYPE_NAME)?;
                let mut apis = vec![];
                if let Some(Value::TokenListOp(op)) = self.data.field(&prim, API_SCHEMAS) {
                    op.apply(&mut apis);
                }
                let spec = registry().definition(ty, &apis).property(name)?.clone();
                let variability = match spec.get(VARIABILITY) {
                    Some(Value::Variability(v)) => *v,
                    _ => Variability::Varying,
                };
                Some((spec.get(TYPE_NAME)?.as_str()?.to_string(), variability, false))
            };
            let (ty, variability, custom) =
                known.or_else(from_schema).ok_or(format!("{p} is not a known attribute; create it with a type first"))?;
            if !self.data.create_attribute(p, &ty, variability, custom) {
                return Err(format!("{p} cannot hold an attribute"));
            }
        }
        let ty = self.data.get::<Token>(p, TYPE_NAME).cloned().unwrap_or_default();
        let want = find_type(&ty).ok_or(format!("{p} has unknown type {ty}"))?;
        if v.kind() == want.kind && v.is_array() == want.array {
            return Ok(v);
        }
        parse_value(&ty, &v.to_text()).map_err(|_| format!("{p}: {} is not a {ty}", v.to_text()))
    }

    /// Set an attribute's value at all times that have no sample.
    pub fn set(&mut self, attribute: &str, v: impl Into<Value>) -> Done {
        let p = path(attribute)?;
        let v = self.prepare(&p, v.into())?;
        self.data.set(&p, DEFAULT, v);
        Ok(())
    }

    /// Set an attribute's value at one time.
    pub fn set_at(&mut self, attribute: &str, time: f64, v: impl Into<Value>) -> Done {
        let p = path(attribute)?;
        let v = self.prepare(&p, v.into())?;
        let mut samples = match self.data.field(&p, TIME_SAMPLES) {
            Some(Value::TimeSamples(s)) => (**s).clone(),
            _ => TimeSamples::default(),
        };
        samples.insert(time, v);
        self.data.set(&p, TIME_SAMPLES, Value::TimeSamples(Arc::new(samples)));
        Ok(())
    }

    /// Add a reference in front of any others. An empty `target` means the
    /// file's default prim, and an empty `file` this same layer.
    pub fn reference(&mut self, prim: &str, file: &str, target: &str) -> Done {
        let p = path(prim)?;
        if !p.is_prim_or_variant() || !self.data.create_prim(&p) {
            return Err(format!("{prim} cannot hold a prim"));
        }
        let target = if target.is_empty() { Path::EMPTY } else { path(target)? };
        let r = Reference { asset: file.into(), prim_path: target, offset: LayerOffset::default(), custom_data: Default::default() };
        let mut op = match self.data.field(&p, REFERENCES) {
            Some(Value::ReferenceListOp(op)) => op.clone(),
            _ => ListOp::default(),
        };
        let list = if op.is_explicit { &mut op.explicit } else { &mut op.prepended };
        list.retain(|x| *x != r);
        list.insert(0, r);
        self.data.set(&p, REFERENCES, Value::ReferenceListOp(op));
        Ok(())
    }

    /// Choose a variant.
    pub fn select(&mut self, prim: &str, set: &str, variant: &str) -> Done {
        let p = path(prim)?;
        if !self.data.create_prim(&p) {
            return Err(format!("{prim} cannot hold a prim"));
        }
        let mut m = match self.data.field(&p, VARIANT_SELECTION) {
            Some(Value::VariantSelections(m)) => m.clone(),
            _ => Default::default(),
        };
        m.insert(set.into(), variant.into());
        self.data.set(&p, VARIANT_SELECTION, Value::VariantSelections(m));
        Ok(())
    }

    /// Set a field on the layer itself, such as `defaultPrim` or `upAxis`.
    pub fn set_metadata(&mut self, field: &str, v: impl Into<Value>) {
        self.data.set_root(field, v);
    }
}
