//! Namespace and time mapping across composition arcs (`PcpMapFunction`).

use oxusd_sdf::{LayerOffset, Path};
use std::collections::BTreeMap;
use std::sync::Arc;

type Pair = (Path, Path);

#[derive(Clone, PartialEq, Debug, Default)]
struct Pairs {
    /// `(source, target)` sorted by source depth, then source. An empty
    /// target blocks the source.
    pairs: Vec<Pair>,
    /// Whether `/` maps to `/`.
    root: bool,
}

/// A function from paths in one namespace to paths in another, with a time
/// offset alongside.
#[derive(Clone, Debug)]
pub struct MapFunction {
    /// Applied last to first. More than one entry arises only from relocates,
    /// whose maps must be applied in sequence rather than merged.
    maps: Vec<Arc<Pairs>>,
    deferred: bool,
    pub offset: LayerOffset,
}

fn sort(v: &mut [Pair]) {
    v.sort_by(|a, b| (a.0.depth(), &a.0, &a.1).cmp(&(b.0.depth(), &b.0, &b.1)));
}

/// The deepest source that is a prefix of `path`.
fn best_source(path: &Path, v: &[Pair], min: usize) -> Option<usize> {
    let end = v.partition_point(|p| p.0.depth() <= path.depth());
    for i in (0..end).rev() {
        if v[i].0.depth() < min {
            return None;
        }
        if path.has_prefix(&v[i].0) {
            return Some(i);
        }
    }
    None
}
fn best_target(path: &Path, v: &[Pair], min: usize) -> Option<usize> {
    let mut best = None;
    let mut depth = min;
    for (i, (_, t)) in v.iter().enumerate() {
        if t.depth() >= depth && path.has_prefix(t) {
            depth = t.depth();
            best = Some(i);
        }
    }
    best
}
/// Whether some other entry claims the mapped path more specifically, which
/// means the mapping would not be one-to-one.
fn has_better(target: &Path, v: &[Pair], chosen: Option<usize>, invert: bool) -> bool {
    let min = chosen.map_or(0, |i| if invert { v[i].0.depth() } else { v[i].1.depth() });
    let best = if invert { best_source(target, v, min) } else { best_target(target, v, min) };
    best.is_some() && best != chosen
}

fn redundant(i: usize, v: &[Pair]) -> bool {
    let (source, target) = &v[i];
    let parent = best_source(&source.parent(), v, 0);
    if target.is_empty() {
        let Some(p) = parent.filter(|&p| !v[p].1.is_empty()) else { return true };
        return has_better(&source.replace_prefix(&v[p].0, &v[p].1), v, parent, false);
    }
    if source.name() != target.name() {
        return false;
    }
    let Some(p) = parent.filter(|&p| !v[p].1.is_empty()) else { return false };
    let (ps, pt) = &v[p];
    if ps.is_root() && pt.is_root() && source == target {
        return true;
    }
    if target.depth() as i64 - pt.depth() as i64 != source.depth() as i64 - ps.depth() as i64 {
        return false;
    }
    let (mut s, mut t) = (source.parent(), target.parent());
    while s != *ps {
        if s.name() != t.name() {
            return false;
        }
        (s, t) = (s.parent(), t.parent());
    }
    *pt == t && !has_better(&target.parent(), v, parent, false)
}

/// Drop entries implied by others, and pull out the root identity.
fn canonicalize(mut v: Vec<Pair>) -> (Vec<Pair>, bool) {
    let mut i = 0;
    while i < v.len() {
        if redundant(i, &v) {
            v.remove(i);
        } else {
            i += 1;
        }
    }
    let root = v.first().is_some_and(|(s, t)| s.is_root() && t.is_root());
    if root {
        v.remove(0);
    }
    (v, root)
}

fn apply(path: &Path, m: &Pairs, invert: bool) -> Path {
    let v = &m.pairs;
    let best = if invert { best_target(path, v, 0) } else { best_source(path, v, 0) };
    let r = match best {
        None if m.root => path.clone(),
        None => return Path::EMPTY,
        Some(i) if invert => path.replace_prefix_keep_targets(&v[i].1, &v[i].0),
        Some(i) => path.replace_prefix_keep_targets(&v[i].0, &v[i].1),
    };
    if r.is_empty() || has_better(&r, v, best, invert) { Path::EMPTY } else { r }
}

