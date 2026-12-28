//! The composition graph of one prim: a tree of sites joined by arcs, kept in
//! strength order.

use crate::{LayerStack, MapFunction};
use oxusd_sdf::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

/// Arcs in strength order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum ArcType {
    Root,
    Inherit,
    Variant,
    Relocate,
    Reference,
    Payload,
    Specialize,
}
impl ArcType {
    pub fn name(self) -> &'static str {
        match self {
            ArcType::Root => "root",
            ArcType::Inherit => "inherit",
            ArcType::Variant => "variant",
            ArcType::Relocate => "relocate",
            ArcType::Reference => "reference",
            ArcType::Payload => "payload",
            ArcType::Specialize => "specialize",
        }
    }
    pub(crate) fn is_class(self) -> bool {
        matches!(self, ArcType::Inherit | ArcType::Specialize)
    }
}

/// A path within a layer stack.
#[derive(Clone, Debug)]
pub struct Site {
    pub stack: Arc<LayerStack>,
    pub path: Path,
}
impl PartialEq for Site {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.stack, &o.stack) && self.path == o.path
    }
}

pub type NodeId = usize;

pub struct Node {
    pub site: Site,
    pub arc: ArcType,
    pub parent: Option<NodeId>,
    /// The node that caused this one: its parent when the arc is authored,
    /// some other node when it is implied.
    pub origin: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub map_to_parent: MapFunction,
    pub map_to_root: MapFunction,
    /// Depth in namespace at which the arc was introduced.
    pub namespace_depth: i32,
    pub sibling: i32,
    pub has_specs: bool,
    pub inert: bool,
    pub culled: bool,
    pub(crate) elided: bool,
    pub(crate) has_clips: bool,
    /// Introduced by an arc on an ancestor prim.
    pub due_to_ancestor: bool,
    pub(crate) direct: bool,
    pub(crate) ancestral: bool,
    /// Path depth from which this node stopped contributing; 0 if it never
    /// did.
    pub(crate) restricted_depth: usize,
    /// Depth of the instance that seals this node; 0 if it is not sealed.
    pub(crate) sealed_depth: usize,
    /// Atomic because a nested build may set it on an enclosing graph that it
    /// only borrows.
    pub(crate) direct_duplicate: AtomicBool,
}

impl Clone for Node {
    fn clone(&self) -> Self {
        Node {
            site: self.site.clone(),
            arc: self.arc,
            parent: self.parent,
            origin: self.origin,
            children: self.children.clone(),
            map_to_parent: self.map_to_parent.clone(),
            map_to_root: self.map_to_root.clone(),
            namespace_depth: self.namespace_depth,
            sibling: self.sibling,
            has_specs: self.has_specs,
            inert: self.inert,
            culled: self.culled,
            elided: self.elided,
            has_clips: self.has_clips,
            due_to_ancestor: self.due_to_ancestor,
            direct: self.direct,
            ancestral: self.ancestral,
            restricted_depth: self.restricted_depth,
            sealed_depth: self.sealed_depth,
            direct_duplicate: AtomicBool::new(self.direct_duplicate.load(Relaxed)),
        }
    }
}

impl Node {
    fn new(site: Site) -> Self {
        Node {
            has_specs: site.stack.has_spec(&site.path),
            site,
            arc: ArcType::Root,
            parent: None,
            origin: None,
            children: vec![],
            map_to_parent: MapFunction::identity(),
            map_to_root: MapFunction::identity(),
            namespace_depth: 0,
            sibling: 0,
            inert: false,
            culled: false,
            elided: false,
            has_clips: false,
            due_to_ancestor: false,
            direct: false,
            ancestral: false,
            restricted_depth: 0,
            sealed_depth: 0,
            direct_duplicate: AtomicBool::new(false),
        }
    }
    pub fn path(&self) -> &Path {
        &self.site.path
    }
    pub fn stack(&self) -> &Arc<LayerStack> {
        &self.site.stack
    }
    pub fn can_contribute(&self) -> bool {
        !self.inert && !self.culled
    }
    fn record_restriction(&mut self, restricted: bool) {
        if !restricted && self.can_contribute() {
            self.restricted_depth = 0;
        } else if self.restricted_depth == 0 {
            self.restricted_depth = self.site.path.depth();
        }
    }
    pub(crate) fn set_inert(&mut self, v: bool) {
        if self.inert != v {
            self.inert = v;
            self.record_restriction(v);
        }
    }
    pub(crate) fn set_culled(&mut self, v: bool) {
        if self.culled != v {
            self.culled = v;
            self.record_restriction(v);
        }
    }
    pub(crate) fn is_direct_duplicate(&self) -> bool {
        self.direct_duplicate.load(Relaxed)
    }
}

