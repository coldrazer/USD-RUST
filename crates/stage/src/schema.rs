//! Built-in schemas: what each prim type and API schema provides when nothing
//! is authored.

use oxusd_sdf::keys::*;
use oxusd_sdf::{dictionary_cmp, parse_usda, ListOp, Path, Spec, SpecType, Token, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

const TYPES: &str = include_str!("../schemas/types.tsv");
macro_rules! bundled {
    ($($lib:literal)*) => { &[$(include_str!(concat!("../schemas/", $lib, ".usda"))),*] };
}
const SOURCES: &[&str] = bundled!("usd" "usdGeom" "usdHydra" "usdLod" "usdLux" "usdMedia" "usdMtlx"
    "usdPhysics" "usdProc" "usdProfiles" "usdRender" "usdRi" "usdSemantics" "usdShade" "usdSkel" "usdUI" "usdVol");

const TEMPLATE: &str = "__INSTANCE_NAME__";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SchemaKind {
    AbstractBase,
    AbstractTyped,
    ConcreteTyped,
    NonAppliedApi,
    SingleApplyApi,
    MultipleApplyApi,
}

struct Info {
    kind: SchemaKind,
    cpp: &'static str,
    bases: Vec<&'static str>,
}

/// The built-in properties and metadata of a prim, given its type and
/// applied API schemas.
#[derive(Clone, Default)]
pub struct PrimDefinition {
    props: HashMap<Token, Arc<Spec>>,
    names: Vec<Token>,
    applied: Vec<Token>,
    prim: Option<Arc<Spec>>,
}

impl PrimDefinition {
    pub fn property(&self, name: &str) -> Option<&Spec> {
        self.props.get(name).map(|p| &**p)
    }
    pub fn property_names(&self) -> &[Token] {
        &self.names
    }
    /// Built-in and applied API schemas, strongest first.
    pub fn applied_schemas(&self) -> &[Token] {
        &self.applied
    }
    /// Fallback metadata for the prim itself.
    pub fn metadata(&self) -> Option<&Spec> {
        self.prim.as_deref()
    }

    /// Fold in a weaker API schema, under an instance name if it takes one.
    fn add(&mut self, api: &PrimDefinition, instance: &str) {
        let versions: HashMap<(String, String), u32> =
            self.applied.iter().map(|a| schema_version(a)).collect();
        let names: Vec<Token> = api.applied.iter().map(|a| instantiate(a, instance)).collect();
        let conflicts = |n: &Token| {
            let (k, v) = schema_version(n);
            versions.get(&k).is_some_and(|x| *x != v)
        };
        if names.iter().any(conflicts) {
            return;
        }
        for n in names {
            if !self.applied.contains(&n) {
                self.applied.push(n);
            }
        }
        for (name, weak) in &api.props {
            match self.props.entry(instantiate(name, instance)) {
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(weak.clone());
                }
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    let strong = e.get();
                    if strong.ty == weak.ty && strong.get(TYPE_NAME) == weak.get(TYPE_NAME) {
                        *e.get_mut() = Arc::new(fill(strong, weak, &[CUSTOM, DOCUMENTATION]));
                    }
                }
            }
        }
        if let Some(weak) = &api.prim {
            self.prim = Some(match &self.prim {
                Some(strong) => Arc::new(fill(strong, weak, &[DOCUMENTATION])),
                None => Arc::new(fill(&Spec::new(SpecType::Prim), weak, &[DOCUMENTATION])),
            });
        }
        self.sort();
    }
    fn sort(&mut self) {
        self.names = self.props.keys().cloned().collect();
        self.names.sort_by(|a, b| dictionary_cmp(a, b));
        if let Some(Value::TokenVector(order)) = self.prim.as_ref().and_then(|p| p.get(PROPERTY_ORDER)) {
            crate::order_names(order, &mut self.names);
        }
    }
}

/// `strong` with fields it lacks taken from `weak`.
fn fill(strong: &Spec, weak: &Spec, except: &[&str]) -> Spec {
    let mut s = strong.clone();
    for (k, w) in &weak.fields {
        if except.contains(&k.as_str()) {
            continue;
        }
        let merged = match (s.get(k), w) {
            (None, w) => w.clone(),
            (Some(a @ Value::Dictionary(_)), w) => match a.over(w) {
                Some(v) => v,
                None => continue,
            },
            (Some(Value::TokenVector(a)), Value::TokenVector(b)) if k == PROPERTY_ORDER => {
                let mut v = a.clone();
                v.extend(b.iter().filter(|t| !a.contains(t)).cloned());
                Value::TokenVector(v)
            }
            _ => continue,
        };
        s.set(k.clone(), merged);
    }
    s
}

/// Fill in the instance name of a multiple-apply schema's name template.
fn instantiate(template: &Token, instance: &str) -> Token {
    if instance.is_empty() || !template.contains(TEMPLATE) {
        return template.clone();
    }
    Token::new(&template.replacen(TEMPLATE, instance, 1))
}