fn compose_pairs(outer: &Pairs, inner: &Pairs) -> Pairs {
    let root = outer.root && inner.root;
    let mut v: Vec<Pair> = vec![];
    if root {
        v.push((Path::root(), Path::root()));
    }
    v.extend(inner.pairs.iter().map(|(s, t)| (s.clone(), apply(t, outer, false))));
    let n = v.len();
    for (s, t) in &outer.pairs {
        let source = apply(s, inner, true);
        if !source.is_empty() && !v[..n].iter().any(|(x, _)| *x == source) {
            v.push((source, t.clone()));
        }
    }
    sort(&mut v);
    Pairs { pairs: canonicalize(v).0, root }
}

fn invert_pairs(m: &Pairs) -> Pairs {
    let mut v: Vec<Pair> = m.pairs.iter().map(|(s, t)| (t.clone(), s.clone())).collect();
    sort(&mut v);
    Pairs { pairs: v, root: m.root }
}

impl MapFunction {
    fn from_pairs(p: Pairs, offset: LayerOffset) -> Self {
        MapFunction { maps: vec![Arc::new(p)], deferred: false, offset }
    }

    pub fn new(map: impl IntoIterator<Item = Pair>, offset: LayerOffset) -> Self {
        let mut v: Vec<Pair> = map.into_iter().collect();
        sort(&mut v);
        let (pairs, root) = canonicalize(v);
        Self::from_pairs(Pairs { pairs, root }, offset)
    }
    pub fn identity() -> Self {
        static I: std::sync::LazyLock<MapFunction> = std::sync::LazyLock::new(|| {
            MapFunction::from_pairs(Pairs { pairs: vec![], root: true }, LayerOffset::IDENTITY)
        });
        I.clone()
    }
    /// Mark this map to be applied on its own when composed with others.
    pub fn deferred(mut self) -> Self {
        self.deferred = !self.is_identity();
        self
    }

    pub fn is_identity(&self) -> bool {
        self.offset.is_identity() && self.is_identity_path_mapping()
    }
    pub fn is_identity_path_mapping(&self) -> bool {
        self.maps.iter().all(|m| m.pairs.is_empty() && m.root)
    }
    pub fn has_root_identity(&self) -> bool {
        self.maps.iter().all(|m| m.root)
    }
    fn normalized(&self) -> Arc<Pairs> {
        let mut it = self.maps.iter().rev();
        let mut n = it.next().cloned().unwrap_or_default();
        for m in it {
            n = Arc::new(compose_pairs(m, &n));
        }
        n
    }
    /// Every entry, including the root identity.
    pub fn source_to_target(&self) -> BTreeMap<Path, Path> {
        let n = self.normalized();
        let mut m: BTreeMap<Path, Path> = n.pairs.iter().cloned().collect();
        if n.root {
            m.insert(Path::root(), Path::root());
        }
        m
    }

    /// Map from the source namespace to the target, or the empty path when
    /// there is no counterpart.
    pub fn to_target(&self, p: &Path) -> Path {
        let mut p = p.clone();
        for m in self.maps.iter().rev() {
            p = apply(&p, m, false);
            if p.is_empty() {
                break;
            }
        }
        p
    }
    pub fn to_source(&self, p: &Path) -> Path {
        let mut p = p.clone();
        for m in &self.maps {
            p = apply(&p, m, true);
            if p.is_empty() {
                break;
            }
        }
        p
    }
    /// Like [`MapFunction::to_target`], also translating embedded targets.
    pub fn translate_to_target(&self, p: &Path) -> Path {
        self.translate(p, |m, p| m.to_target(p))
    }
    pub fn translate_to_source(&self, p: &Path) -> Path {
        self.translate(p, |m, p| m.to_source(p))
    }
    fn translate(&self, p: &Path, f: fn(&Self, &Path) -> Path) -> Path {
        let p = p.strip_variants();
        if self.is_identity() {
            return p;
        }
        let mut r = f(self, &p);
        let mut t = p.target_path();
        while !r.is_empty() && !t.is_empty() {
            let mapped = f(self, &t);
            if mapped.is_empty() {
                return Path::EMPTY;
            }
            r = r.replace_prefix(&t, &mapped);
            t = t.target_path();
        }
        r
    }