/// Path elements, not counting variant selections.
pub(crate) fn plain_depth(p: &Path) -> i32 {
    if !p.has_variant_selection() {
        return p.depth() as i32;
    }
    p.ancestors().filter(|a| !a.is_root() && !a.is_variant_selection()).count() as i32
}

/// Everything known about an arc before its node exists.
#[derive(Clone)]
pub(crate) struct ArcInfo {
    pub ty: ArcType,
    pub parent: NodeId,
    pub origin: NodeId,
    pub map: MapFunction,
    pub sibling: i32,
    pub depth: i32,
}

#[derive(Clone)]
pub struct Graph {
    pub nodes: Vec<Node>,
}

impl Graph {
    pub(crate) fn new(site: Site) -> Self {
        Graph { nodes: vec![Node::new(site)] }
    }
    pub fn node(&self, i: NodeId) -> &Node {
        &self.nodes[i]
    }

    fn attach(&mut self, i: NodeId, a: &ArcInfo) {
        let to_root = self.nodes[a.parent].map_to_root.compose(&a.map);
        let n = &mut self.nodes[i];
        n.arc = a.ty;
        n.parent = Some(a.parent);
        n.origin = Some(a.origin);
        n.namespace_depth = a.depth;
        n.sibling = a.sibling;
        n.map_to_parent = a.map.clone();
        n.map_to_root = to_root;
    }
    pub(crate) fn insert(&mut self, site: Site, a: &ArcInfo) -> NodeId {
        let i = self.nodes.len();
        self.nodes.push(Node::new(site));
        self.attach(i, a);
        self.link(a.parent, i);
        i
    }
    /// Graft another prim's graph on as a child.
    pub(crate) fn insert_graph(&mut self, g: Graph, a: &ArcInfo) -> NodeId {
        let base = self.nodes.len();
        for mut n in g.nodes {
            n.parent = n.parent.map(|p| p + base);
            n.origin = n.origin.map(|o| o + base);
            n.children.iter_mut().for_each(|c| *c += base);
            self.nodes.push(n);
        }
        self.attach(base, a);
        let to_root = self.nodes[base].map_to_root.clone();
        for n in &mut self.nodes[base + 1..] {
            n.map_to_root = to_root.compose(&n.map_to_root);
        }
        self.link(a.parent, base);
        base
    }
    fn link(&mut self, parent: NodeId, child: NodeId) {
        let kids = &self.nodes[parent].children;
        let stronger = |k: &NodeId| self.compare_siblings(child, *k) < 0;
        let at = match kids.last() {
            Some(l) if stronger(l) => kids.iter().position(stronger).unwrap_or(kids.len()),
            _ => kids.len(),
        };
        self.nodes[parent].children.insert(at, child);
    }

    /// `start` and everything below it, strongest first.
    pub fn subtree(&self, start: NodeId) -> Vec<NodeId> {
        let mut out = vec![];
        let mut open = vec![start];
        while let Some(i) = open.pop() {
            out.push(i);
            open.extend(self.nodes[i].children.iter().rev());
        }
        out
    }