/// Split `CollectionAPI:lights` into schema and instance name.
pub fn split_api_name(name: &str) -> (&str, &str) {
    name.split_once(':').unwrap_or((name, ""))
}

/// Family with instance, and version: `FooAPI_2` is version 2 of `FooAPI`.
fn schema_version(name: &str) -> ((String, String), u32) {
    let (ty, instance) = split_api_name(name);
    let (family, v) = match ty.rsplit_once('_') {
        Some((f, v)) if v.parse::<u32>().is_ok() => (f, v.parse().unwrap()),
        _ => (ty, 0),
    };
    ((family.into(), instance.into()), v)
}

/// Fields that schemas may not provide.
pub(crate) fn is_disallowed(field: &str) -> bool {
    matches!(
        field,
        INHERITS | PAYLOAD | REFERENCES | SPECIALIZES | VARIANT_SELECTION | VARIANT_SET_NAMES | "customData"
            | "active" | "instanceable" | TIME_SAMPLES | SPLINE | CONNECTION_PATHS | TARGET_PATHS | SPECIFIER
            | PRIM_CHILDREN | PROPERTIES | VARIANT_SET_CHILDREN | "kind" | "clips" | "clipSets"
    )
}

pub struct Registry {
    info: HashMap<&'static str, Info>,
    by_cpp: HashMap<&'static str, &'static str>,
    typed: HashMap<Token, Arc<PrimDefinition>>,
    apis: HashMap<Token, PrimDefinition>,
    composed: Mutex<HashMap<(Token, Vec<Token>), Arc<PrimDefinition>>>,
}

/// The schemas bundled with this crate.
pub fn registry() -> &'static Registry {
    static R: LazyLock<Registry> = LazyLock::new(Registry::load);
    &R
}

struct Raw {
    spec: Spec,
    props: Vec<(Token, Spec)>,
    overrides: HashSet<String>,
}

impl Registry {
    fn load() -> Registry {
        let mut info = HashMap::new();
        let mut by_cpp = HashMap::new();
        let mut auto: Vec<(&'static str, Vec<&'static str>)> = vec![];
        let split = |s: &'static str| s.split(',').filter(|x| !x.is_empty()).collect::<Vec<_>>();
        for line in TYPES.lines() {
            let f: Vec<&'static str> = line.split('\t').collect();
            let kind = match f[2] {
                "abstractBase" => SchemaKind::AbstractBase,
                "abstractTyped" => SchemaKind::AbstractTyped,
                "concreteTyped" => SchemaKind::ConcreteTyped,
                "singleApplyAPI" => SchemaKind::SingleApplyApi,
                "multipleApplyAPI" => SchemaKind::MultipleApplyApi,
                _ => SchemaKind::NonAppliedApi,
            };
            by_cpp.insert(f[1], f[0]);
            if !f[4].is_empty() {
                auto.push((f[0], split(f[4])));
            }
            info.insert(f[0], Info { kind, cpp: f[1], bases: split(f[3]) });
        }
        auto.sort_by(|a, b| dictionary_cmp(b.0, a.0));

        let mut raw: BTreeMap<Token, Raw> = BTreeMap::new();
        for src in SOURCES {
            let layer = parse_usda(src.as_bytes()).expect("bundled schemas parse");
            for name in layer.prim_children(&Path::root()) {
                let p = Path::root().child(name.clone());
                let mut spec = layer.spec(&p).unwrap().clone();
                let overrides = match layer.dict(&p, "customData").and_then(|d| d.get("apiSchemaOverridePropertyNames")) {
                    Some(Value::TokenArray(v)) => v.iter().map(|t| t.to_string()).collect(),
                    _ => HashSet::new(),
                };
                spec.fields.retain(|(k, _)| !is_disallowed(k));
                let prop = |n: &Token| (n.clone(), layer.spec(&p.property(n.clone())).unwrap().clone());
                let props = layer.property_children(&p).iter().map(prop).collect();
                raw.insert(name.clone(), Raw { spec, props, overrides });
            }
        }
        let mut r = Registry { info, by_cpp, typed: HashMap::new(), apis: HashMap::new(), composed: Mutex::default() };
        let is_api = |r: &Registry, n: &str| {
            matches!(r.kind(n), Some(SchemaKind::SingleApplyApi | SchemaKind::MultipleApplyApi))
        };
        let names: Vec<Token> = raw.keys().cloned().collect();
        for n in names.iter().filter(|n| is_api(&r, n)).cloned().collect::<Vec<_>>() {
            r.build_api(&n, &raw, &auto, &mut vec![]);
        }
        for n in names {
            if matches!(r.kind(&n), Some(SchemaKind::AbstractTyped | SchemaKind::ConcreteTyped)) {
                let d = r.build(&n, &raw[&n], &auto);
                r.typed.insert(n, Arc::new(d));
            }
        }
        r
    }

