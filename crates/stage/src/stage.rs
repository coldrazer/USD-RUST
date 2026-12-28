//! Opening and populating a stage.

use crate::clips::ClipSet;
use crate::schema::{registry, SchemaKind};
use crate::{Flags, Prim, PrimData};
use oxusd_pcp::{ArcType, Cache, Payloads, PrimIndex};
use oxusd_sdf::keys::*;
use oxusd_sdf::{Layer, LayerStore, ListOp, Path, Token, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// When to ask for a value: on the timeline, or the timeless default.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Time {
    Default,
    At(f64),
}
impl From<f64> for Time {
    fn from(t: f64) -> Self {
        Time::At(t)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Interpolation {
    #[default]
    Linear,
    /// Each sample holds until the next.
    Held,
}

#[derive(Default, Clone)]
pub struct StageOptions {
    /// Overrides that sit above the root layer. An empty one is created if
    /// none is given.
    pub session: Option<Arc<Layer>>,
    pub payloads: Payloads,
    /// Variants to use, by set, when nothing selects one.
    pub variant_fallbacks: BTreeMap<String, Vec<String>>,
    /// Identifiers of layers to leave out.
    pub muted: HashSet<String>,
    /// Compose only these prims with their ancestors and descendants.
    pub mask: Option<Vec<Path>>,
    pub interpolation: Interpolation,
}

/// A composed scene.
///
/// A stage is a snapshot of its layers. After editing them, call
/// [`Stage::refresh`] to compose again.
pub struct Stage {
    pub(crate) cache: Cache,
    store: Arc<LayerStore>,
    root: Arc<Layer>,
    session: Arc<Layer>,
    pub(crate) options: StageOptions,
    prims: HashMap<Path, PrimData>,
    prototypes: Vec<Path>,
}

/// What two instances must have in common to share their children.
#[derive(PartialEq, Eq, Hash)]
struct InstanceKey {
    arcs: Vec<InstanceArc>,
    variants: BTreeMap<String, String>,
    clips: String,
}
#[derive(PartialEq, Eq, Hash)]
struct InstanceArc {
    ty: ArcType,
    stack: usize,
    path: Path,
    offset: (u64, u64),
    /// How the arc maps paths that leave the instance.
    domain: Vec<(Path, Path)>,
}

fn instance_key(index: &PrimIndex) -> InstanceKey {
    let root = index.nodes()[0].path().clone();
    // Paths within the instance are compared relative to it; the rest only by
    // whether they map anywhere.
    let image = |p: &Path| match p {
        p if p.is_empty() => Path::EMPTY,
        p if p.has_prefix(&root) => p.replace_prefix(&root, &Path::new("/Instance")),
        _ => Path::root(),
    };
    let mut arcs = vec![];
    let mut open = index.nodes()[0].children.iter().rev().copied().collect::<Vec<_>>();
    while let Some(i) = open.pop() {
        let n = &index.nodes()[i];
        if n.culled {
            continue;
        }
        if index.node_is_instanceable(i) {
            let map = n.map_to_root.source_to_target();
            let domain = map.iter().filter_map(|(s, t)| {
                let implied = s
                    .parent()
                    .ancestors()
                    .find_map(|p| map.get(p).map(|t| if t.is_empty() { Path::EMPTY } else { s.replace_prefix(p, t) }))
                    .unwrap_or_default();
                let t = image(t);
                (t != image(&implied)).then(|| (s.clone(), t))
            });
            let o = n.map_to_root.offset;
            arcs.push(InstanceArc {
                ty: n.arc,
                stack: Arc::as_ptr(n.stack()) as usize,
                path: n.path().clone(),
                offset: (o.offset.to_bits(), o.scale.to_bits()),
                domain: domain.collect(),
            });
            if !index.has_payloads {
                continue;
            }
        }
        open.extend(n.children.iter().rev());
    }
    let mut variants = BTreeMap::new();
    let mut clips = String::new();
    for (i, k) in index.sites() {
        let n = &index.nodes()[i];
        let d = &n.stack().layers[k].data;
        if let Some(Value::VariantSelections(m)) = d.field(n.path(), VARIANT_SELECTION) {
            for (a, b) in m {
                variants.entry(a.clone()).or_insert_with(|| b.clone());
            }
        }
        if let Some(v) = d.field(n.path(), "clips") {
            clips += &v.to_text();
        }
    }
    InstanceKey { arcs, variants, clips }
}

impl Stage {
    /// Open a USD file, loading all payloads. Asset paths that are not found
    /// next to the layer that mentions them are looked for in the directory
    /// of the root layer.
    pub fn open(path: &str) -> Result<Stage, String> {
        let root = std::path::absolute(path).map_err(|e| format!("@{path}@: {e}"))?;
        let dir = root.parent().map(|d| d.display().to_string()).into_iter().collect();
        Self::open_with(Arc::new(LayerStore::new(dir)), &root.display().to_string(), StageOptions::default())
    }
    pub fn open_with(store: Arc<LayerStore>, path: &str, options: StageOptions) -> Result<Stage, String> {
        let root = store.open(path)?;
        Ok(Self::from_layer(store, root, options))
    }
    /// A new, empty stage in memory.
    pub fn in_memory() -> Stage {
        Self::from_layer(Arc::new(LayerStore::default()), Layer::anonymous("root.usda"), StageOptions::default())
    }
    pub fn from_layer(store: Arc<LayerStore>, root: Arc<Layer>, mut options: StageOptions) -> Stage {
        let session = options.session.take().unwrap_or_else(|| Layer::anonymous("session.usda"));
        let cache = Self::new_cache(&store, &root, &session, &options);
        let mut s = Stage { cache, store, root, session, options, prims: HashMap::new(), prototypes: vec![] };
        s.populate();
        s
    }
    fn new_cache(store: &Arc<LayerStore>, root: &Arc<Layer>, session: &Arc<Layer>, o: &StageOptions) -> Cache {
        Cache::with_options(
            store.clone(),
            root,
            Some(session),
            o.payloads.clone(),
            o.variant_fallbacks.clone(),
            o.muted.clone(),
        )
    }
    /// Compose again from the current contents of the layers.
    pub fn refresh(&mut self) {
        self.cache = Self::new_cache(&self.store, &self.root, &self.session, &self.options);
        self.populate();
    }

    pub fn root_layer(&self) -> &Arc<Layer> {
        &self.root
    }
    pub fn session_layer(&self) -> &Arc<Layer> {
        &self.session
    }
    pub fn store(&self) -> &Arc<LayerStore> {
        &self.store
    }
    /// The composition engine's view of the scene.
    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    fn populate(&mut self) {
        self.prims.clear();
        self.prototypes.clear();
        // Find the instances first. The first of each kind stands for all of
        // them, so only its children are searched for more.
        let mut known: HashMap<InstanceKey, usize> = HashMap::new();
        let mut kinds: Vec<(Path, Path)> = vec![];
        let mut instances: HashMap<Path, usize> = HashMap::new();
        let mut open = vec![Path::root()];
        while let Some(p) = open.pop() {
            let index = self.cache.prim_index(&p);
            if !p.is_root() && self.strongest(&index, "active").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            if index.is_instanceable() {
                let next = kinds.len();
                let kind = *known.entry(instance_key(&index)).or_insert(next);
                instances.insert(p.clone(), kind);
                if kind != next {
                    let least = &mut kinds[kind].1;
                    *least = least.clone().min(p);
                    continue;
                }
                kinds.push((p.clone(), p.clone()));
            }
            let names = index.child_names().0;
            open.extend(names.into_iter().rev().map(|n| p.child(n)).filter(|p| self.in_mask(p)));
        }
        // Number prototypes by the first instance in path order, so that the
        // numbering does not depend on how the search went.
        let mut order: Vec<usize> = (0..kinds.len()).collect();
        order.sort_by(|a, b| kinds[*a].1.cmp(&kinds[*b].1));
        let mut names = vec![Path::EMPTY; kinds.len()];
        for (i, k) in order.iter().enumerate() {
            names[*k] = Path::root().child(format!("__Prototype_{}", i + 1));
        }
        let instances: HashMap<Path, Path> =
            instances.into_iter().map(|(p, k)| (p, names[k].clone())).collect();
        self.add(Path::root(), self.cache.prim_index(&Path::root()), None, &instances);
        for k in order {
            self.prototypes.push(names[k].clone());
            self.add(names[k].clone(), self.cache.prim_index(&kinds[k].0), Some(&Path::root()), &instances);
        }
    }

    fn in_mask(&self, p: &Path) -> bool {
        self.options.mask.as_ref().is_none_or(|m| m.iter().any(|x| p.has_prefix(x) || x.has_prefix(p)))
    }

    /// Compose the prim at `path` and its descendants.
    fn add(&mut self, path: Path, index: Arc<PrimIndex>, parent: Option<&Path>, instances: &HashMap<Path, Path>) {
        let mut open = vec![(path, index, parent.cloned())];
        while let Some((path, index, parent)) = open.pop() {
            let up = parent.as_ref().map(|p| &self.prims[p]);
            let prototype = up.is_some() && index.path != path && parent.as_ref().unwrap().is_root();
            let flags = self.flags(&index, up.map(|u| u.flags), prototype);
            let (type_name, apis) =
                if path.is_root() || prototype { Default::default() } else { self.type_info(&index) };
            let mut clips = up.map(|u| u.clips.clone()).unwrap_or_default();
            if !path.is_root() {
                ClipSet::add_from(self, &index, &mut clips);
            }
            let children =
                if flags.active && !flags.instance { index.child_names().0 } else { vec![] };
            let children: Vec<Token> =
                children.into_iter().filter(|n| self.in_mask(&index.path.child(n.clone()))).collect();
            for n in children.iter().rev() {
                let i = self.cache.prim_index(&index.path.child(n.clone()));
                open.push((path.child(n.clone()), i, Some(path.clone())));
            }
            let schema_type = self.known_type(&type_name);
            let definition = registry().definition(&schema_type, &apis);
            let shared = instances.get(&index.path).filter(|_| flags.instance).cloned();
            let source = index.path.clone();
            let index = if prototype { Arc::new(PrimIndex::empty(path.clone())) } else { index };
            let data = PrimData { index, source, children, type_name, schema_type, definition, flags, prototype: shared, clips };
            self.prims.insert(path, data);
        }
    }

    fn flags(&self, index: &PrimIndex, up: Option<Flags>, prototype: bool) -> Flags {
        let Some(up) = up.filter(|_| !prototype) else {
            return Flags {
                active: true,
                loaded: true,
                model: true,
                group: true,
                defined: true,
                defining_specifier: true,
                prototype,
                in_prototype: prototype,
                ..Default::default()
            };
        };
        let active = self.strongest(index, "active").and_then(Value::as_bool).unwrap_or(true);
        let (mut model, mut group, mut component) = (false, false, false);
        if up.group {
            let kind = self.strongest(index, "kind").and_then(Value::as_str).unwrap_or("");
            group = matches!(kind, "group" | "assembly");
            component = kind == "component";
            model = group || component || kind == "model";
        }
        let specifier = self.specifier_of(index);
        Flags {
            active,
            loaded: active && if index.has_payloads { self.cache.includes_payload(&index.path) } else { up.loaded },
            model,
            group,
            component,
            defined: specifier.is_defining() && up.defined,
            defining_specifier: specifier.is_defining(),
            abstract_: specifier == oxusd_sdf::Specifier::Class || up.abstract_,
            instance: active && index.is_instanceable(),
            prototype: false,
            in_prototype: up.in_prototype,
        }
    }

    pub(crate) fn strongest<'a>(&self, index: &'a PrimIndex, field: &str) -> Option<&'a Value> {
        index.sites().find_map(|(i, k)| {
            let n = &index.nodes()[i];
            n.stack().layers[k].data.field(n.path(), field)
        })
    }

