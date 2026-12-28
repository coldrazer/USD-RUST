//! Builds a prim's composition graph. Work is a queue of tasks per node, and
//! the order in which tasks run is part of the format's semantics: variant
//! selections, for example, may come from any arc, so variants wait until all
//! other arcs are in place.

use crate::graph::{plain_depth, ArcInfo, ArcType, Graph, NodeId, Site};
use crate::stack::{time_codes_per_second, valid_offset};
use crate::{Cache, LayerStack, MapFunction};
use oxusd_sdf::keys::*;
use oxusd_sdf::varexpr::{evaluate_string, is_expression};
use oxusd_sdf::{LayerOffset, ListOp, Path, Payload, Reference, Value};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

/// Task kinds, as bits; lower bits run first.
mod task {
    pub const RELOCATIONS: u32 = 1;
    pub const IMPLIED_RELOCATIONS: u32 = 1 << 1;
    pub const REFERENCES: u32 = 1 << 2;
    pub const PAYLOADS: u32 = 1 << 3;
    pub const INHERITS: u32 = 1 << 4;
    pub const SPECIALIZES: u32 = 1 << 5;
    pub const IMPLIED_SPECIALIZES: u32 = 1 << 6;
    pub const IMPLIED_CLASSES: u32 = 1 << 7;
    pub const ANCESTRAL_VARIANT_SETS: u32 = 1 << 8;
    pub const ANCESTRAL_VARIANT_AUTHORED: u32 = 1 << 9;
    pub const ANCESTRAL_VARIANT_FALLBACK: u32 = 1 << 10;
    pub const ANCESTRAL_VARIANT_NONE: u32 = 1 << 11;
    pub const VARIANT_SETS: u32 = 1 << 12;
    pub const VARIANT_AUTHORED: u32 = 1 << 13;
    pub const VARIANT_FALLBACK: u32 = 1 << 14;
    pub const VARIANT_NONE: u32 = 1 << 15;
    pub const UNRESOLVED_PATH: u32 = 1 << 16;
    pub const ALL: u32 = !0;
    pub const EXPRESSED_ARCS: u32 = SPECIALIZES | INHERITS | PAYLOADS | REFERENCES | RELOCATIONS;
}

struct Task {
    ty: u32,
    node: NodeId,
    vset: Option<Vset>,
}
#[derive(Clone)]
struct Vset {
    path: Path,
    num: usize,
    name: String,
}

/// A graph under construction that is waiting on a nested one.
pub(crate) struct Frame<'a> {
    prev: Option<&'a Frame<'a>>,
    requested: Path,
    graph: &'a Graph,
    parent: NodeId,
    arc: &'a ArcInfo,
    skip_duplicates: bool,
}

/// A position that can walk up through enclosing frames.
#[derive(Clone, Copy)]
struct Cursor<'a> {
    graph: &'a Graph,
    node: NodeId,
    prev: Option<&'a Frame<'a>>,
}
impl<'a> Cursor<'a> {
    fn next(self) -> Option<Self> {
        match self.graph.nodes[self.node].parent {
            Some(p) => Some(Cursor { node: p, ..self }),
            None => self.next_frame(),
        }
    }
    fn next_frame(self) -> Option<Self> {
        self.prev.map(|f| Cursor { graph: f.graph, node: f.parent, prev: f.prev })
    }
    fn arc(self) -> ArcType {
        match (self.graph.nodes[self.node].arc, self.prev) {
            (ArcType::Root, Some(f)) => f.arc.ty,
            (a, _) => a,
        }
    }
}

pub(crate) struct Output {
    pub graph: Graph,
    pub has_payloads: bool,
    pub errors: Vec<String>,
}

#[derive(Clone, Copy)]
struct Mode {
    implied_specializes: bool,
    variants: bool,
    /// Whether opinions at the site itself count.
    contributes: bool,
}

struct ArcOptions {
    contributes: bool,
    ancestral: bool,
    skip_duplicates: bool,
    copy_flags: bool,
    tasks: u32,
}
impl Default for ArcOptions {
    fn default() -> Self {
        ArcOptions { contributes: true, ancestral: false, skip_duplicates: false, copy_flags: false, tasks: task::ALL }
    }
}

/// A reference or payload with everything needed to follow it.
struct Target {
    asset: String,
    prim_path: Path,
    offset: LayerOffset,
    /// Layer in the node's stack that authored it.
    layer: usize,
}

struct Indexer<'a> {
    cache: &'a Cache,
    out: Output,
    root_site: &'a Site,
    prev: Option<&'a Frame<'a>>,
    mode: Mode,
    tasks: Vec<Task>,
}

/// Compute the full graph for a prim in the cache's own layer stack.
pub(crate) fn compute(cache: &Cache, path: &Path) -> (Output, bool) {
    let site = Site { stack: cache.layer_stack().clone(), path: path.clone() };
    let mode = Mode { implied_specializes: true, variants: true, contributes: true };
    let mut out = build(cache, &site, &site, None, mode);
    cull(&mut out.graph, &site.stack);
    let instanceable = is_instanceable(&out.graph);
    out.graph.finalize();
    (out, instanceable)
}

