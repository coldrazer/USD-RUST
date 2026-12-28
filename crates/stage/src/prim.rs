//! Handles to prims and properties on a stage.

use crate::schema::{registry, PrimDefinition};
use crate::{Stage, Time};
use oxusd_pcp::PrimIndex;
use oxusd_sdf::keys::*;
use oxusd_sdf::{dictionary_cmp, Dict, Path, Spec, SpecType, Specifier, Token, Value, Variability};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct Flags {
    pub active: bool,
    pub loaded: bool,
    pub model: bool,
    pub group: bool,
    pub component: bool,
    pub defined: bool,
    pub defining_specifier: bool,
    pub abstract_: bool,
    pub instance: bool,
    pub prototype: bool,
    pub in_prototype: bool,
}

pub(crate) struct PrimData {
    /// Opinions about the prim itself. Empty for the root of a prototype,
    /// whose own opinions belong to the individual instances.
    pub index: Arc<PrimIndex>,
    /// Path of the prim index that this prim was composed from.
    pub source: Path,
    pub children: Vec<Token>,
    pub type_name: Token,
    /// The type whose schema applies. It differs from the authored type when
    /// the stage names a stand-in for a type not known here.
    pub schema_type: Token,
    pub definition: Arc<PrimDefinition>,
    pub flags: Flags,
    /// For an instance, the prim that holds its children.
    pub prototype: Option<Path>,
    pub clips: Vec<Arc<crate::clips::ClipSet>>,
}

/// A prim on a stage. Prims beneath an instance are shared between all
/// instances of the same thing; a handle to one still reports the path it was
/// reached by.
#[derive(Clone)]
pub struct Prim<'s> {
    pub(crate) stage: &'s Stage,
    pub(crate) path: Path,
    pub(crate) data: &'s PrimData,
}

