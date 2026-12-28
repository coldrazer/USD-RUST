//! Memoized composition results for one root layer stack.

use crate::graph::{ArcType, Graph, Node, NodeId};
use crate::index::{compute, node_is_instanceable};
use crate::LayerStack;
use oxusd_sdf::keys::*;
use oxusd_sdf::{apply_order, Layer, LayerStore, Path, SpecType, Token, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, RwLock};

/// Which payloads to compose, by stage path.
#[derive(Default, Clone)]
pub enum Payloads {
    #[default]
    All,
    None,
    Matching(Arc<dyn Fn(&Path) -> bool + Send + Sync>),
}

/// The composition graph of one prim, with nodes numbered from strongest to
/// weakest.
pub struct PrimIndex {
    pub path: Path,
    pub graph: Graph,
    pub(crate) instanceable: bool,
    pub has_payloads: bool,
    /// Problems found while composing this prim, not counting its ancestors.
    pub errors: Vec<String>,
}

pub struct Cache {
    store: Arc<LayerStore>,
    root: Arc<LayerStack>,
    /// Keyed by root layer and by the stack that supplied the expression
    /// variables.
    stacks: RwLock<HashMap<(usize, usize), Arc<LayerStack>>>,
    next_id: AtomicUsize,
    fallbacks: BTreeMap<String, Vec<String>>,
    payloads: Payloads,
    muted: HashSet<String>,
    indexes: RwLock<HashMap<Path, Arc<PrimIndex>>>,
}

impl Cache {
    pub fn new(store: Arc<LayerStore>, root: &Arc<Layer>, session: Option<&Arc<Layer>>) -> Self {
        Self::with_options(store, root, session, Payloads::All, BTreeMap::new(), HashSet::new())
    }
    /// `fallbacks` lists, for each variant set, selections to try when none
    /// is authored. `muted` holds identifiers of layers to leave out.
    pub fn with_options(
        store: Arc<LayerStore>,
        root: &Arc<Layer>,
        session: Option<&Arc<Layer>>,
        payloads: Payloads,
        fallbacks: BTreeMap<String, Vec<String>>,
        muted: HashSet<String>,
    ) -> Self {
        let stack = Arc::new(LayerStack::build(&store, root, session, None, 0, &muted));
        let mut stacks = HashMap::new();
        if session.is_none() {
            // A reference back to the root layer reuses the same stack.
            stacks.insert((Arc::as_ptr(root) as usize, 0), stack.clone());
        }
        Cache {
            store,
            root: stack,
            stacks: RwLock::new(stacks),
            next_id: AtomicUsize::new(1),
            fallbacks,
            payloads,
            muted,
            indexes: RwLock::default(),
        }
    }

    pub fn store(&self) -> &LayerStore {
        &self.store
    }
    pub fn layer_stack(&self) -> &Arc<LayerStack> {
        &self.root
    }
    pub(crate) fn fallbacks(&self, vset: &str) -> &[String] {
        self.fallbacks.get(vset).map_or(&[], |v| v)
    }
    pub(crate) fn is_muted(&self, id: &str) -> bool {
        self.muted.contains(id)
    }
    pub fn includes_payload(&self, p: &Path) -> bool {
        match &self.payloads {
            Payloads::All => true,
            Payloads::None => false,
            Payloads::Matching(f) => f(p),
        }
    }

    /// The layer stack for a referenced layer. Expression variables flow from
    /// the referencing stack, so different referencers may need their own.
    pub(crate) fn stack_for(&self, layer: &Arc<Layer>, source: usize, from: &LayerStack) -> Arc<LayerStack> {
        let key = (Arc::as_ptr(layer) as usize, source);
        if let Some(s) = self.stacks.read().unwrap().get(&key) {
            return s.clone();
        }
        let id = self.next_id.fetch_add(1, Relaxed);
        let s = LayerStack::build(&self.store, layer, None, Some((&from.variables, source)), id, &self.muted);
        self.stacks.write().unwrap().entry(key).or_insert_with(|| Arc::new(s)).clone()
    }
    /// Every layer stack composed so far, the root's first.
    pub fn layer_stacks(&self) -> Vec<Arc<LayerStack>> {
        let mut v = vec![self.root.clone()];
        v.extend(self.stacks.read().unwrap().values().filter(|s| !Arc::ptr_eq(s, &self.root)).cloned());
        v
    }