fn build<'a>(cache: &'a Cache, site: &Site, root_site: &'a Site, prev: Option<&'a Frame<'a>>, mode: Mode) -> Output {
    let path = &site.path;
    if path.is_root() || path.is_variant_selection() {
        let mut graph = Graph::new(site.clone());
        let mut out = |mut graph: Graph| {
            graph.nodes[0].set_inert(!mode.contributes);
            Output { graph, has_payloads: false, errors: vec![] }
        };
        if path.is_root() {
            graph.nodes[0].set_inert(false);
            return Output { graph, has_payloads: false, errors: vec![] };
        }
        let mut ix = Indexer { cache, out: out(graph), root_site, prev, mode, tasks: vec![] };
        ix.run();
        return ix.out;
    }
    // Start from the parent prim's graph, since arcs apply to descendants.
    let mut out = if prev.is_none() {
        let parent = cache.prim_index(&path.parent());
        let mut graph = parent.graph.clone();
        if parent.instanceable {
            seal(&mut graph);
        }
        Output { graph, has_payloads: false, errors: vec![] }
    } else {
        let parent = Site { stack: site.stack.clone(), path: path.parent() };
        build(cache, &parent, root_site, prev, Mode { contributes: true, ..mode })
    };
    out.has_payloads = false;
    let name = path.name_token();
    for (i, n) in out.graph.nodes.iter_mut().enumerate() {
        n.site.path = n.site.path.child(name.clone());
        n.has_specs = n.has_specs && n.site.stack.has_spec(&n.site.path);
        if !n.inert && n.has_specs && !n.has_clips {
            n.has_clips = n.site.stack.has_field(&n.site.path, "clips");
        }
        if i != 0 {
            *n.direct_duplicate.get_mut() = false;
            n.due_to_ancestor = true;
            n.direct = false;
            n.ancestral = true;
        }
    }
    if !mode.contributes {
        out.graph.nodes[0].set_inert(true);
    }
    let mut ix = Indexer { cache, out, root_site, prev, mode, tasks: vec![] };
    if !ix.elide_if_prohibited() {
        ix.run();
    }
    ix.out
}

/// Prims beneath an instance only take opinions from the instance's arcs.
fn seal(g: &mut Graph) {
    let mut open = vec![0];
    while let Some(i) = open.pop() {
        let n = &mut g.nodes[i];
        if n.culled || (i != 0 && node_is_instanceable(n)) {
            continue;
        }
        n.set_inert(true);
        if n.sealed_depth == 0 {
            n.sealed_depth = n.site.path.strip_variants().depth();
        }
        open.extend(&g.nodes[i].children);
    }
}

pub(crate) fn node_is_instanceable(n: &crate::Node) -> bool {
    (n.direct || n.is_direct_duplicate()) && n.can_contribute() && n.has_specs
}

fn is_instanceable(g: &Graph) -> bool {
    let nodes = g.subtree(0);
    nodes.iter().any(|&i| i != 0 && node_is_instanceable(&g.nodes[i]))
        && nodes
            .iter()
            .map(|&i| &g.nodes[i])
            .filter(|n| n.can_contribute())
            .find_map(|n| n.stack().field(n.path(), "instanceable")?.as_bool())
            == Some(true)
}

/// Mark subtrees that hold no opinions, so that finalizing drops them.
fn cull(g: &mut Graph, root: &Arc<LayerStack>) {
    let order = g.subtree(0);
    let was: Vec<Option<usize>> =
        g.nodes.iter().map(|n| (n.culled && !n.elided).then_some(n.restricted_depth)).collect();
    for &i in order.iter().skip(1).rev() {
        if was[i].is_some() {
            g.nodes[i].set_culled(false);
        }
        let n = &g.nodes[i];
        let implied_from_below_root = || {
            // Inherits that may be implied to other prims must stay visible.
            if n.arc != ArcType::Inherit || !Arc::ptr_eq(n.stack(), root) {
                return false;
            }
            let o = if n.origin == n.parent { i } else { g.origin_root(i).0 };
            !g.path_at_introduction(o).is_root_prim()
        };
        let can = n.culled
            || (g.depth_below_introduction(i) != 0
                && !n.has_clips
                && !implied_from_below_root()
                && n.children.iter().all(|&c| g.nodes[c].culled)
                && !(n.has_specs && n.can_contribute()));
        if can {
            g.nodes[i].set_culled(true);
            if let Some(d) = was[i] {
                g.nodes[i].restricted_depth = d;
            }
        }
    }
}

/// Compose a list-valued field across a site's layers, weakest first.
fn compose_list<T: Clone + Eq + Hash>(
    s: &LayerStack,
    path: &Path,
    field: &str,
    pick: impl Fn(&Value) -> Option<&ListOp<T>>,
) -> Vec<T> {
    let mut v = vec![];
    for l in s.layers.iter().rev() {
        if let Some(op) = l.data.field(path, field).and_then(&pick) {
            op.apply(&mut v);
        }
    }
    v
}
fn compose_paths(s: &LayerStack, path: &Path, field: &str) -> Vec<Path> {
    compose_list(s, path, field, |v| match v {
        Value::PathListOp(o) => Some(o),
        _ => None,
    })
}

fn map_for_arc(source: &Path, target: &Path, stack: &LayerStack, offset: LayerOffset) -> MapFunction {
    let target = target.strip_variants();
    let m = MapFunction::new([(source.clone(), target.clone())], offset);
    stack.relocates_at(&target).map_or(m.clone(), |r| r.compose(&m))
}

impl<'a> Indexer<'a> {
    fn g(&self) -> &Graph {
        &self.out.graph
    }
    fn node(&self, i: NodeId) -> &crate::Node {
        &self.out.graph.nodes[i]
    }
    fn node_mut(&mut self, i: NodeId) -> &mut crate::Node {
        &mut self.out.graph.nodes[i]
    }
    fn error(&mut self, node: NodeId, msg: String) {
        let n = self.node(node);
        let m = format!("<{}> in {}: {msg}", n.path(), n.stack().root.display_name());
        self.out.errors.push(m);
    }

    fn run(&mut self) {
        let mut mask = task::ALL & !task::ANCESTRAL_VARIANT_SETS & !task::UNRESOLVED_PATH;
        if !self.mode.variants {
            mask &= !task::VARIANT_SETS;
        }
        self.add_tasks_recursively(0, mask);
        while let Some(t) = self.pop() {
            let n = t.node;
            match t.ty {
                task::RELOCATIONS => self.relocations(n),
                task::IMPLIED_RELOCATIONS => self.implied_relocations(n),
                task::REFERENCES => self.references(n),
                task::PAYLOADS => self.payloads(n),
                task::INHERITS => self.class_arcs(n, ArcType::Inherit, INHERITS),
                task::SPECIALIZES => self.class_arcs(n, ArcType::Specialize, SPECIALIZES),
                task::IMPLIED_SPECIALIZES => self.implied_specializes(n),
                task::IMPLIED_CLASSES => self.implied_classes(n),
                task::ANCESTRAL_VARIANT_SETS => self.ancestral_variant_sets(n),
                task::VARIANT_SETS => {
                    if self.node(n).can_contribute() {
                        let p = self.node(n).path().clone();
                        self.variant_sets_at(n, &p, task::VARIANT_AUTHORED);
                    }
                }
                task::ANCESTRAL_VARIANT_AUTHORED | task::VARIANT_AUTHORED => {
                    self.authored_variant(n, t.ty, t.vset.unwrap());
                }
                task::ANCESTRAL_VARIANT_FALLBACK | task::VARIANT_FALLBACK => {
                    self.fallback_variant(n, t.ty, t.vset.unwrap());
                }
                task::UNRESOLVED_PATH => self.unresolved_path(n),
                _ => {}
            }
        }
    }