impl<'s> Prim<'s> {
    pub fn stage(&self) -> &'s Stage {
        self.stage
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn name(&self) -> &str {
        self.path.name()
    }
    /// The composition graph behind this prim.
    pub fn index(&self) -> &'s PrimIndex {
        &self.data.index
    }
    pub fn definition(&self) -> &'s PrimDefinition {
        &self.data.definition
    }
    /// The authored type, such as `Mesh`; empty if there is none.
    pub fn type_name(&self) -> &'s Token {
        &self.data.type_name
    }
    /// Whether the prim's type is or derives from a schema, e.g. `Gprim`.
    pub fn is_a(&self, schema: &str) -> bool {
        registry().is_a(&self.data.schema_type, schema)
    }
    /// Applied API schemas, built-in ones included.
    pub fn applied_schemas(&self) -> &'s [Token] {
        self.data.definition.applied_schemas()
    }
    pub fn has_api(&self, name: &str) -> bool {
        self.applied_schemas().iter().any(|a| a == name || crate::schema::split_api_name(a).0 == name)
    }

    pub fn is_root(&self) -> bool {
        self.path.is_root()
    }
    pub fn is_active(&self) -> bool {
        self.data.flags.active
    }
    pub fn is_loaded(&self) -> bool {
        self.data.flags.loaded
    }
    /// Whether this prim and all its ancestors are defined, not just overs.
    pub fn is_defined(&self) -> bool {
        self.data.flags.defined
    }
    pub fn has_defining_specifier(&self) -> bool {
        self.data.flags.defining_specifier
    }
    /// Whether this prim or an ancestor is a class.
    pub fn is_abstract(&self) -> bool {
        self.data.flags.abstract_
    }
    pub fn is_model(&self) -> bool {
        self.data.flags.model
    }
    pub fn is_group(&self) -> bool {
        self.data.flags.group
    }
    pub fn is_component(&self) -> bool {
        self.data.flags.component
    }
    pub fn has_payload(&self) -> bool {
        self.data.index.has_payloads
    }
    pub fn is_instance(&self) -> bool {
        self.data.flags.instance
    }
    pub fn is_prototype(&self) -> bool {
        self.data.flags.prototype
    }
    pub fn is_in_prototype(&self) -> bool {
        self.path.ancestors().any(|p| p.is_root_prim() && p.name().starts_with("__Prototype_"))
    }
    /// Whether this handle reaches into a prototype by way of an instance.
    pub fn is_instance_proxy(&self) -> bool {
        self.data.flags.in_prototype && !self.is_in_prototype()
    }
    /// The shared prim holding an instance's children.
    pub fn prototype(&self) -> Option<Prim<'s>> {
        self.stage.prim(self.data.prototype.as_ref()?)
    }

    pub fn parent(&self) -> Option<Prim<'s>> {
        (!self.is_root()).then(|| self.stage.prim(&self.path.parent())).flatten()
    }
    /// Child prims, except that an instance reports none.
    pub fn children(&self) -> impl Iterator<Item = Prim<'s>> + '_ {
        self.data.children.iter().filter_map(|n| self.stage.prim(&self.path.child(n.clone())))
    }
    /// Child prims, seeing through instances to what they share.
    pub fn all_children(&self) -> Vec<Prim<'s>> {
        let from = self.prototype();
        let names = from.as_ref().map_or(&self.data.children, |p| &p.data.children);
        names.iter().filter_map(|n| self.stage.prim(&self.path.child(n.clone()))).collect()
    }
    pub fn child(&self, name: &str) -> Option<Prim<'s>> {
        self.stage.prim(&self.path.child(name))
    }
    /// This prim and everything below it, depth first, not looking inside
    /// instances.
    pub fn descendants(&self) -> Vec<Prim<'s>> {
        let mut out = vec![];
        let mut open = vec![self.clone()];
        while let Some(p) = open.pop() {
            let kids: Vec<_> = p.children().collect();
            open.extend(kids.into_iter().rev());
            out.push(p);
        }
        out
    }

    pub fn specifier(&self) -> Specifier {
        self.stage.specifier(self.data)
    }
    pub fn kind(&self) -> Option<String> {
        self.metadata("kind").and_then(|v| v.as_str().map(String::from))
    }
    /// A metadata field, composed across all opinions and schema fallbacks.
    pub fn metadata(&self, field: &str) -> Option<Value> {
        self.stage.metadata_of(self, None, field, true, false)
    }
    /// All authored metadata, by field name.
    pub fn authored_metadata(&self) -> Vec<(Token, Value)> {
        self.stage.all_metadata(self, None, false, false)
    }
    /// All metadata, with schema fallbacks where nothing is authored.
    pub fn all_metadata(&self) -> Vec<(Token, Value)> {
        self.stage.all_metadata(self, None, true, false)
    }
    pub fn custom_data(&self) -> Dict {
        self.metadata("customData").and_then(|v| v.as_dict().cloned()).unwrap_or_default()
    }
    pub fn variant_selections(&self) -> std::collections::BTreeMap<String, String> {
        let mut m = std::collections::BTreeMap::new();
        for n in self.data.index.nodes() {
            if let Some((set, sel)) = n.path().variant_selection() {
                m.entry(set.to_string()).or_insert_with(|| sel.to_string());
            }
        }
        m
    }
    /// Variant sets and the choices each offers.
    pub fn variant_sets(&self) -> Vec<(String, Vec<String>)> {
        let mut sets: Vec<(String, Vec<String>)> = vec![];
        for (i, k) in self.data.index.sites() {
            let n = &self.data.index.nodes()[i];
            let d = &n.stack().layers[k].data;
            for set in d.tokens(n.path(), VARIANT_SET_CHILDREN) {
                let at = match sets.iter().position(|(s, _)| *s == **set) {
                    Some(i) => i,
                    None => {
                        sets.push((set.to_string(), vec![]));
                        sets.len() - 1
                    }
                };
                for v in d.tokens(&n.path().variant(set.clone(), ""), VARIANT_CHILDREN) {
                    if !sets[at].1.contains(&v.to_string()) {
                        sets[at].1.push(v.to_string());
                    }
                }
            }
        }
        sets.iter_mut().for_each(|(_, v)| v.sort());
        sets
    }

    fn names(&self, built_in: bool) -> Vec<Token> {
        let mut names = self.data.index.property_names();
        if built_in {
            let have: HashSet<Token> = names.iter().cloned().collect();
            names.extend(self.definition().property_names().iter().filter(|n| !have.contains(*n)).cloned());
        }
        names.sort_by(|a, b| dictionary_cmp(a, b));
        if let Some(Value::TokenVector(o)) = self.metadata(PROPERTY_ORDER) {
            order_names(&o, &mut names);
        }
        names
    }
    /// Every property, whether authored or provided by a schema.
    pub fn property_names(&self) -> Vec<Token> {
        self.names(true)
    }
    pub fn authored_property_names(&self) -> Vec<Token> {
        self.names(false)
    }
    pub fn property(&self, name: &str) -> Option<Property<'s>> {
        let ty = match self.definition().property(name) {
            Some(s) => s.ty,
            None => {
                let (i, k) = *self.data.index.property_sites(name, &mut vec![]).first()?;
                let n = &self.data.index.nodes()[i];
                n.stack().layers[k].data.spec(&n.path().property(name)).unwrap().ty
            }
        };
        Some(Property { prim: self.clone(), name: Token::new(name), ty })
    }
    pub fn properties(&self) -> Vec<Property<'s>> {
        self.property_names().iter().filter_map(|n| self.property(n)).collect()
    }
    pub fn authored_properties(&self) -> Vec<Property<'s>> {
        self.authored_property_names().iter().filter_map(|n| self.property(n)).collect()
    }
    pub fn attribute(&self, name: &str) -> Option<Property<'s>> {
        self.property(name).filter(Property::is_attribute)
    }
    pub fn relationship(&self, name: &str) -> Option<Property<'s>> {
        self.property(name).filter(|p| !p.is_attribute())
    }
    /// Shorthand for an attribute's value.
    pub fn get(&self, name: &str, time: impl Into<Time>) -> Option<Value> {
        self.attribute(name)?.get(time)
    }
}