    /// `self` after `inner`.
    pub fn compose(&self, inner: &MapFunction) -> MapFunction {
        if self.is_identity() {
            return inner.clone();
        }
        if inner.is_identity() {
            return self.clone();
        }
        let offset = self.offset.compose(&inner.offset);
        if !self.deferred && !inner.deferred {
            return Self::from_pairs(compose_pairs(&self.maps[0], &inner.maps[0]), offset);
        }
        let maps = self.maps.iter().chain(&inner.maps).cloned().collect();
        MapFunction { maps, deferred: true, offset }
    }
    pub fn inverse(&self) -> MapFunction {
        MapFunction {
            maps: self.maps.iter().rev().map(|m| Arc::new(invert_pairs(m))).collect(),
            deferred: self.deferred,
            offset: self.offset.inverse(),
        }
    }
    pub fn add_root_identity(&self) -> MapFunction {
        if self.has_root_identity() {
            return self.clone();
        }
        let mut m = self.source_to_target();
        m.insert(Path::root(), Path::root());
        MapFunction::new(m, self.offset)
    }

    /// The map for a class arc carried across another arc: conceptually
    /// `transfer * class * inverse(transfer)`.
    pub fn implied_class(transfer: &MapFunction, class: &MapFunction) -> MapFunction {
        if transfer.is_identity() || class.is_identity() {
            return class.clone();
        }
        let (tf, cl) = (transfer.normalized(), class.normalized());
        let mut v: Vec<Pair> = vec![(Path::root(), Path::root())];
        for (s, t) in &cl.pairs {
            let source = apply(s, &tf, false);
            if !source.is_empty() {
                v.push((source, apply(t, &tf, false)));
            }
        }
        for (ts, tt) in &tf.pairs {
            for (cs, ct) in &cl.pairs {
                if ts == ct || !ts.has_prefix(ct) {
                    continue;
                }
                let source = ts.replace_prefix(ct, cs);
                if apply(&source, &cl, false) != *ts {
                    continue;
                }
                let source = apply(&source, &tf, false);
                if !source.is_empty() {
                    v.push((source, tt.clone()));
                }
            }
        }
        sort(&mut v);
        Self::from_pairs(Pairs { pairs: canonicalize(v).0, root: true }, class.offset)
    }
}

impl PartialEq for MapFunction {
    fn eq(&self, o: &Self) -> bool {
        self.offset == o.offset && self.normalized() == o.normalized()
    }
}

impl std::fmt::Display for MapFunction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.offset.is_identity() {
            write!(f, "(offset={}, scale={}) ", self.offset.offset, self.offset.scale)?;
        }
        let v: Vec<String> =
            self.source_to_target().iter().map(|(s, t)| format!("{s} -> {t}")).collect();
        f.write_str(&v.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(v: &[(&str, &str)]) -> MapFunction {
        MapFunction::new(v.iter().map(|(a, b)| (Path::new(a), Path::new(b))), LayerOffset::IDENTITY)
    }

    #[test]
    fn mapping_is_one_to_one() {
        // As with a reference that brings /Model in at /World/M.
        let m = map(&[("/Model", "/World/M")]);
        assert_eq!(m.to_target(&Path::new("/Model/a.x")), Path::new("/World/M/a.x"));
        assert!(m.to_target(&Path::new("/Other")).is_empty());
        assert_eq!(m.to_source(&Path::new("/World/M/b")), Path::new("/Model/b"));
        // A root identity must not alias what the arc already claims.
        let m = map(&[("/", "/"), ("/Class", "/Inst")]);
        assert!(m.to_target(&Path::new("/Inst")).is_empty());
        assert_eq!(m.to_target(&Path::new("/Free")), Path::new("/Free"));
    }

    #[test]
    fn compose_matches_sequential_application() {
        let a = map(&[("/A", "/X/A"), ("/A/b", "/X/c")]);
        let b = map(&[("/M", "/A"), ("/M/n", "/A/q")]);
        let c = a.compose(&b);
        for p in ["/M", "/M/b", "/M/n", "/M/q", "/M/z", "/Z"] {
            let p = Path::new(p);
            assert_eq!(c.to_target(&p), a.to_target(&b.to_target(&p)), "{p}");
        }
    }

    #[test]
    fn canonical_form() {
        assert_eq!(map(&[("/A", "/B"), ("/A/x", "/B/x")]), map(&[("/A", "/B")]));
        assert_eq!(map(&[("/", "/"), ("/A", "/A")]), MapFunction::identity());
    }
}
