//! Layer stacks: a root layer with its sublayers flattened in strength order,
//! plus the relocates and expression variables they author.

use crate::MapFunction;
use oxusd_sdf::keys::*;
use oxusd_sdf::varexpr::{evaluate_string, is_expression};
use oxusd_sdf::{Dict, Layer, LayerData, LayerOffset, LayerStore, Path, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub struct StackLayer {
    pub layer: Arc<Layer>,
    /// Contents at the time the stack was built.
    pub data: Arc<LayerData>,
    /// Maps time in this layer to time in the stack's root.
    pub offset: LayerOffset,
}

pub struct LayerStack {
    /// Strongest first; session layers come before the root layer.
    pub layers: Vec<StackLayer>,
    pub root: Arc<Layer>,
    pub session_count: usize,
    pub time_codes_per_second: f64,
    /// Expression variables, with overrides from referencing stacks applied.
    pub variables: Dict,
    /// Which stack in the reference chain supplied the variables; 0 is the
    /// stage's own.
    pub(crate) variables_source: usize,
    pub errors: Vec<String>,
    /// Relocates as authored, source to target and back.
    pub(crate) relocates: BTreeMap<Path, Path>,
    pub(crate) relocates_inverse: BTreeMap<Path, Path>,
    /// Relocates from the original source, following chains to their start.
    relocates_full: BTreeMap<Path, Path>,
    relocate_maps: Mutex<HashMap<Path, MapFunction>>,
}

impl std::fmt::Debug for LayerStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LayerStack({})", self.root.identifier)
    }
}

/// Time codes per second, falling back to frames per second and then 24.
pub fn time_codes_per_second(d: &LayerData) -> f64 {
    let r = Path::root();
    ["timeCodesPerSecond", "framesPerSecond"]
        .iter()
        .find_map(|k| d.field(&r, k).and_then(Value::as_f64))
        .unwrap_or(24.0)
}

fn variables(d: &LayerData) -> Dict {
    d.dict(&Path::root(), "expressionVariables").cloned().unwrap_or_default()
}

/// Overlay `strong` on `weak`, one level deep as `VtDictionaryOver` does.
fn over(strong: &Dict, weak: &mut Dict) {
    weak.extend(strong.iter().map(|(k, v)| (k.clone(), v.clone())));
}

impl LayerStack {
    /// `inherited` is the variables and source id of the stack that refers to
    /// this one; `id` is the source id this stack takes if it contributes
    /// variables of its own.
    pub(crate) fn build(
        store: &LayerStore,
        root: &Arc<Layer>,
        session: Option<&Arc<Layer>>,
        inherited: Option<(&Dict, usize)>,
        id: usize,
        muted: &HashSet<String>,
    ) -> LayerStack {
        let root_data = root.data();
        let mut vars = variables(&root_data);
        if let Some(s) = session {
            over(&variables(&s.data()), &mut vars);
        }
        let mut source = id;
        if let Some((outer, outer_id)) = inherited {
            over(outer, &mut vars);
            if vars == *outer {
                source = outer_id;
            }
        }
        let mut b = Builder { store, muted, variables: &vars, layers: vec![], errors: vec![], owner: String::new() };
        let root_tcps = time_codes_per_second(&root_data);
        let mut tcps = root_tcps;
        let mut root_offset = LayerOffset::IDENTITY;
        if let Some(s) = session {
            let d = s.data();
            let has = |d: &LayerData, k| d.field(&Path::root(), k).is_some();
            let own = time_codes_per_second(&d);
            let mut offset = LayerOffset::IDENTITY;
            if has(&d, "timeCodesPerSecond")
                || (!has(&root_data, "timeCodesPerSecond") && has(&d, "framesPerSecond"))
            {
                tcps = own;
                root_offset.scale = tcps / root_tcps;
            } else {
                offset.scale = tcps / own;
            }
            b.add(s, offset, own, &mut vec![]);
            b.owner = b
                .layers
                .iter()
                .find_map(|l| l.data.field(&Path::root(), "sessionOwner")?.as_str().map(String::from))
                .unwrap_or_default();
        }
        let session_count = b.layers.len();
        b.add(root, root_offset, root_tcps, &mut vec![]);
        let (layers, mut errors) = (b.layers, b.errors);
        let relocates = collect_relocates(&layers, &mut errors);
        let relocates_inverse: BTreeMap<Path, Path> =
            relocates.iter().filter(|(_, t)| !t.is_empty()).map(|(s, t)| (t.clone(), s.clone())).collect();
        let mut origins = HashMap::new();
        for s in relocates.keys() {
            origin(s, &relocates_inverse, &mut origins);
        }
        let relocates_full =
            relocates.iter().map(|(s, t)| (origins[s].clone(), t.clone())).collect();
        LayerStack {
            layers,
            root: root.clone(),
            session_count,
            time_codes_per_second: tcps,
            variables: vars,
            variables_source: source,
            errors,
            relocates,
            relocates_inverse,
            relocates_full,
            relocate_maps: Mutex::default(),
        }
    }