    /// The type itself if it is known, or else the first known one among the
    /// fallbacks that the root layer suggests.
    /// The schema to use for a prim type: itself, or the first fallback the
    /// root layer lists that is known. Abstract schemas do not count.
    fn known_type(&self, ty: &Token) -> Token {
        let concrete = |t: &Token| registry().kind(t) == Some(SchemaKind::ConcreteTyped);
        if ty.is_empty() || concrete(ty) {
            return ty.clone();
        }
        let data = self.root.data();
        let fallbacks = data.dict(&Path::root(), "fallbackPrimTypes");
        if let Some(Value::TokenArray(v)) = fallbacks.and_then(|d| d.get(ty.as_str())) {
            if let Some(t) = v.iter().find(|t| concrete(t)) {
                return t.clone();
            }
        }
        if registry().kind(ty).is_some() { Token::default() } else { ty.clone() }
    }

    fn type_info(&self, index: &PrimIndex) -> (Token, Vec<Token>) {
        let mut name = Token::default();
        let mut ops: Vec<&ListOp<Token>> = vec![];
        for (i, k) in index.sites() {
            let n = &index.nodes()[i];
            let d = &n.stack().layers[k].data;
            if name.is_empty() {
                if let Some(Value::Token(t)) = d.field(n.path(), TYPE_NAME) {
                    if &**t != "__AnyType__" {
                        name = t.clone();
                    }
                }
            }
            if let Some(Value::TokenListOp(op)) = d.field(n.path(), API_SCHEMAS) {
                if !ops.last().is_some_and(|o| o.is_explicit) {
                    ops.push(op);
                }
            }
        }
        let mut apis = vec![];
        ops.iter().rev().for_each(|op| op.apply(&mut apis));
        (name, apis)
    }