    /// API schemas that a schema brings along, including any registered to
    /// apply themselves automatically.
    fn built_ins(&self, name: &str, raw: &Raw, auto: &[(&'static str, Vec<&'static str>)]) -> Vec<Token> {
        let mut v = vec![];
        if let Some(Value::TokenListOp(op)) = raw.spec.get(API_SCHEMAS) {
            let op: &ListOp<Token> = op;
            op.apply(&mut v);
        }
        v.extend(auto.iter().filter(|(_, to)| to.iter().any(|t| self.is_a(name, t))).map(|(n, _)| Token::new(n)));
        v
    }
    fn build_api(&mut self, name: &Token, raw: &BTreeMap<Token, Raw>, auto: &[(&'static str, Vec<&'static str>)], open: &mut Vec<Token>) {
        if self.apis.contains_key(name) || open.contains(name) {
            return;
        }
        open.push(name.clone());
        for b in self.built_ins(name, &raw[name], auto) {
            let ty = Token::new(split_api_name(&b).0);
            if raw.contains_key(&ty) {
                self.build_api(&ty, raw, auto, open);
            }
        }
        let d = self.build(name, &raw[name], auto);
        self.apis.insert(name.clone(), d);
        open.pop();
    }
    fn build(&self, name: &Token, raw: &Raw, auto: &[(&'static str, Vec<&'static str>)]) -> PrimDefinition {
        let mut d = PrimDefinition::default();
        let mut spec = raw.spec.clone();
        spec.remove(TYPE_NAME);
        d.prim = Some(Arc::new(spec));
        for (n, s) in raw.props.iter().filter(|(n, _)| !raw.overrides.contains(n.as_str())) {
            d.props.insert(n.clone(), Arc::new(s.clone()));
        }
        match self.kind(name) {
            Some(SchemaKind::SingleApplyApi) => d.applied.push(name.clone()),
            Some(SchemaKind::MultipleApplyApi) => d.applied.push(Token::new(&format!("{name}:{TEMPLATE}"))),
            _ => {}
        }
        for b in self.built_ins(name, raw, auto) {
            let (ty, instance) = split_api_name(&b);
            if let Some(api) = self.apis.get(ty) {
                d.add(api, instance);
            }
        }
        for (n, s) in raw.props.iter().filter(|(n, _)| raw.overrides.contains(n.as_str())) {
            // Overrides adjust a property that a built-in API supplies.
            if let Some(p) = d.props.get_mut(n) {
                if p.ty == s.ty && p.get(TYPE_NAME) == s.get(TYPE_NAME) {
                    let mut new = s.clone();
                    for (k, v) in &p.fields {
                        if new.get(k).is_none() || k == VARIABILITY {
                            new.set(k.clone(), v.clone());
                        }
                    }
                    *p = Arc::new(new);
                }
            }
        }
        d.sort();
        d
    }

    pub fn kind(&self, name: &str) -> Option<SchemaKind> {
        self.info.get(name).map(|i| i.kind)
    }
    /// Whether schema `name` is or derives from `base`, by identifier.
    pub fn is_a(&self, name: &str, base: &str) -> bool {
        name == base
            || self.info.get(name).is_some_and(|i| {
                i.bases.iter().any(|b| match self.by_cpp.get(b) {
                    Some(n) => self.is_a(n, base),
                    None => *b == base,
                })
            })
    }
    /// The C++ type name of a schema, as used by other tools.
    pub fn cpp_name(&self, name: &str) -> Option<&'static str> {
        self.info.get(name).map(|i| i.cpp)
    }
    pub fn type_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.info.keys().copied()
    }

    /// The definition for a prim type with extra API schemas applied.
    pub fn definition(&self, ty: &Token, apis: &[Token]) -> Arc<PrimDefinition> {
        static EMPTY: LazyLock<Arc<PrimDefinition>> = LazyLock::new(Arc::default);
        let base = self.typed.get(ty).unwrap_or(&EMPTY);
        if apis.is_empty() {
            // A prim of an abstract type gets nothing from it.
            let concrete = self.kind(ty) == Some(SchemaKind::ConcreteTyped);
            return if concrete { base.clone() } else { EMPTY.clone() };
        }
        let key = (ty.clone(), apis.to_vec());
        if let Some(d) = self.composed.lock().unwrap().get(&key) {
            return d.clone();
        }
        let mut d = (**base).clone();
        for a in apis {
            let (name, instance) = split_api_name(a);
            let multiple = self.kind(name) == Some(SchemaKind::MultipleApplyApi);
            if let Some(api) = self.apis.get(name).filter(|_| multiple != instance.is_empty()) {
                d.add(api, instance);
            }
        }
        let d = Arc::new(d);
        self.composed.lock().unwrap().insert(key, d.clone());
        d
    }
}