    pub(crate) fn depth_below_introduction(&self, i: NodeId) -> i32 {
        let n = &self.nodes[i];
        n.parent.map_or(0, |p| plain_depth(self.nodes[p].path()) - n.namespace_depth)
    }
    fn path_at_depth(&self, p: &Path, below: i32) -> Path {
        let mut p = p.clone();
        for _ in 0..below {
            while p.is_variant_selection() {
                p = p.parent();
            }
            p = p.parent();
        }
        p
    }
    /// The node's path on the prim where its arc was authored.
    pub fn path_at_introduction(&self, i: NodeId) -> Path {
        self.path_at_depth(self.nodes[i].path(), self.depth_below_introduction(i))
    }
    /// The path in the parent node where the arc was authored.
    pub fn intro_path(&self, i: NodeId) -> Path {
        match self.nodes[i].parent {
            Some(p) => self.path_at_depth(self.nodes[p].path(), self.depth_below_introduction(i)),
            None => Path::root(),
        }
    }

    /// Specializes nodes are copied to just below the root, since they are
    /// weaker than everything else. True for such copies.
    pub(crate) fn is_propagated_specializes(&self, i: NodeId) -> bool {
        let n = &self.nodes[i];
        n.arc == ArcType::Specialize
            && n.parent == Some(0)
            && n.origin.is_some_and(|o| self.nodes[o].site == n.site)
    }
    pub(crate) fn origin_root(&self, mut i: NodeId) -> (NodeId, usize) {
        let mut hops = 0;
        while let (Some(o), p) = (self.nodes[i].origin, self.nodes[i].parent) {
            if Some(o) == p {
                break;
            }
            i = o;
            hops += 1;
        }
        (i, hops)
    }

    /// The instance and class ends of a run of class arcs introduced at one
    /// depth.
    pub(crate) fn class_hierarchy_start(&self, i: NodeId) -> (NodeId, NodeId) {
        let unpropagate =
            |i: NodeId| if self.is_propagated_specializes(i) { self.nodes[i].origin.unwrap() } else { i };
        let mut instance = unpropagate(i);
        let mut class = instance;
        let depth = self.depth_below_introduction(instance);
        while self.nodes[instance].arc.is_class() && self.depth_below_introduction(instance) == depth {
            class = instance;
            instance = unpropagate(self.nodes[instance].parent.unwrap());
        }
        (instance, class)
    }

    // --- strength ordering ---

    /// Which of two nodes comes first in strength order.
    fn first_of(&self, a: NodeId, b: NodeId) -> i32 {
        for i in self.subtree(0) {
            if i == a {
                return -1;
            }
            if i == b {
                return 1;
            }
        }
        0
    }

    fn anchor_depth(&self, n: NodeId, origin_root: NodeId) -> i32 {
        let parent = self.nodes[n].parent.unwrap();
        // The new node is not linked in yet, so consider it explicitly.
        let siblings = self.nodes[parent].children.iter().copied().chain([n]);
        let roots: Vec<(NodeId, i32)> = siblings
            .filter(|&s| self.nodes[s].arc == ArcType::Specialize)
            .map(|s| (self.origin_root(s).0, self.nodes[s].namespace_depth))
            .collect();
        let mut depth = self.nodes[n].namespace_depth;
        let mut x = Some(origin_root);
        while let Some(i) = x {
            if let Some(d) = roots.iter().filter(|(r, _)| *r == i).map(|(_, d)| *d).min() {
                depth = d;
            }
            x = if self.is_propagated_specializes(i) { self.nodes[i].origin } else { self.nodes[i].parent };
        }
        depth
    }

    fn class_hierarchy_depth(&self, i: NodeId) -> i32 {
        let mut n = self.class_hierarchy_start(i).0;
        while self.nodes[n].arc == ArcType::Relocate {
            n = self.nodes[n].parent.unwrap();
        }
        self.nodes[self.origin_root(n).0].namespace_depth
    }

