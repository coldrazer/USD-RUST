use crate::types::*;
use crate::value::{Dict, Elem, Value};
use crate::{ListOp, Path, Token};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// Field names with structural meaning.
pub mod keys {
    pub const PRIM_CHILDREN: &str = "primChildren";
    pub const PROPERTIES: &str = "properties";
    pub const VARIANT_SET_CHILDREN: &str = "variantSetChildren";
    pub const VARIANT_CHILDREN: &str = "variantChildren";
    pub const CONNECTION_CHILDREN: &str = "connectionChildren";
    pub const TARGET_CHILDREN: &str = "targetChildren";
    pub const SPECIFIER: &str = "specifier";
    pub const TYPE_NAME: &str = "typeName";
    pub const DEFAULT: &str = "default";
    pub const TIME_SAMPLES: &str = "timeSamples";
    pub const SPLINE: &str = "spline";
    pub const CUSTOM: &str = "custom";
    pub const VARIABILITY: &str = "variability";
    pub const COMMENT: &str = "comment";
    pub const DOCUMENTATION: &str = "documentation";
    pub const REFERENCES: &str = "references";
    pub const PAYLOAD: &str = "payload";
    pub const INHERITS: &str = "inheritPaths";
    pub const SPECIALIZES: &str = "specializes";
    pub const VARIANT_SELECTION: &str = "variantSelection";
    pub const VARIANT_SET_NAMES: &str = "variantSetNames";
    pub const PRIM_ORDER: &str = "primOrder";
    pub const PROPERTY_ORDER: &str = "propertyOrder";
    pub const CONNECTION_PATHS: &str = "connectionPaths";
    pub const TARGET_PATHS: &str = "targetPaths";
    pub const SUBLAYERS: &str = "subLayers";
    pub const SUBLAYER_OFFSETS: &str = "subLayerOffsets";
    pub const RELOCATES: &str = "layerRelocates";
    pub const PERMISSION: &str = "permission";
    pub const API_SCHEMAS: &str = "apiSchemas";
}
use keys::*;

/// One object in a layer: a type plus its authored fields.
#[derive(Clone, PartialEq, Debug)]
pub struct Spec {
    pub ty: SpecType,
    pub fields: Vec<(Token, Value)>,
}

impl Spec {
    pub fn new(ty: SpecType) -> Self {
        Spec { ty, fields: vec![] }
    }
    pub fn get(&self, field: &str) -> Option<&Value> {
        self.fields.iter().find(|(k, _)| k == field).map(|(_, v)| v)
    }
    pub fn set(&mut self, field: impl Into<Token>, v: impl Into<Value>) {
        let (field, v) = (field.into(), v.into());
        match self.fields.iter_mut().find(|(k, _)| *k == field) {
            Some((_, x)) => *x = v,
            None => self.fields.push((field, v)),
        }
    }
    pub fn remove(&mut self, field: &str) -> Option<Value> {
        let i = self.fields.iter().position(|(k, _)| k == field)?;
        Some(self.fields.remove(i).1)
    }
}

/// The contents of a layer: specs keyed by path.
#[derive(Clone, PartialEq, Debug)]
pub struct LayerData {
    pub specs: HashMap<Path, Spec>,
}

impl Default for LayerData {
    fn default() -> Self {
        LayerData { specs: HashMap::from([(Path::root(), Spec::new(SpecType::PseudoRoot))]) }
    }
}