    // --- the task queue ---

    fn push(&mut self, ty: u32, node: NodeId, vset: Option<Vset>) {
        let implied = ty == task::IMPLIED_CLASSES || ty == task::IMPLIED_SPECIALIZES;
        if !(implied && self.tasks.iter().any(|t| t.ty == ty && t.node == node)) {
            self.tasks.push(Task { ty, node, vset });
        }
    }

    fn pop(&mut self) -> Option<Task> {
        let ty = self.tasks.iter().map(|t| t.ty).min()?;
        let mut best: Option<usize> = None;
        for i in 0..self.tasks.len() {
            if self.tasks[i].ty == ty
                && best.is_none_or(|b| self.order(&self.tasks[i], &self.tasks[b]) == Ordering::Less)
            {
                best = Some(i);
            }
        }
        Some(self.tasks.remove(best.unwrap()))
    }

    fn order(&self, a: &Task, b: &Task) -> Ordering {
        let strength = || self.g().compare(a.node, b.node).cmp(&0);
        match a.ty {
            task::IMPLIED_CLASSES => {
                // Descendants go before their ancestors.
                let above = |x: NodeId, mut y: NodeId| {
                    while y != 0 && y != x {
                        y = self.node(y).parent.unwrap_or(0);
                    }
                    y == x && x != 0
                };
                if a.node == b.node {
                    Ordering::Equal
                } else if above(a.node, b.node) {
                    Ordering::Greater
                } else if above(b.node, a.node) {
                    Ordering::Less
                } else {
                    strength()
                }
            }
            _ => match (&a.vset, &b.vset) {
                (Some(_), Some(_)) if a.node != b.node => strength(),
                (Some(x), Some(y)) => (&x.path, x.num).cmp(&(&y.path, y.num)),
                _ => a.node.cmp(&b.node),
            },
        }
    }

    /// Which arcs are authored at a node's own site.
    fn scan(&self, i: NodeId) -> u32 {
        let n = self.node(i);
        let mut mask = task::ALL & !task::EXPRESSED_ARCS & !task::VARIANT_SETS;
        if !n.can_contribute() {
            return mask;
        }
        if n.stack().has_relocates() {
            mask |= task::RELOCATIONS;
        }
        if n.has_specs {
            for l in &n.stack().layers {
                let Some(s) = l.data.spec(n.path()) else { continue };
                for (k, _) in &s.fields {
                    mask |= match k.as_str() {
                        INHERITS => task::INHERITS,
                        VARIANT_SET_NAMES => task::VARIANT_SETS,
                        REFERENCES => task::REFERENCES,
                        PAYLOAD => task::PAYLOADS,
                        SPECIALIZES => task::SPECIALIZES,
                        _ => 0,
                    };
                }
            }
        }
        mask
    }
    /// Whether any ancestor within reach has variant sets.
    fn has_ancestral_variants(&self, i: NodeId) -> bool {
        let n = self.node(i);
        n.path()
            .parent()
            .ancestors()
            .take_while(|p| !p.is_root())
            .filter(|p| n.restricted_depth == 0 || p.depth() < n.restricted_depth)
            .any(|p| n.stack().has_field(p, VARIANT_SET_NAMES))
    }

    fn add_tasks_recursively(&mut self, i: NodeId, mask: u32) {
        for c in self.node(i).children.clone() {
            self.add_tasks_recursively(c, mask);
        }
        let mut mask = mask & self.scan(i);
        let arc = self.node(i).arc;
        if !matches!(arc, ArcType::Reference | ArcType::Payload) {
            mask &= !task::UNRESOLVED_PATH;
        }
        if arc != ArcType::Relocate {
            mask &= !task::IMPLIED_RELOCATIONS;
        }
        if mask & task::ANCESTRAL_VARIANT_SETS != 0 && !self.has_ancestral_variants(i) {
            mask &= !task::ANCESTRAL_VARIANT_SETS;
        }
        for t in [
            task::UNRESOLVED_PATH,
            task::VARIANT_SETS,
            task::ANCESTRAL_VARIANT_SETS,
            task::SPECIALIZES,
            task::INHERITS,
            task::PAYLOADS,
            task::REFERENCES,
            task::RELOCATIONS,
            task::IMPLIED_RELOCATIONS,
        ] {
            if mask & t != 0 {
                self.push(t, i, None);
            }
        }
    }

    fn add_tasks(&mut self, i: NodeId, mut mask: u32) {
        if mask & task::IMPLIED_CLASSES != 0 {
            if self.node(i).arc.is_class() {
                let b = self.implied_class_start(i);
                self.push(task::IMPLIED_CLASSES, b, None);
                if self.g().is_propagated_specializes(i) {
                    for c in self.node(i).children.clone() {
                        if self.node(c).arc.is_class() {
                            let b = self.implied_class_start(c);
                            self.push(task::IMPLIED_CLASSES, b, None);
                        }
                    }
                }
            } else if self.has_class_child(i) {
                self.push(task::IMPLIED_CLASSES, i, None);
            }
        }
        if mask & task::IMPLIED_SPECIALIZES != 0
            && self.mode.implied_specializes
            && self.g().subtree(i).iter().any(|&c| self.node(c).arc == ArcType::Specialize)
        {
            self.push(task::IMPLIED_SPECIALIZES, i, None);
        }
        if !self.mode.variants {
            mask &= !task::VARIANT_SETS;
        }
        if self.prev.is_some() {
            mask &= !task::UNRESOLVED_PATH;
        }
        self.add_tasks_recursively(i, mask);
    }