    /// Whether a target authored in a class wrongly points out of the class at
    /// one of its instances.
    pub fn is_class_target_on_instance(&self, index: &PrimIndex, node: NodeId, authored: &Path, target: &Path) -> bool {
        let n = &index.nodes()[node];
        let class = index.graph.path_at_introduction(node);
        n.arc == ArcType::Inherit
            && !authored.has_prefix(&class)
            && self.prim_index(&target.prim_path()).nodes().iter().any(|t| {
                t.arc == ArcType::Inherit && Arc::ptr_eq(t.stack(), n.stack()) && t.path().has_prefix(&class)
            })
    }

    /// The composition result for a prim, computed on first use.
    pub fn prim_index(&self, path: &Path) -> Arc<PrimIndex> {
        if let Some(i) = self.indexes.read().unwrap().get(path) {
            return i.clone();
        }
        // Work down from the nearest known ancestor to keep the stack shallow.
        let missing: Vec<Path> = {
            let known = self.indexes.read().unwrap();
            path.ancestors().take_while(|p| !known.contains_key(*p)).cloned().collect()
        };
        for p in missing.iter().rev() {
            let (out, instanceable) = compute(self, p);
            let i = PrimIndex {
                path: p.clone(),
                graph: out.graph,
                instanceable,
                has_payloads: out.has_payloads,
                errors: out.errors,
            };
            self.indexes.write().unwrap().entry(p.clone()).or_insert_with(|| Arc::new(i));
        }
        self.indexes.read().unwrap()[path].clone()
    }
}

/// Add names from a site's children, layer by layer from the weakest.
fn add_names(n: &Node, field: &str, order: Option<&str>, names: &mut Vec<Token>, seen: &mut HashSet<Token>) {
    for l in n.stack().layers.iter().rev() {
        let Some(s) = l.data.spec(n.path()) else { continue };
        if let Some(Value::TokenVector(v)) = s.get(field) {
            names.extend(v.iter().filter(|t| seen.insert((*t).clone())).cloned());
        }
        if let Some(Value::TokenVector(v)) = order.and_then(|o| s.get(o)) {
            apply_order(names, v);
        }
    }
}