    pub fn has_relocates(&self) -> bool {
        !self.relocates.is_empty()
    }
    pub fn has_spec(&self, p: &Path) -> bool {
        self.layers.iter().any(|l| l.data.has_spec(p))
    }
    pub fn has_field(&self, p: &Path, f: &str) -> bool {
        self.layers.iter().any(|l| l.data.field(p, f).is_some())
    }
    /// The strongest opinion about a field.
    pub fn field(&self, p: &Path, f: &str) -> Option<&Value> {
        self.layers.iter().find_map(|l| l.data.field(p, f))
    }

    /// The mapping that this stack's relocates impose on arcs at `path`.
    pub(crate) fn relocates_at(&self, path: &Path) -> Option<MapFunction> {
        if !self.has_relocates() {
            return None;
        }
        let mut cache = self.relocate_maps.lock().unwrap();
        let m = cache.entry(path.clone()).or_insert_with(|| {
            let mut site: BTreeMap<Path, Path> = BTreeMap::new();
            let mut seen = HashSet::new();
            for (s, t) in &self.relocates_full {
                if s.has_prefix(path) && !t.is_empty() {
                    site.insert(s.clone(), t.clone());
                    seen.insert(t);
                }
            }
            for (s, t) in &self.relocates {
                if s.has_prefix(path) && !t.is_empty() && seen.insert(t) {
                    site.entry(s.clone()).or_insert_with(|| t.clone());
                }
            }
            site.insert(Path::root(), Path::root());
            MapFunction::new(site, LayerOffset::IDENTITY).deferred()
        });
        Some(m.clone())
    }
}

struct Builder<'a> {
    store: &'a LayerStore,
    muted: &'a HashSet<String>,
    variables: &'a Dict,
    layers: Vec<StackLayer>,
    errors: Vec<String>,
    owner: String,
}

impl Builder<'_> {
    fn add(&mut self, layer: &Arc<Layer>, offset: LayerOffset, tcps: f64, open: &mut Vec<Arc<Layer>>) {
        let data = layer.data();
        open.push(layer.clone());
        self.layers.push(StackLayer { layer: layer.clone(), data: data.clone(), offset });
        let mut subs: Vec<(Arc<Layer>, LayerOffset, f64)> = vec![];
        for (path, mut o) in data.sublayers() {
            let path = match evaluate_string(&path, self.variables, &mut BTreeSet::new()) {
                Ok(p) if p.is_empty() && is_expression(&path) => continue,
                Ok(p) => p,
                Err(e) => {
                    self.errors.push(format!("{}: sublayer {path}: {e}", layer.identifier));
                    continue;
                }
            };
            if path.is_empty() {
                continue;
            }
            let id = self.store.identifier(layer, &path);
            if self.muted.contains(&id) {
                continue;
            }
            let sub = match self.store.open(&id) {
                Ok(l) => l,
                Err(e) => {
                    self.errors.push(format!("{}: sublayer: {e}", layer.identifier));
                    continue;
                }
            };
            if open.contains(&sub) {
                self.errors.push(format!("{}: sublayer cycle through {}", layer.identifier, sub.identifier));
                continue;
            }
            if !valid_offset(&o) {
                self.errors.push(format!("{}: invalid sublayer offset for {}", layer.identifier, sub.identifier));
                o = LayerOffset::IDENTITY;
            }
            let sub_tcps = time_codes_per_second(&sub.data());
            if tcps != sub_tcps {
                o.scale *= tcps / sub_tcps;
            }
            subs.push((sub, offset.compose(&o), sub_tcps));
        }
        // Sublayers owned by the session owner move ahead of their siblings.
        let owned = data.field(&Path::root(), "hasOwnedSubLayers").and_then(Value::as_bool) == Some(true);
        if owned && !self.owner.is_empty() {
            let owner = self.owner.clone();
            subs.sort_by_key(|(l, ..)| {
                l.data().field(&Path::root(), "owner").and_then(Value::as_str) != Some(owner.as_str())
            });
        }
        for (l, o, t) in subs {
            self.add(&l, o, t, open);
        }
        open.pop();
    }
}