    // --- access ---

    pub fn root_prim(&self) -> Prim<'_> {
        self.prim(&Path::root()).unwrap()
    }
    /// The prim at a path, which may lead through instances.
    pub fn prim(&self, path: &Path) -> Option<Prim<'_>> {
        if let Some(data) = self.prims.get(path) {
            return Some(Prim { stage: self, path: path.clone(), data });
        }
        // Follow the deepest instance above to the prototype it shares.
        let mut at = path.clone();
        while !self.prims.contains_key(&at) {
            let up = at.ancestors().skip(1).find(|p| self.prims.contains_key(*p))?;
            let proto = self.prims[up].prototype.as_ref()?;
            at = at.replace_prefix(up, proto);
        }
        Some(Prim { stage: self, path: path.clone(), data: &self.prims[&at] })
    }
    pub fn default_prim(&self) -> Option<Prim<'_>> {
        self.prim(&self.root.data().default_prim()?)
    }
    /// Every prim in depth-first order, not looking inside instances.
    pub fn prims(&self) -> Vec<Prim<'_>> {
        self.root_prim().descendants().into_iter().skip(1).collect()
    }
    /// Shared prims that instances get their children from.
    pub fn prototypes(&self) -> Vec<Prim<'_>> {
        self.prototypes.iter().filter_map(|p| self.prim(p)).collect()
    }

    /// Problems found while composing the scene.
    pub fn composition_errors(&self) -> Vec<String> {
        let mut v: Vec<String> = self.cache.layer_stacks().iter().flat_map(|s| s.errors.clone()).collect();
        let mut seen = HashSet::new();
        let mut paths: Vec<&Path> = self.prims.keys().collect();
        paths.sort();
        for p in paths {
            let i = &self.prims[p].index;
            if seen.insert(Arc::as_ptr(i)) {
                v.extend(i.errors.iter().cloned());
            }
        }
        v
    }

    /// Paths that must be rewritten when prims under a prototype refer to one
    /// another, from where they were composed to where `prim` sees them.
    pub(crate) fn prototype_map(&self, prim: &Prim) -> Vec<(Path, Path)> {
        let mut v = vec![];
        if !prim.data.flags.in_prototype {
            return v;
        }
        let mut p = if prim.is_instance() { prim.parent() } else { Some(prim.clone()) };
        while let Some(x) = p {
            let from = if x.is_instance() { x.prototype() } else { Some(x.clone()).filter(Prim::is_prototype) };
            if let Some(f) = from {
                v.push((f.data.source.clone(), x.path.clone()));
            }
            p = x.parent();
        }
        v
    }

    // --- stage metadata ---

    /// A field from the root layer or session layer.
    pub fn metadata(&self, field: &str) -> Option<Value> {
        self.metadata_of(&self.root_prim(), None, field, true, false)
    }
    pub fn time_codes_per_second(&self) -> f64 {
        self.cache.layer_stack().time_codes_per_second
    }
    /// Where the stage's animation starts, if it says.
    pub fn start_time(&self) -> Option<f64> {
        self.time_bound("startTimeCode", "startFrame")
    }
    pub fn end_time(&self) -> Option<f64> {
        self.time_bound("endTimeCode", "endFrame")
    }
    /// A session or root layer field, or the name it had in old files.
    fn time_bound(&self, field: &str, old: &str) -> Option<f64> {
        let root = Path::root();
        [&self.session, &self.root].into_iter().find_map(|l| {
            let data = l.data();
            data.field(&root, field).or_else(|| data.field(&root, old))?.as_f64()
        })
    }
}