impl LayerData {
    pub fn spec(&self, p: &Path) -> Option<&Spec> {
        self.specs.get(p)
    }
    pub fn has_spec(&self, p: &Path) -> bool {
        self.specs.contains_key(p)
    }
    pub fn field(&self, p: &Path, f: &str) -> Option<&Value> {
        self.specs.get(p)?.get(f)
    }
    pub fn get<T: Elem>(&self, p: &Path, f: &str) -> Option<&T> {
        T::from_value(self.field(p, f)?)
    }
    /// Set a field on an existing spec.
    pub fn set(&mut self, p: &Path, f: impl Into<Token>, v: impl Into<Value>) -> bool {
        match self.specs.get_mut(p) {
            Some(s) => {
                s.set(f, v);
                true
            }
            None => false,
        }
    }
    /// Set a field on the layer itself.
    pub fn set_root(&mut self, f: impl Into<Token>, v: impl Into<Value>) {
        self.set(&Path::root(), f, v);
    }
    pub fn tokens(&self, p: &Path, f: &str) -> &[Token] {
        match self.field(p, f) {
            Some(Value::TokenVector(v)) => v,
            Some(Value::TokenArray(v)) => v,
            _ => &[],
        }
    }
    pub fn prim_children(&self, p: &Path) -> &[Token] {
        self.tokens(p, PRIM_CHILDREN)
    }
    pub fn property_children(&self, p: &Path) -> &[Token] {
        self.tokens(p, PROPERTIES)
    }
    pub fn specifier(&self, p: &Path) -> Option<Specifier> {
        match self.field(p, SPECIFIER) {
            Some(Value::Specifier(s)) => Some(*s),
            _ => None,
        }
    }
    pub fn sublayers(&self) -> Vec<(String, LayerOffset)> {
        let root = Path::root();
        let Some(Value::StringVector(v)) = self.field(&root, SUBLAYERS) else { return vec![] };
        let offsets: &[LayerOffset] = match self.field(&root, SUBLAYER_OFFSETS) {
            Some(Value::LayerOffsetVector(o)) => o,
            _ => &[],
        };
        v.iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), offsets.get(i).copied().unwrap_or_default()))
            .collect()
    }
    pub fn default_prim(&self) -> Option<Path> {
        let v = self.field(&Path::root(), "defaultPrim")?.as_str()?;
        if v.is_empty() {
            return None;
        }
        // Either a root prim name or an absolute prim path.
        let p = if v.starts_with('/') { Path::parse(v)? } else {
            Path::is_valid_identifier(v).then(|| Path::root().child(v))?
        };
        p.is_prim().then_some(p)
    }

    fn add_child(&mut self, parent: &Path, list: &str, name: Token) {
        if let Some(s) = self.specs.get_mut(parent) {
            match s.fields.iter_mut().find(|(k, _)| k == list) {
                Some((_, Value::TokenVector(v))) => {
                    if !v.contains(&name) {
                        v.push(name);
                    }
                }
                _ => s.set(list, Value::TokenVector(vec![name])),
            }
        }
    }

    /// Create a prim spec, along with any missing ancestors as `over`s.
    pub fn create_prim(&mut self, p: &Path) -> bool {
        if self.has_spec(p) {
            return true;
        }
        let parent = p.parent();
        if let Some((set, sel)) = p.variant_selection() {
            if !self.create_prim(&parent) {
                return false;
            }
            let set_path = parent.variant(set, "");
            if !self.has_spec(&set_path) {
                self.specs.insert(set_path.clone(), Spec::new(SpecType::VariantSet));
                self.add_child(&parent, VARIANT_SET_CHILDREN, set.clone());
            }
            if !sel.is_empty() {
                let mut s = Spec::new(SpecType::Variant);
                s.set(SPECIFIER, Value::Specifier(Specifier::Over));
                self.specs.insert(p.clone(), s);
                self.add_child(&set_path, VARIANT_CHILDREN, sel.clone());
            }
            return true;
        }
        if !p.is_prim() || !p.is_absolute() || (!parent.is_root() && !self.create_prim(&parent)) {
            return false;
        }
        let mut s = Spec::new(SpecType::Prim);
        s.set(SPECIFIER, Value::Specifier(Specifier::Over));
        self.specs.insert(p.clone(), s);
        self.add_child(&parent, PRIM_CHILDREN, p.name_token());
        true
    }

    /// Create an attribute spec, and its prim if needed.
    pub fn create_attribute(&mut self, p: &Path, type_name: &str, v: Variability, custom: bool) -> bool {
        self.create_property(p, SpecType::Attribute, |s| {
            s.set(CUSTOM, custom);
            s.set(TYPE_NAME, Token::new(type_name));
            s.set(VARIABILITY, Value::Variability(v));
        })
    }
    pub fn create_relationship(&mut self, p: &Path, custom: bool) -> bool {
        self.create_property(p, SpecType::Relationship, |s| {
            s.set(VARIABILITY, Value::Variability(Variability::Uniform));
            if custom {
                s.set(CUSTOM, true);
            }
        })
    }
    fn create_property(&mut self, p: &Path, ty: SpecType, init: impl FnOnce(&mut Spec)) -> bool {
        if let Some(s) = self.spec(p) {
            return s.ty == ty;
        }
        if !p.is_prim_property() || !self.create_prim(&p.parent()) {
            return false;
        }
        let mut s = Spec::new(ty);
        init(&mut s);
        self.specs.insert(p.clone(), s);
        self.add_child(&p.parent(), PROPERTIES, p.name_token());
        true
    }

    /// Remove a prim or property and everything below it.
    pub fn remove(&mut self, p: &Path) -> bool {
        if !self.has_spec(p) || p.is_root() {
            return false;
        }
        self.specs.retain(|k, _| !k.has_prefix(p));
        let list = if p.is_property() { PROPERTIES } else { PRIM_CHILDREN };
        let name = p.name_token();
        if let Some(s) = self.specs.get_mut(&p.parent()) {
            if let Some((_, Value::TokenVector(v))) = s.fields.iter_mut().find(|(k, _)| k == list) {
                v.retain(|n| *n != name);
            }
        }
        true
    }

    pub fn list_op<T, F>(&self, p: &Path, f: &str, pick: F) -> Option<ListOp<T>>
    where
        F: FnOnce(&Value) -> Option<&ListOp<T>>,
        T: Clone,
    {
        pick(self.field(p, f)?).cloned()
    }

    pub fn dict(&self, p: &Path, f: &str) -> Option<&Dict> {
        self.field(p, f)?.as_dict()
    }
}