    /// Negative if `a` is stronger than its sibling `b`.
    pub(crate) fn compare_siblings(&self, a: NodeId, b: NodeId) -> i32 {
        if a == b {
            return 0;
        }
        let (x, y) = (&self.nodes[a], &self.nodes[b]);
        let sign = |o: std::cmp::Ordering| o as i32;
        if x.arc != y.arc {
            return sign(x.arc.cmp(&y.arc));
        }
        let (ao, bo) = (x.origin.unwrap(), y.origin.unwrap());
        if x.arc == ArcType::Specialize {
            let (ar, br) = (self.origin_root(a), self.origin_root(b));
            let (ad, bd) = (self.anchor_depth(a, ar.0), self.anchor_depth(b, br.0));
            if ad != bd {
                return sign(bd.cmp(&ad));
            }
            let authored = |n: &Node| n.origin == n.parent;
            let implied = |n: &Node| n.site != self.nodes[n.origin.unwrap()].site;
            let by_implied = |a: bool, b: bool| sign(b.cmp(&a));
            if ao == bo {
                if !authored(x) && !authored(y) {
                    return by_implied(implied(x), implied(y));
                }
            } else {
                if ar.0 != br.0 {
                    return self.first_of(ar.0, br.0);
                }
                let class_depth =
                    |n: &Node| if authored(n) { 0 } else { self.class_hierarchy_depth(n.origin.unwrap()) };
                let (ac, bc) = (class_depth(x), class_depth(y));
                if ac != bc {
                    return sign(ac.cmp(&bc));
                }
                if ar.1 != br.1 {
                    return sign(br.1.cmp(&ar.1));
                }
                let local = |n: &Node| Arc::ptr_eq(n.stack(), self.nodes[0].stack());
                if local(x) && local(y) && !authored(x) && !authored(y) && implied(x) != implied(y) {
                    return by_implied(implied(x), implied(y));
                }
                return self.first_of(ao, bo);
            }
        } else {
            if x.namespace_depth != y.namespace_depth {
                return sign(y.namespace_depth.cmp(&x.namespace_depth));
            }
            if ao != bo {
                let r = self.first_of(ao, bo);
                if r != 0 {
                    return r;
                }
            }
        }
        sign(x.sibling.cmp(&y.sibling))
    }

    /// Negative if `a` is stronger than `b`.
    pub(crate) fn compare(&self, a: NodeId, b: NodeId) -> i32 {
        if a == b {
            return 0;
        }
        let chain = |mut i: NodeId| {
            let mut v = vec![i];
            while let Some(p) = self.nodes[i].parent {
                v.push(p);
                i = p;
            }
            v.reverse();
            v
        };
        let (x, y) = (chain(a), chain(b));
        match x.iter().zip(&y).find(|(p, q)| p != q) {
            Some((p, q)) => self.compare_siblings(*p, *q),
            // One is an ancestor of the other, and ancestors are stronger.
            None => x.len().cmp(&y.len()) as i32,
        }
    }

    /// Remove culled nodes that nothing still refers to, and number the rest
    /// in strength order.
    pub(crate) fn finalize(&mut self) {
        let mut keep: Vec<bool> = self.nodes.iter().map(|n| !n.culled).collect();
        let mut changed = true;
        while std::mem::take(&mut changed) {
            for i in (0..keep.len()).rev() {
                if keep[i] {
                    for r in [self.nodes[i].parent, self.nodes[i].origin].into_iter().flatten() {
                        changed |= !std::mem::replace(&mut keep[r], true);
                    }
                }
            }
        }
        let order: Vec<NodeId> = self.subtree(0).into_iter().filter(|&i| keep[i]).collect();
        let mut index = vec![usize::MAX; keep.len()];
        for (new, &old) in order.iter().enumerate() {
            index[old] = new;
        }
        self.nodes = order
            .iter()
            .map(|&i| {
                let mut n = self.nodes[i].clone();
                n.parent = n.parent.map(|p| index[p]);
                n.origin = n.origin.map(|o| index[o]);
                n.children = n.children.iter().filter(|&&c| keep[c]).map(|&c| index[c]).collect();
                n
            })
            .collect();
    }
}