pub(crate) fn valid_offset(o: &LayerOffset) -> bool {
    o.scale >= 0.0 && o.is_valid() && o.inverse().is_valid()
}

fn collect_relocates(layers: &[StackLayer], errors: &mut Vec<String>) -> BTreeMap<Path, Path> {
    let mut all: BTreeMap<Path, Path> = BTreeMap::new();
    for l in layers {
        let Some(Value::Relocates(r)) = l.data.field(&Path::root(), RELOCATES) else { continue };
        for (s, t) in r {
            let bad = |p: &Path| !p.is_absolute() || !p.is_prim() || p.has_variant_selection();
            let why = if bad(s) || (!t.is_empty() && bad(t)) {
                "relocates must use absolute prim paths without variant selections"
            } else if !t.is_empty() && (t.has_prefix(s) || s.has_prefix(t)) {
                "the target of a relocate cannot be its source or related to it"
            } else if s.is_root_prim() {
                "root prims cannot be the source of a relocate"
            } else {
                all.entry(s.clone()).or_insert_with(|| t.clone());
                continue;
            };
            errors.push(format!("{}: relocate <{s}> to <{t}>: {why}", l.layer.identifier));
        }
    }
    // Conflicting relocates cancel each other rather than one winning.
    let mut by_target: HashMap<&Path, Vec<&Path>> = HashMap::new();
    for (s, t) in &all {
        if !t.is_empty() {
            by_target.entry(t).or_default().push(s);
        }
    }
    let mut drop: BTreeSet<Path> = BTreeSet::new();
    for (t, s) in &by_target {
        if s.len() > 1 {
            errors.push(format!("multiple relocates target <{t}>"));
            drop.extend(s.iter().map(|p| (*p).clone()));
        }
    }
    let above = |p: &Path| {
        p.parent().ancestors().take_while(|a| !a.is_root()).find(|a| all.contains_key(*a)).cloned()
    };
    for (s, t) in &all {
        if !t.is_empty() && all.contains_key(t) {
            errors.push(format!("relocate <{s}> targets <{t}>, which is itself relocated"));
            drop.insert(s.clone());
            drop.insert(t.clone());
        }
        if !t.is_empty() && above(t).is_some() {
            errors.push(format!("relocate <{s}> targets <{t}>, which is below a relocated prim"));
            drop.insert(s.clone());
        }
        if above(s).is_some() {
            errors.push(format!("relocate <{s}> has a source below another relocated prim"));
            drop.insert(s.clone());
        }
    }
    all.retain(|s, _| !drop.contains(s));
    all
}

/// Where a relocate's source came from before any other relocates.
fn origin(source: &Path, by_target: &BTreeMap<Path, Path>, done: &mut HashMap<Path, Path>) -> Path {
    if let Some(p) = done.get(source) {
        return p.clone();
    }
    done.insert(source.clone(), source.clone());
    let hit = source
        .ancestors()
        .take_while(|a| !a.is_root())
        .find_map(|a| by_target.get(a).map(|s| (a.clone(), s.clone())));
    let r = match hit {
        Some((target, s)) => source.replace_prefix(&target, &origin(&s, by_target, done)),
        None => source.clone(),
    };
    done.insert(source.clone(), r.clone());
    r
}