impl PrimIndex {
    /// An index without any opinions.
    pub fn empty(path: Path) -> Self {
        PrimIndex {
            path,
            graph: Graph { nodes: vec![] },
            instanceable: false,
            has_payloads: false,
            errors: vec![],
        }
    }
    /// Nodes from strongest to weakest.
    pub fn nodes(&self) -> &[Node] {
        &self.graph.nodes
    }
    /// Whether this prim shares its children with others that have the same
    /// arcs.
    pub fn is_instanceable(&self) -> bool {
        self.instanceable
    }
    /// Whether a node's opinions are part of what an instance shares.
    pub fn node_is_instanceable(&self, i: NodeId) -> bool {
        i != 0 && node_is_instanceable(&self.nodes()[i])
    }
    /// Every opinion site, strongest first: the node and a layer index within
    /// its stack.
    pub fn sites(&self) -> impl Iterator<Item = (NodeId, usize)> + '_ {
        self.nodes().iter().enumerate().filter(|(_, n)| n.has_specs && n.can_contribute()).flat_map(
            |(i, n)| {
                n.stack()
                    .layers
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| l.data.has_spec(n.path()))
                    .map(move |(k, _)| (i, k))
            },
        )
    }

    /// Names of child prims in order, and names that relocates forbid.
    pub fn child_names(&self) -> (Vec<Token>, BTreeSet<Token>) {
        let (mut names, mut seen, mut banned) = (vec![], HashSet::new(), BTreeSet::new());
        for (i, n) in self.nodes().iter().enumerate().rev() {
            if n.can_contribute() && (!self.instanceable || (i != 0 && node_is_instanceable(n))) {
                relocate_names(n, &mut names, &mut seen, &mut banned);
                add_names(n, PRIM_CHILDREN, Some(PRIM_ORDER), &mut names, &mut seen);
            }
        }
        names.retain(|n| !banned.contains(n));
        (names, banned)
    }
    pub fn property_names(&self) -> Vec<Token> {
        let (mut names, mut seen) = (vec![], HashSet::new());
        for n in self.nodes().iter().rev().filter(|n| n.can_contribute()) {
            add_names(n, PROPERTIES, None, &mut names, &mut seen);
        }
        names
    }

    /// Every opinion about a property, strongest first, as in
    /// [`PrimIndex::sites`]. Specs whose type disagrees with the strongest
    /// are left out and reported.
    pub fn property_sites(&self, name: &str, errors: &mut Vec<String>) -> Vec<(NodeId, usize)> {
        let mut ty = None;
        let mut v = vec![];
        for (i, n) in self.nodes().iter().enumerate().filter(|(_, n)| n.can_contribute() && n.has_specs) {
            let p = n.path().property(name);
            for (k, l) in n.stack().layers.iter().enumerate() {
                let Some(s) = l.data.spec(&p) else { continue };
                if *ty.get_or_insert(s.ty) == s.ty {
                    v.push((i, k));
                } else {
                    errors.push(format!("<{p}> in {} is of a different type", l.layer.display_name()));
                }
            }
        }
        v
    }

    /// Relationship targets or attribute connections, translated to this
    /// prim's namespace. `None` when nothing is authored.
    pub fn targets(&self, name: &str) -> Option<Targets> {
        self.targets_where(name, |_, _, _| true)
    }
    /// Like [`PrimIndex::targets`], keeping only those for which
    /// `accept(node, path in the node, path on this stage)` holds.
    pub fn targets_where(
        &self,
        name: &str,
        accept: impl Fn(NodeId, &Path, &Path) -> bool,
    ) -> Option<Targets> {
        let mut t = Targets::default();
        let mut authored = false;
        for (i, k) in self.property_sites(name, &mut vec![]).into_iter().rev() {
            let n = &self.nodes()[i];
            let s = n.stack().layers[k].data.spec(&n.path().property(name)).unwrap();
            let field = if s.ty == SpecType::Attribute { CONNECTION_PATHS } else { TARGET_PATHS };
            let Some(Value::PathListOp(op)) = s.get(field) else { continue };
            authored |= op.has_keys();
            if op.is_explicit {
                t.invalid.clear();
                t.deleted.clear();
            }
            let deleted: Vec<Path> =
                op.deleted.iter().map(|p| n.map_to_root.translate_to_target(p)).filter(|p| !p.is_empty()).collect();
            t.invalid.retain(|(_, p)| !deleted.contains(p));
            let mut op = op.clone();
            op.deleted.clear();
            let mut op = op.map(|p| {
                let r = n.map_to_root.translate_to_target(p);
                let ok = !r.is_empty() && accept(i, p, &r);
                if !ok {
                    t.invalid.push((p.clone(), r.clone()));
                }
                ok.then_some(r)
            });
            op.deleted.clone_from(&deleted);
            t.deleted.extend(deleted);
            op.apply(&mut t.paths);
        }
        authored.then_some(t)
    }
}

/// The composed targets of a relationship or connections of an attribute.
#[derive(Default, Debug)]
pub struct Targets {
    pub paths: Vec<Path>,
    /// Paths that some layer deletes.
    pub deleted: Vec<Path>,
    /// Targets that were dropped, as authored and as translated. The latter
    /// is empty when the target lies outside the scope of the arc.
    pub invalid: Vec<(Path, Path)>,
}

/// Account for prims that a node's relocates move into, out of or within it.
fn relocate_names(n: &Node, names: &mut Vec<Token>, seen: &mut HashSet<Token>, banned: &mut BTreeSet<Token>) {
    let stack = n.stack();
    if !stack.has_relocates() {
        return;
    }
    let name = |p: &Path| p.name_token();
    let children = |m: &BTreeMap<Path, Path>| -> Vec<(Path, Path)> {
        m.range(n.path().clone()..)
            .take_while(|(k, _)| k.has_prefix(n.path()))
            .filter(|(k, _)| k.parent() == *n.path())
            .map(|(a, b)| (a.clone(), b.clone()))
            .collect()
    };
    let mut moved: HashMap<Token, Option<Token>> = HashMap::new();
    for (from, to) in children(&stack.relocates) {
        moved.insert(name(&from), (to.parent() == *n.path()).then(|| name(&to)));
        banned.insert(name(&from));
    }
    let added: BTreeSet<Token> = children(&stack.relocates_inverse)
        .iter()
        .filter(|(to, from)| from.parent() != *n.path() && !seen.contains(&name(to)))
        .map(|(to, _)| name(to))
        .collect();
    if !moved.is_empty() {
        let mut kept = vec![];
        for t in names.drain(..) {
            match moved.get(&t) {
                None => kept.push(t),
                Some(to) => {
                    seen.remove(&t);
                    kept.extend(to.iter().filter(|x| seen.insert((*x).clone())).cloned());
                }
            }
        }
        *names = kept;
    }
    seen.extend(added.iter().cloned());
    names.extend(added);
}