static NEXT_ANONYMOUS: AtomicU64 = AtomicU64::new(1);

/// A shared, editable layer.
///
/// Readers take a snapshot with [`Layer::data`], which later edits never
/// disturb. [`Layer::edit`] swaps in a new version and bumps the revision so
/// that stages know to recompose.
pub struct Layer {
    /// Resolved location, or `anon:...`. For a layer inside a package this is
    /// `package.usdz[inner.usda]`.
    pub identifier: String,
    data: RwLock<Arc<LayerData>>,
    revision: AtomicU64,
}

impl Layer {
    pub fn new(identifier: impl Into<String>, data: LayerData) -> Arc<Layer> {
        Arc::new(Layer {
            identifier: identifier.into(),
            data: RwLock::new(Arc::new(data)),
            revision: AtomicU64::new(0),
        })
    }
    pub fn anonymous(tag: &str) -> Arc<Layer> {
        let n = NEXT_ANONYMOUS.fetch_add(1, Ordering::Relaxed);
        Layer::new(format!("anon:{n:#x}:{tag}"), LayerData::default())
    }
    pub fn is_anonymous(&self) -> bool {
        self.identifier.starts_with("anon:")
    }
    pub fn data(&self) -> Arc<LayerData> {
        self.data.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }
    pub fn edit<R>(&self, f: impl FnOnce(&mut LayerData) -> R) -> R {
        let mut g = self.data.write().unwrap_or_else(|e| e.into_inner());
        let r = f(Arc::make_mut(&mut g));
        self.revision.fetch_add(1, Ordering::Release);
        r
    }
    /// File name part of the identifier, for messages.
    pub fn display_name(&self) -> &str {
        self.identifier.rsplit('/').next().unwrap_or(&self.identifier)
    }
}
impl std::fmt::Debug for Layer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Layer({})", self.identifier)
    }
}
impl PartialEq for Layer {
    fn eq(&self, o: &Self) -> bool {
        std::ptr::eq(self, o)
    }
}
impl Eq for Layer {}