impl std::fmt::Debug for Prim<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Prim({} <{}>)", self.type_name(), self.path)
    }
}

/// Bring the names listed in `order` to the front, in that order.
pub(crate) fn order_names(order: &[Token], names: &mut [Token]) {
    let mut at = 0;
    for o in order {
        if let Some(i) = names[at..].iter().position(|n| n == o) {
            names[at..=at + i].rotate_right(1);
            at += 1;
        }
    }
}

/// An attribute or relationship on a prim.
#[derive(Clone)]
pub struct Property<'s> {
    pub(crate) prim: Prim<'s>,
    pub(crate) name: Token,
    pub(crate) ty: SpecType,
}

impl<'s> Property<'s> {
    pub fn prim(&self) -> &Prim<'s> {
        &self.prim
    }
    pub fn name(&self) -> &Token {
        &self.name
    }
    pub fn path(&self) -> Path {
        self.prim.path.property(self.name.clone())
    }
    pub fn is_attribute(&self) -> bool {
        self.ty == SpecType::Attribute
    }
    /// What the schema says about this property, if it is a built-in one.
    pub fn definition(&self) -> Option<&'s Spec> {
        self.prim.definition().property(&self.name)
    }
    pub fn is_authored(&self) -> bool {
        !self.prim.data.index.property_sites(&self.name, &mut vec![]).is_empty()
    }
    pub fn metadata(&self, field: &str) -> Option<Value> {
        self.prim.stage.metadata_of(&self.prim, Some(self), field, true, false)
    }
    pub fn authored_metadata(&self) -> Vec<(Token, Value)> {
        self.prim.stage.all_metadata(&self.prim, Some(self), false, false)
    }
    pub fn all_metadata(&self) -> Vec<(Token, Value)> {
        self.prim.stage.all_metadata(&self.prim, Some(self), true, false)
    }
    /// The value type, such as `point3f[]`.
    pub fn type_name(&self) -> String {
        self.metadata(TYPE_NAME).and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
    }
    pub fn variability(&self) -> Variability {
        match self.metadata(VARIABILITY) {
            Some(Value::Variability(v)) => v,
            _ => Variability::Varying,
        }
    }
    pub fn is_custom(&self) -> bool {
        self.prim.stage.is_custom(self)
    }

    /// The attribute's value at a time, interpolated between samples, or the
    /// schema's fallback when nothing is authored.
    pub fn get(&self, time: impl Into<Time>) -> Option<Value> {
        self.prim.stage.value(self, time.into())
    }
    /// Whether any layer supplies a value.
    pub fn has_authored_value(&self) -> bool {
        self.prim.stage.has_authored_value(self)
    }
    /// Times at which the attribute has samples.
    pub fn time_samples(&self) -> Vec<f64> {
        self.prim.stage.sample_map(self, false).times().collect()
    }
    pub fn might_be_time_varying(&self) -> bool {
        self.prim.stage.might_vary(self)
    }

    /// Relationship targets or attribute connections, as stage paths.
    pub fn targets(&self) -> Vec<Path> {
        let t = self.prim.data.index.targets(&self.name).map(|t| t.paths).unwrap_or_default();
        let map = self.prim.stage.prototype_map(&self.prim);
        t.iter().map(|p| crate::map_longest(&map, p)).collect()
    }
}

impl std::fmt::Debug for Property<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Property(<{}>)", self.path())
    }
}