    /// A new variant may supply selections that others were waiting for.
    fn retry_variants(&mut self) {
        for t in &mut self.tasks {
            t.ty = match t.ty {
                task::VARIANT_FALLBACK | task::VARIANT_NONE => task::VARIANT_AUTHORED,
                task::ANCESTRAL_VARIANT_FALLBACK | task::ANCESTRAL_VARIANT_NONE => {
                    task::ANCESTRAL_VARIANT_AUTHORED
                }
                t => t,
            };
        }
    }

    // --- adding arcs ---

    fn inert_subtree(&mut self, i: NodeId) {
        for j in self.g().subtree(i) {
            self.node_mut(j).set_inert(true);
        }
    }

    fn cursor(&self, node: NodeId) -> Cursor<'_> {
        Cursor { graph: &self.out.graph, node, prev: self.prev }
    }

    fn makes_cycle(&self, parent: NodeId, origin: NodeId, ty: ArcType, site: &Site) -> bool {
        if ty == ArcType::Variant {
            return false;
        }
        if ty.is_class() && parent != origin {
            // Skip past class arcs; one implied to a relocated prim is fine.
            let mut c = Some(self.cursor(parent));
            while let Some(x) = c.filter(|x| x.arc().is_class()) {
                c = x.next();
            }
            if c.is_some_and(|x| x.arc() == ArcType::Relocate) {
                return false;
            }
        }
        let mut path = site.path.clone();
        let mut c = Some(self.cursor(parent));
        while let Some(x) = c {
            let mut n = Some(x.node);
            while let Some(i) = n {
                let s = &x.graph.nodes[i].site;
                if Arc::ptr_eq(&s.stack, &site.stack) && (s.path.has_prefix(&path) || path.has_prefix(&s.path)) {
                    return true;
                }
                n = x.graph.nodes[i].parent;
            }
            if let Some(f) = x.prev {
                path = f.requested.replace_prefix(x.graph.nodes[0].path(), &path);
            }
            c = x.next_frame();
        }
        false
    }

    /// Whether the site is already in the graph, here or in an enclosing
    /// frame. If it is there only by way of an ancestor and this arc is
    /// direct, note that on the existing nodes, since instancing cares.
    fn find_duplicate(&self, parent: NodeId, origin: NodeId, site: &Site, copy_flags: bool) -> bool {
        let mut site = site.clone();
        let mut direct = !copy_flags || self.node(origin).direct;
        let mut c = Some(self.cursor(parent));
        while let Some(x) = c {
            let requested = x.prev.map_or(&self.root_site.path, |f| &f.requested);
            let root = x.graph.nodes[0].path();
            direct &= root == requested;
            if let Some(dup) = x.graph.nodes.iter().position(|n| n.can_contribute() && n.site == site) {
                if direct && !x.graph.nodes[dup].direct {
                    for i in x.graph.subtree(dup) {
                        x.graph.nodes[i].direct_duplicate.store(true, Relaxed);
                    }
                    let mut changed = true;
                    while std::mem::take(&mut changed) {
                        for n in &x.graph.nodes {
                            if n.origin.is_some_and(|o| x.graph.nodes[o].is_direct_duplicate()) {
                                changed |= !n.direct_duplicate.swap(true, Relaxed);
                            }
                        }
                    }
                }
                return true;
            }
            if let Some(f) = x.prev {
                site.path = f.requested.replace_prefix(root, &site.path);
            }
            c = x.next_frame();
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn add_arc(
        &mut self,
        ty: ArcType,
        parent: NodeId,
        origin: NodeId,
        site: Site,
        map: MapFunction,
        sibling: usize,
        depth: Option<i32>,
        mut o: ArcOptions,
    ) -> Option<NodeId> {
        if self.node(origin).elided {
            return None;
        }
        let sealed_depth = self.node(if o.copy_flags { origin } else { parent }).sealed_depth;
        // A class outside the instance still applies to prims inside it.
        let outside = || {
            let p = self.node(parent).path().strip_variants();
            let instance = p.ancestors().find(|a| a.depth() <= sealed_depth).unwrap().clone();
            ty.is_class() && !site.path.strip_variants().has_prefix(&instance)
        };
        let sealed = sealed_depth != 0 && (o.copy_flags || !outside());
        if sealed {
            o.contributes = false;
            o.ancestral = false;
        }
        if self.makes_cycle(parent, origin, ty, &site) {
            self.error(parent, format!("{} arc to <{}> forms a cycle", ty.name(), site.path));
            return None;
        }
        o.skip_duplicates |= self.prev.is_some_and(|f| f.skip_duplicates);
        if o.skip_duplicates && o.contributes && self.find_duplicate(parent, origin, &site, o.copy_flags) {
            return None;
        }
        let depth = depth.unwrap_or_else(|| plain_depth(self.node(parent).path()));
        let info = ArcInfo { ty, parent, origin, map, sibling: sibling as i32, depth };
        let new = if o.ancestral {
            let frame = Frame {
                prev: self.prev,
                requested: site.path.clone(),
                graph: &self.out.graph,
                parent,
                arc: &info,
                skip_duplicates: o.skip_duplicates,
            };
            let mode = Mode { implied_specializes: false, variants: false, contributes: o.contributes };
            let child = build(self.cache, &site, self.root_site, Some(&frame), mode);
            self.out.errors.extend(child.errors);
            self.out.has_payloads |= child.has_payloads;
            self.out.graph.insert_graph(child.graph, &info)
        } else {
            let i = self.out.graph.insert(site, &info);
            let n = &mut self.out.graph.nodes[i];
            if !o.contributes {
                n.set_inert(true);
                n.restricted_depth = 1;
                if sealed {
                    n.sealed_depth = sealed_depth;
                }
            } else if n.has_specs {
                n.has_clips = n.site.stack.has_field(&n.site.path, "clips");
            }
            i
        };
        if o.copy_flags {
            let from = self.node(origin);
            let (a, b, c) = (from.due_to_ancestor, from.direct, from.ancestral);
            let n = self.node_mut(new);
            (n.due_to_ancestor, n.direct, n.ancestral) = (a, b, c);
        } else {
            let ancestral = self.node(parent).ancestral;
            let n = self.node_mut(new);
            (n.direct, n.ancestral) = (true, ancestral);
        }
        if o.ancestral && self.prev.is_none() {
            for i in self.g().subtree(new).into_iter().skip(1) {
                let p = self.node(self.node(i).parent.unwrap());
                let (d, a) = (p.direct, p.ancestral);
                let n = self.node_mut(i);
                n.direct |= d;
                n.ancestral |= a;
            }
        }
        let mut mask = o.tasks;
        if o.ancestral {
            mask &= !task::EXPRESSED_ARCS;
        } else {
            mask &= !task::IMPLIED_SPECIALIZES;
        }
        if !(self.mode.variants && o.ancestral) {
            mask &= !task::ANCESTRAL_VARIANT_SETS;
        }
        self.add_tasks(new, mask);
        if self.node(new).path().is_root() {
            self.inert_subtree(new);
        }
        Some(new)
    }

    // --- references and payloads ---

    fn targets<T: Clone + Eq + Hash>(
        &mut self,
        node: NodeId,
        field: &str,
        pick: impl Fn(&Value) -> Option<&ListOp<T>>,
        asset: impl Fn(&mut T) -> &mut String,
        parts: impl Fn(&T) -> (Path, LayerOffset),
    ) -> Vec<Target> {
        let stack = self.node(node).stack().clone();
        let path = self.node(node).path().clone();
        let mut v: Vec<T> = vec![];
        let mut from: HashMap<T, usize> = HashMap::new();
        for (i, l) in stack.layers.iter().enumerate().rev() {
            let Some(op) = l.data.field(&path, field).and_then(&pick) else { continue };
            let op = op.map(|r| {
                let mut r = r.clone();
                let a = asset(&mut r);
                if is_expression(a) {
                    match evaluate_string(a, &stack.variables, &mut BTreeSet::new()) {
                        Ok(s) if s.is_empty() => return None,
                        Ok(s) => *a = s,
                        Err(e) => {
                            self.error(node, format!("{field} {a}: {e}"));
                            return None;
                        }
                    }
                }
                if !a.is_empty() {
                    *a = self.cache.store().identifier(&l.layer, a);
                }
                from.insert(r.clone(), i);
                Some(r)
            });
            op.apply(&mut v);
        }
        v.iter_mut()
            .map(|r| {
                let layer = from[r];
                let (prim_path, offset) = parts(r);
                Target { asset: std::mem::take(asset(r)), prim_path, offset, layer }
            })
            .collect()
    }

    fn references(&mut self, node: NodeId) {
        if self.node(node).can_contribute() {
            let v = self.targets(
                node,
                REFERENCES,
                |v| if let Value::ReferenceListOp(o) = v { Some(o) } else { None },
                |r: &mut Reference| &mut r.asset,
                |r| (r.prim_path.clone(), r.offset),
            );
            self.follow(node, ArcType::Reference, v);
        }
    }

    fn payloads(&mut self, node: NodeId) {
        if !self.node(node).can_contribute() {
            return;
        }
        let v = self.targets(
            node,
            PAYLOAD,
            |v| if let Value::PayloadListOp(o) = v { Some(o) } else { None },
            |r: &mut Payload| &mut r.asset,
            |r| (r.prim_path.clone(), r.offset),
        );
        if v.is_empty() {
            return;
        }
        self.out.has_payloads = true;
        let p = self.payload_inclusion_path(node);
        if p.is_empty() || self.cache.includes_payload(&p) {
            self.follow(node, ArcType::Payload, v);
        }
    }

    /// The stage path that decides whether a node's payload is loaded.
    fn payload_inclusion_path(&self, node: NodeId) -> Path {
        fn to_parent(m: &MapFunction, ty: ArcType, p: &Path) -> Path {
            // Internal arcs also map everything to itself; look past that.
            if m.has_root_identity() && matches!(ty, ArcType::Reference | ArcType::Payload) {
                let mut pairs = m.source_to_target();
                pairs.remove(&Path::root());
                return MapFunction::new(pairs, m.offset).to_target(p);
            }
            m.to_target(p)
        }
        fn to_root(g: &Graph, node: NodeId, p: &Path) -> Path {
            let m = &g.nodes[node].map_to_root;
            let mut r = m.to_target(p);
            if r == *p && m.has_root_identity() {
                let mut i = node;
                while let (false, Some(up)) = (r.is_empty(), g.nodes[i].parent) {
                    r = to_parent(&g.nodes[i].map_to_parent, g.nodes[i].arc, &r);
                    i = up;
                }
            }
            r
        }
        let mut p = to_root(self.g(), node, &self.node(node).path().strip_variants());
        let mut f = self.prev;
        while let (false, Some(x)) = (p.is_empty(), f) {
            p = to_root(x.graph, x.parent, &to_parent(&x.arc.map, x.arc.ty, &p));
            f = x.prev;
        }
        p
    }

    fn follow(&mut self, node: NodeId, ty: ArcType, targets: Vec<Target>) {
        let stack = self.node(node).stack().clone();
        let path = self.node(node).path().clone();
        for (num, t) in targets.into_iter().enumerate() {
            let internal = t.asset.is_empty();
            let p = &t.prim_path;
            if !p.is_empty() && !(p.is_absolute() && p.is_prim() && !p.has_variant_selection()) {
                self.error(node, format!("{} to invalid prim path <{p}>", ty.name()));
                continue;
            }
            let src = &stack.layers[t.layer];
            let mut offset = t.offset;
            if !valid_offset(&offset) {
                self.error(node, format!("{} to <{p}> has an invalid layer offset", ty.name()));
                offset = LayerOffset::IDENTITY;
            } else if !internal {
                offset = src.offset.compose(&offset);
            }
            let (target_stack, layer) = if internal {
                (stack.clone(), stack.root.clone())
            } else {
                if self.cache.is_muted(&t.asset) {
                    self.error(node, format!("{} @{}@ is muted", ty.name(), t.asset));
                    continue;
                }
                let layer = match self.cache.store().open(&t.asset) {
                    Ok(l) => l,
                    Err(e) => {
                        self.error(node, format!("{}: {e}", ty.name()));
                        continue;
                    }
                };
                let s = self.cache.stack_for(&layer, stack.variables_source, &stack);
                let from = time_codes_per_second(&src.data);
                if from != s.time_codes_per_second {
                    offset.scale *= from / s.time_codes_per_second;
                }
                (s, layer)
            };
            let mut o = ArcOptions::default();
            let mut target = p.clone();
            if p.is_empty() {
                match layer.data().default_prim() {
                    Some(d) => target = d,
                    None => {
                        self.error(node, format!("{} to @{}@ has no default prim", ty.name(), layer.identifier));
                        if internal {
                            continue;
                        }
                        // Keep the layer visible as a dependency.
                        target = Path::root();
                        o.contributes = false;
                    }
                }
            }
            let mut map = map_for_arc(&target, &path, &stack, offset);
            if internal {
                map = map.add_root_identity();
            }
            o.ancestral = !target.is_root_prim();
            let site = Site { stack: target_stack, path: target };
            self.add_arc(ty, node, node, site, map, num, None, o);
        }
    }

    fn unresolved_path(&mut self, node: NodeId) {
        let below = self.g().depth_below_introduction(node) != 0;
        let found = self.g().subtree(node).iter().any(|&i| {
            let n = self.node(i);
            if below { n.stack().has_spec(&self.g().path_at_introduction(i)) } else { n.has_specs }
        });
        if !found {
            let n = self.node(node);
            let m = format!("unresolved {} to <{}> in {}", n.arc.name(), n.path(), n.stack().root.identifier);
            self.error(n.parent.unwrap(), m);
        }
    }

    // --- relocates ---

    fn elide(&mut self, node: NodeId) {
        for i in self.g().subtree(node) {
            let n = self.node_mut(i);
            n.set_culled(true);
            n.restricted_depth = 1;
            n.elided = true;
        }
    }

    fn relocations(&mut self, node: NodeId) {
        if !self.node(node).can_contribute() {
            return;
        }
        let stack = self.node(node).stack().clone();
        let Some(source) = stack.relocates_inverse.get(self.node(node).path()).cloned() else { return };
        // The relocated prim replaces whatever arcs put here, apart from
        // local variants.
        for c in self.node(node).children.clone() {
            if self.node(c).arc != ArcType::Variant {
                self.elide(c);
            }
        }
        let o = ArcOptions { contributes: false, ancestral: true, ..Default::default() };
        let site = Site { stack, path: source };
        let new = self.add_arc(ArcType::Relocate, node, node, site, MapFunction::identity(), 0, None, o);
        if let Some(new) = new {
            if self.node(new).stack().has_spec(self.node(new).path()) {
                self.error(new, "opinions at a relocation source are ignored".into());
            }
            let mut open = vec![new];
            while let Some(i) = open.pop() {
                for c in self.node(i).children.clone() {
                    let n = self.node(c);
                    if n.arc == ArcType::Relocate {
                        continue;
                    }
                    if n.can_contribute() && n.stack().relocates.contains_key(n.path()) {
                        self.elide(c);
                    } else {
                        open.push(c);
                    }
                }
            }
        }
        // Nodes implied by elided ones go too.
        loop {
            let hit: Vec<NodeId> = (0..self.g().nodes.len())
                .filter(|&i| !self.node(i).elided && self.node(i).origin.is_some_and(|o| self.node(o).elided))
                .collect();
            if hit.is_empty() {
                break;
            }
            hit.into_iter().for_each(|i| self.elide(i));
        }
    }

    fn implied_relocations(&mut self, node: NodeId) {
        if self.node(node).due_to_ancestor {
            return;
        }
        let Some(parent) = self.node(node).parent else { return };
        let Some(gp) = self.node(parent).parent else { return };
        let source = self.node(parent).map_to_parent.to_target(self.node(node).path());
        if source.is_empty()
            || self.node(gp).children.iter().any(|&c| {
                self.node(c).arc == ArcType::Relocate && *self.node(c).path() == source
            })
        {
            return;
        }
        let site = Site { stack: self.node(gp).stack().clone(), path: source };
        let o = ArcOptions { contributes: false, ..Default::default() };
        self.add_arc(ArcType::Relocate, gp, node, site, MapFunction::identity(), 0, None, o);
    }

    /// A prim that has been relocated away leaves nothing behind.
    fn elide_if_prohibited(&mut self) -> bool {
        let mut open = vec![0];
        while let Some(i) = open.pop() {
            let n = self.node(i);
            if n.culled {
                continue;
            }
            if !n.inert && n.stack().relocates.contains_key(n.path()) {
                if self.prev.is_some() {
                    self.error(i, "arc to a prim that has been relocated".into());
                }
                self.node_mut(0).set_inert(true);
                for c in self.node(0).children.clone() {
                    self.elide(c);
                }
                return true;
            }
            open.extend(n.children.iter().rev());
        }
        false
    }

    // --- inherits and specializes ---

    fn propagated(&self, i: NodeId) -> Option<NodeId> {
        if self.node(i).arc != ArcType::Specialize {
            return None;
        }
        self.node(0)
            .children
            .iter()
            .rev()
            .take_while(|&&c| self.node(c).arc == ArcType::Specialize)
            .find(|&&c| self.node(c).site == self.node(i).site && self.g().is_propagated_specializes(c))
            .copied()
    }
    fn has_class_child(&self, i: NodeId) -> bool {
        let i = self.propagated(i).unwrap_or(i);
        self.node(i).children.iter().any(|&c| self.node(c).arc.is_class())
    }
    fn implied_class_start(&self, i: NodeId) -> NodeId {
        let mut start = i;
        while self.node(start).arc.is_class() {
            let (instance, class) = self.g().class_hierarchy_start(start);
            start = instance;
            if self.node(instance).arc.is_class()
                && self.node(class).path().has_prefix(&self.g().path_at_introduction(instance))
            {
                break;
            }
        }
        start
    }

    fn class_arcs(&mut self, node: NodeId, ty: ArcType, field: &str) {
        if !self.node(node).can_contribute() {
            return;
        }
        let stack = self.node(node).stack().clone();
        let path = self.node(node).path().clone();
        for (num, p) in compose_paths(&stack, &path, field).into_iter().enumerate() {
            if !p.is_empty() && (!p.is_prim() || p.has_variant_selection()) {
                self.error(node, format!("{} from invalid prim path <{p}>", ty.name()));
                continue;
            }
            let map = map_for_arc(&p, &path, &stack, LayerOffset::IDENTITY).add_root_identity();
            self.class_arc(p, ty, node, node, map, num, None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn class_arc(
        &mut self,
        path: Path,
        ty: ArcType,
        parent: NodeId,
        origin: NodeId,
        map: MapFunction,
        num: usize,
        ignore: Option<Site>,
    ) -> Option<NodeId> {
        if path.is_empty() {
            return None;
        }
        let site = Site { stack: self.node(parent).stack().clone(), path };
        let existing = if self.cursor(parent).arc() != ArcType::Relocate {
            self.child_at(parent, &site)
        } else {
            // Relocated prims may inherit the same class from several depths.
            let depth = self.g().depth_below_introduction(origin);
            self.node(parent).children.iter().copied().find(|&c| {
                let n = self.node(c);
                n.arc == ty
                    && n.origin.is_some_and(|o| self.g().depth_below_introduction(o) == depth)
                    && n.map_to_parent == map
            })
        };
        if let Some(c) = existing {
            let stronger = ty == ArcType::Specialize
                && parent == 0
                && parent != origin
                && self.g().compare(origin, self.node(c).origin.unwrap()) < 0;
            if !stronger {
                return Some(c);
            }
            self.inert_subtree(c);
        }
        if ty == ArcType::Specialize && (parent != 0 || self.prev.is_some()) {
            // Leave an inert marker here; the opinions themselves belong at
            // the root, weaker than everything else.
            let o = ArcOptions { contributes: false, tasks: 0, ..Default::default() };
            let mark = self.add_arc(ty, parent, origin, site, map, num, None, o)?;
            if self.prev.is_none() && !self.is_relocates_marker(mark) {
                let new = self.propagate(mark)?;
                if self.node(new).origin != Some(mark) {
                    self.add_tasks(mark, task::IMPLIED_CLASSES);
                }
                return Some(new);
            }
            return Some(mark);
        }
        let contributes = site.path != *self.node(parent).path() && ignore.as_ref() != Some(&site);
        let o = ArcOptions {
            contributes,
            skip_duplicates: contributes,
            ancestral: contributes && !site.path.is_root_prim(),
            ..Default::default()
        };
        self.add_arc(ty, parent, origin, site, map, num, None, o)
    }

    fn child_at(&self, parent: NodeId, site: &Site) -> Option<NodeId> {
        self.node(parent).children.iter().copied().find(|&c| self.node(c).site == *site)
    }

    /// Imply class arcs across the arc above `node`: an instance of a
    /// referenced model also inherits from classes local to the referencing
    /// layer stack.
    fn implied_classes(&mut self, node: NodeId) {
        let Some(parent) = self.node(node).parent else { return };
        if self.has_class_child(node) {
            let transfer = self.node(node).map_to_parent.add_root_identity();
            self.imply_tree(parent, node, &transfer, true);
        }
    }
    fn imply_tree(&mut self, dest: NodeId, src: NodeId, transfer: &MapFunction, start: bool) {
        if self.node(dest).arc == ArcType::Relocate {
            let t = self.node(dest).map_to_parent.add_root_identity().compose(transfer);
            self.imply_tree(self.node(dest).parent.unwrap(), src, &t, start);
            self.push(task::IMPLIED_CLASSES, dest, None);
            return;
        }
        for c in self.node(self.propagated(src).unwrap_or(src)).children.clone() {
            if !self.node(c).arc.is_class() {
                continue;
            }
            if start
                && self.node(src).arc.is_class()
                && self.g().depth_below_introduction(c) >= self.g().depth_below_introduction(src)
            {
                continue;
            }
            let map = MapFunction::implied_class(transfer, &self.node(c).map_to_parent);
            let mut to = self.node(dest).children.iter().copied().find(|&d| {
                self.node(d).origin == Some(c) && !self.g().is_propagated_specializes(d)
            });
            if to.is_none() {
                let dest_path = self.node(dest).path();
                let mut p = transfer.to_target(&self.node(c).path().strip_variants());
                if let Some(v) = dest_path.ancestors().find(|a| a.is_variant_selection()) {
                    p = p.replace_prefix(&v.strip_variants(), v);
                }
                let n = self.node(c);
                let (ty, num, site) = (n.arc, n.sibling as usize, n.site.clone());
                to = self.class_arc(p, ty, dest, c, map, num, Some(site));
            }
            if let Some(to) = to.filter(|_| self.has_class_child(c)) {
                self.imply_tree(self.propagated(to).unwrap_or(to), c, transfer, false);
            }
        }
    }

    fn propagate(&mut self, src: NodeId) -> Option<NodeId> {
        if let Some(c) = self.child_at(0, &self.node(src).site) {
            return Some(c);
        }
        let n = self.node(src);
        let o = ArcOptions {
            skip_duplicates: true,
            ancestral: !n.path().is_root_prim(),
            copy_flags: true,
            ..Default::default()
        };
        let (ty, site, map, num) = (n.arc, n.site.clone(), n.map_to_root.clone(), n.sibling as usize);
        self.add_arc(ty, 0, src, site, map, num, None, o)
    }
    fn is_relocates_marker(&self, i: NodeId) -> bool {
        let n = self.node(i);
        n.parent.is_some_and(|p| {
            n.origin != Some(p) && self.node(p).arc == ArcType::Relocate && self.node(p).site == n.site
        })
    }
    fn implied_specializes(&mut self, node: NodeId) {
        if self.node(node).parent.is_some() {
            self.propagate_tree(node);
        }
    }
    fn propagate_tree(&mut self, node: NodeId) {
        if self.is_relocates_marker(node) {
            return;
        }
        if self.node(node).arc == ArcType::Specialize {
            self.propagate(node);
        }
        for c in self.node(node).children.clone() {
            self.propagate_tree(c);
        }
    }

    // --- variants ---

    fn reaches(&self, node: NodeId, p: &Path) -> bool {
        let d = self.node(node).restricted_depth;
        d == 0 || d > p.depth()
    }

    fn variant_sets_at(&mut self, node: NodeId, p: &Path, ty: u32) {
        let names = compose_list(self.node(node).stack(), p, VARIANT_SET_NAMES, |v| match v {
            Value::StringListOp(o) => Some(o),
            _ => None,
        });
        for (num, name) in names.into_iter().enumerate() {
            self.push(ty, node, Some(Vset { path: p.clone(), num, name }));
        }
    }
    fn ancestral_variant_sets(&mut self, node: NodeId) {
        let mut p = self.node(node).path().parent();
        while !p.is_root() && !p.is_empty() {
            if self.reaches(node, &p) {
                self.variant_sets_at(node, &p, task::ANCESTRAL_VARIANT_AUTHORED);
                if p.is_variant_selection() {
                    break;
                }
            }
            p = p.parent();
        }
    }

    fn authored_variant(&mut self, node: NodeId, ty: u32, v: Vset) {
        if self.reaches(node, &v.path) {
            match self.variant_selection(node, &v.path.strip_variants(), &v.name) {
                Some(sel) if !sel.is_empty() => self.add_variant(node, ty, &v, &sel),
                _ => self.push(ty << 1, node, Some(v)),
            }
        }
    }
    fn fallback_variant(&mut self, node: NodeId, ty: u32, v: Vset) {
        if self.reaches(node, &v.path) {
            let at = v.path.variant(v.name.as_str(), "");
            let stack = self.node(node).stack();
            let has = |s: &str| {
                stack.layers.iter().any(|l| l.data.tokens(&at, VARIANT_CHILDREN).iter().any(|t| t == s))
            };
            match self.cache.fallbacks(&v.name).iter().find(|s| has(s)).cloned() {
                Some(sel) => self.add_variant(node, ty, &v, &sel),
                None => self.push(ty << 1, node, Some(v)),
            }
        }
    }

    fn variant_selection(&mut self, node: NodeId, p: &Path, vset: &str) -> Option<String> {
        // Express the prim in the root node's namespace, or as near to it as
        // possible, and look for selections from there.
        let g = self.g();
        let (mut start, mut path) = (node, p.clone());
        if start != 0 {
            let r = g.nodes[node].map_to_root.to_target(p);
            if r.is_empty() {
                while let Some(up) = g.nodes[start].parent {
                    let r = g.nodes[start].map_to_parent.to_target(&path);
                    if r.is_empty() {
                        break;
                    }
                    (start, path) = (up, r);
                }
            } else {
                (start, path) = (0, r);
            }
            let at = g.path_at_introduction(start);
            if at.has_variant_selection() {
                path = path.replace_prefix(&at.strip_variants(), &at);
            }
        }
        // Strongest first, dropping subtrees where the prim has no equivalent.
        let mut reach: Vec<(NodeId, Path)> = vec![];
        let mut open = vec![(start, path)];
        while let Some((i, p)) = open.pop() {
            for &c in g.nodes[i].children.iter().rev() {
                let q = g.nodes[c].map_to_parent.to_source(&p);
                if !q.is_empty() {
                    open.push((c, q));
                }
            }
            reach.push((i, p));
        }
        // A variant already chosen for the same set elsewhere settles it.
        for (i, p) in &reach {
            if g.nodes[*i].arc == ArcType::Variant {
                let at = g.path_at_introduction(*i);
                if let Some((s, sel)) = at.variant_selection() {
                    if s == vset && at.prim_path() == *p {
                        return Some(sel.to_string());
                    }
                }
            }
        }
        let mut errors = vec![];
        let mut found = None;
        'nodes: for (i, p) in &reach {
            if !self.reaches(*i, p) {
                continue;
            }
            let n = &g.nodes[*i];
            let mut site = p.clone();
            if n.arc == ArcType::Variant {
                let v = g.path_at_introduction(*i);
                site = p.replace_prefix(&v.strip_variants(), &v);
            }
            for l in &n.stack().layers {
                let Some(Value::VariantSelections(m)) = l.data.field(&site, VARIANT_SELECTION) else { continue };
                let Some(s) = m.get(vset) else { continue };
                match evaluate_string(s, &n.stack().variables, &mut BTreeSet::new()) {
                    Ok(s) => {
                        found = Some(s);
                        break 'nodes;
                    }
                    Err(e) => errors.push((*i, format!("variant selection {s}: {e}"))),
                }
            }
        }
        for (i, e) in errors {
            self.error(i, e);
        }
        found
    }

    fn add_variant(&mut self, node: NodeId, ty: u32, v: &Vset, sel: &str) {
        let ancestral = ty < task::VARIANT_SETS;
        let stack = self.node(node).stack().clone();
        let at = v.path.variant(v.name.as_str(), sel);
        let mut o = ArcOptions::default();
        let mut path = at.clone();
        if ancestral {
            path = self.node(node).path().replace_prefix(&v.path, &at);
            o.ancestral = true;
            // Below a direct class arc the same opinions may already be here.
            let mut i = node;
            while i != 0 {
                let n = self.node(i);
                if n.arc.is_class() && !n.inert && self.g().depth_below_introduction(i) == 0 {
                    o.skip_duplicates = true;
                    break;
                }
                i = n.parent.unwrap();
            }
        }
        let depth = plain_depth(&v.path);
        let site = Site { stack: stack.clone(), path };
        let new = self.add_arc(ArcType::Variant, node, node, site, MapFunction::identity(), v.num, Some(depth), o);
        let pending = [VARIANT_SELECTION, REFERENCES, INHERITS, SPECIALIZES, PAYLOAD];
        if new.is_some() && pending.iter().any(|f| stack.has_field(&at, f)) {
            self.retry_variants();
        }
    }
}
