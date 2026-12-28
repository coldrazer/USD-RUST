//! Finding the value of an attribute or metadata field among all opinions.

use crate::clips::ClipSet;
use crate::schema::is_disallowed;
use crate::{map_longest, Interpolation, Prim, PrimData, Property, Stage, Time};
use oxusd_pcp::{ArcType, Node, PrimIndex};
use oxusd_sdf::keys::*;
use oxusd_sdf::pathexpr::Expr;
use oxusd_sdf::varexpr::evaluate_string;
use oxusd_sdf::{
    dictionary_cmp, normalize_asset_path, AssetPath, Layer, LayerOffset, Path, PathExpression, Spec, Specifier, TimeSamples,
    Token, Transform, Value, Variability,
};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Carries a value from the layer that authored it to the stage.
struct ToStage<'a> {
    stage: &'a Stage,
    node: &'a Node,
    layer: &'a Layer,
    offset: LayerOffset,
    /// Rewrites paths within a prototype; see [`Stage::prototype_map`].
    map: &'a [(Path, Path)],
    /// Anchor asset paths instead of resolving them.
    flatten: bool,
}
impl Transform for ToStage<'_> {
    fn offset(&self) -> LayerOffset {
        self.offset
    }
    fn asset(&self, a: &AssetPath) -> AssetPath {
        if a.path.is_empty() {
            return a.clone();
        }
        let Ok(p) = evaluate_string(&a.path, &self.node.stack().variables, &mut BTreeSet::new()) else {
            return a.clone();
        };
        let store = self.stage.store();
        if self.flatten {
            // Leave alone anything that the location of the layer does not
            // affect, such as a URI.
            let anchored = store.identifier(self.layer, &p);
            return if p.is_empty() || p.starts_with("anon:") || anchored == normalize_asset_path(&p) {
                a.clone()
            } else {
                AssetPath::new(anchored)
            };
        }
        let resolved = store.resolve_from(self.layer, &p).unwrap_or_default();
        // An expression that comes to nothing is reported as written.
        AssetPath { path: if p.is_empty() { a.path.clone() } else { p }, resolved }
    }
    fn expression(&self, e: &PathExpression) -> PathExpression {
        let map = |p: &Path| {
            let p = self.node.map_to_root.to_target(p);
            Some(map_longest(self.map, &p)).filter(|p| !p.is_empty())
        };
        match Expr::parse(&e.0) {
            Some(Some(x)) => PathExpression(x.map_paths(&map).map(|x| x.text()).unwrap_or_default()),
            _ => e.clone(),
        }
    }
}

/// Metadata that describes composition itself or holds values, and so is not
/// listed among a prim's or property's metadata.
fn is_private(field: &str) -> bool {
    matches!(
        field,
        INHERITS | RELOCATES | PAYLOAD | REFERENCES | SPECIALIZES | SUBLAYERS | SUBLAYER_OFFSETS
            | VARIANT_SELECTION | VARIANT_SET_NAMES | "clips" | "clipSets" | DEFAULT | TIME_SAMPLES | SPLINE
            | CONNECTION_PATHS | TARGET_PATHS | PRIM_CHILDREN | PROPERTIES | VARIANT_SET_CHILDREN
            | VARIANT_CHILDREN | CONNECTION_CHILDREN | TARGET_CHILDREN
    )
}

/// Opinions about a value gathered from strongest to weakest, until one of
/// them settles it.
#[derive(Default)]
struct Gather {
    partial: Option<Value>,
    done: bool,
}
impl Gather {
    fn add(&mut self, v: Value) {
        let v = match &self.partial {
            Some(p) => p.over(&v).unwrap_or(v),
            None => v,
        };
        self.done = !v.can_compose();
        self.partial = Some(v);
    }
    fn finish(self) -> Option<Value> {
        self.partial.map(Value::finish)
    }
}

/// Where a value comes from at an unspecified time.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Source {
    None,
    Fallback,
    Default,
    Samples,
    Clips,
    Spline,
}

enum Series {
    /// Up to two samples around the time asked about.
    Samples(Vec<(f64, Value)>),
    Final(Option<Value>),
}

impl Stage {
    /// Specs for a prim or property, strongest first.
    fn opinions<'a>(
        &self,
        index: &'a PrimIndex,
        property: Option<&'a Token>,
    ) -> impl Iterator<Item = (&'a Node, usize, &'a Spec)> + 'a {
        index.sites().filter_map(move |(i, k)| {
            let n = &index.nodes()[i];
            let d = &n.stack().layers[k].data;
            let s = match property {
                Some(p) => d.spec(&n.path().property(p.clone())),
                None => d.spec(n.path()),
            };
            Some((n, k, s?))
        })
    }

    fn lift(&self, v: &Value, n: &Node, layer: usize, map: &[(Path, Path)], flatten: bool) -> Value {
        let l = &n.stack().layers[layer];
        let offset = n.map_to_root.offset.compose(&l.offset);
        v.transform(&ToStage { stage: self, node: n, layer: &l.layer, offset, map, flatten })
            .unwrap_or_else(|| v.clone())
    }

    pub(crate) fn specifier_of(&self, index: &PrimIndex) -> Specifier {
        let mut result = Specifier::Over;
        for (i, k) in index.sites() {
            let n = &index.nodes()[i];
            match n.stack().layers[k].data.specifier(n.path()) {
                Some(Specifier::Def) => return Specifier::Def,
                Some(Specifier::Class) => {
                    // Inheriting from a class does not make a prim a class.
                    let mut up = Some(i);
                    let inherited = loop {
                        let Some(j) = up else { break false };
                        let m = &index.nodes()[j];
                        if m.arc == ArcType::Inherit && !m.due_to_ancestor {
                            break true;
                        }
                        up = m.parent;
                    };
                    if !inherited {
                        return Specifier::Class;
                    }
                    result = Specifier::Class;
                }
                _ => {}
            }
        }
        result
    }
    pub(crate) fn specifier(&self, d: &PrimData) -> Specifier {
        if d.index.path.is_root() || d.flags.prototype { Specifier::Def } else { self.specifier_of(&d.index) }
    }

    pub(crate) fn metadata_of(
        &self,
        prim: &Prim,
        property: Option<&Property>,
        field: &str,
        fallbacks: bool,
        flatten: bool,
    ) -> Option<Value> {
        let index = &prim.data.index;
        let definition = match property {
            Some(p) => p.definition(),
            None => prim.definition().metadata(),
        };
        let fallback = || definition.and_then(|s| s.get(field)).filter(|_| fallbacks);
        let name = property.map(|p| &p.name);
        // Every property spec counts as having an opinion about these.
        let weakest = |implied: Value| {
            self.opinions(index, name).last().map(|(_, _, s)| s.get(field).cloned().unwrap_or(implied))
        };
        let mut g = Gather::default();
        if prim.is_root() && property.is_none() {
            let n = &index.nodes()[0];
            let stack = n.stack();
            // Only the session layer and root layer themselves speak for the
            // stage, not their sublayers.
            for k in [0, stack.session_count] {
                if let Some(v) = stack.layers[k].data.field(n.path(), field).filter(|_| !g.done) {
                    g.add(self.lift(v, n, k, &[], flatten));
                }
            }
            return g.finish();
        }
        match (property, field) {
            (Some(p), TYPE_NAME | VARIABILITY) if p.is_attribute() => {
                if let Some(v) = definition.and_then(|s| s.get(field)) {
                    return Some(v.clone());
                }
                if field == VARIABILITY {
                    return weakest(Value::Variability(Variability::Varying));
                }
            }
            (Some(_), CUSTOM) => {
                return if definition.is_some() { Some(Value::Bool(false)) } else { weakest(Value::Bool(false)) };
            }
            (None, SPECIFIER) => return Some(Value::Specifier(self.specifier(prim.data))),
            (None, TYPE_NAME) => {
                return (!prim.data.type_name.is_empty()).then(|| Value::Token(prim.data.type_name.clone()));
            }
            _ => {}
        }
        let strongest_only = matches!(field, REFERENCES | INHERITS | SPECIALIZES | PAYLOAD);
        let map = self.prototype_map(prim);
        for (n, k, s) in self.opinions(index, name) {
            if let Some(v) = s.get(field) {
                g.add(self.lift(v, n, k, &map, flatten));
                if g.done || strongest_only {
                    return if strongest_only { g.partial } else { g.finish() };
                }
            }
        }
        if let Some(v) = fallback() {
            g.add(v.clone());
        }
        g.finish()
    }

    /// Every metadata field on a prim or property, in name order.
    pub(crate) fn all_metadata(
        &self,
        prim: &Prim,
        property: Option<&Property>,
        fallbacks: bool,
        flatten: bool,
    ) -> Vec<(Token, Value)> {
        let index = &prim.data.index;
        let mut names: Vec<Token> = vec![];
        let mut add = |s: &Spec| names.extend(s.fields.iter().map(|(k, _)| k.clone()).filter(|k| !is_private(k)));
        if prim.is_root() && property.is_none() {
            let stack = index.nodes()[0].stack();
            for k in [0, stack.session_count] {
                stack.layers[k].data.spec(&Path::root()).into_iter().for_each(&mut add);
            }
        } else {
            self.opinions(index, property.map(|p| &p.name)).for_each(|(_, _, s)| add(s));
            if fallbacks {
                let d = match property {
                    Some(p) => p.definition(),
                    None => prim.definition().metadata(),
                };
                // Some fields a schema gives only to be combined with authored
                // ones, not to be listed.
                names.extend(
                    d.into_iter().flat_map(|s| &s.fields).map(|(k, _)| k).filter(|k| !is_disallowed(k)).cloned(),
                );
            }
            let required: &[&str] = match property {
                None if prim.is_prototype() => &[],
                None => &[SPECIFIER],
                Some(p) if p.is_attribute() => &[CUSTOM, TYPE_NAME, VARIABILITY],
                _ => &[CUSTOM, VARIABILITY],
            };
            names.extend(required.iter().map(|f| Token::new(f)));
        }
        names.sort_by(|a, b| dictionary_cmp(a, b));
        names.dedup();
        names
            .into_iter()
            .filter_map(|n| self.metadata_of(prim, property, &n, fallbacks, flatten).map(|v| (n, v)))
            .collect()
    }

    // --- attribute values ---

    /// Visit the places an attribute can get values from, strongest first,
    /// until `f` returns true. The second argument is set for clips.
    fn visit<'a>(
        &self,
        attr: &'a Property,
        mut f: impl FnMut(&'a Node, usize, Option<&'a Spec>, Option<&'a Arc<ClipSet>>) -> bool,
    ) {
        let data = attr.prim.data;
        for n in data.index.nodes() {
            if !n.can_contribute() || (!n.has_specs && data.clips.is_empty()) {
                continue;
            }
            let p = n.path().property(attr.name.clone());
            let clips: Vec<&Arc<ClipSet>> = data.clips.iter().filter(|c| c.covers(n.stack(), &p)).collect();
            for (k, l) in n.stack().layers.iter().enumerate() {
                let spec = l.data.spec(&p);
                let mut opinion = false;
                if let Some(s) = spec {
                    if f(n, k, Some(s), None) {
                        return;
                    }
                    opinion = [TIME_SAMPLES, SPLINE, DEFAULT].iter().any(|f| s.get(f).is_some());
                }
                if !opinion {
                    for c in clips.iter().filter(|c| c.layer == k) {
                        if f(n, k, None, Some(c)) {
                            return;
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn value(&self, attr: &Property, time: Time) -> Option<Value> {
        let fallback = attr.definition().and_then(|s| s.get(DEFAULT)).filter(|v| !v.is_block());
        let map = self.prototype_map(&attr.prim);
        match time {
            Time::Default => self.default_value(attr, &map, false, fallback),
            Time::At(t) => self.value_at(attr, t, &map, fallback),
        }
    }

    pub(crate) fn default_value(
        &self,
        attr: &Property,
        map: &[(Path, Path)],
        flatten: bool,
        fallback: Option<&Value>,
    ) -> Option<Value> {
        let mut g = Gather::default();
        for (n, k, s) in self.opinions(&attr.prim.data.index, Some(&attr.name)) {
            match s.get(DEFAULT) {
                None | Some(Value::AnimationBlock) => continue,
                Some(Value::Block) => return g.finish(),
                Some(v) => g.add(self.lift(v, n, k, map, flatten)),
            }
            if g.done {
                return g.finish();
            }
        }
        if let Some(v) = fallback {
            g.add(v.clone());
        }
        g.finish()
    }

    fn value_at(&self, attr: &Property, t: f64, map: &[(Path, Path)], fallback: Option<&Value>) -> Option<Value> {
        let mode = self.options.interpolation;
        let mut samples = TimeSamples::default();
        let mut result: Option<Option<Value>> = None;
        // An animation block hides samples in weaker layers, not defaults.
        let mut no_animation = false;
        let mut blocked = false;
        // When only the later sample needs weaker opinions, look those up at
        // its time.
        let mut at: Option<f64> = None;
        let mut settled = false;
        self.visit(attr, |n, k, spec, clip| {
            let series = match (spec, clip) {
                (Some(s), _) => {
                    let o = n.map_to_root.offset.compose(&n.stack().layers[k].offset);
                    let local = o.inverse().apply(at.unwrap_or(t));
                    match (s.get(TIME_SAMPLES), s.get(SPLINE), s.get(DEFAULT)) {
                        (Some(Value::TimeSamples(v)), ..) if !no_animation && !v.0.is_empty() => {
                            let (i, j) = v.bracket(local).unwrap();
                            let one = i == j || mode == Interpolation::Held || (v.0[i].0 - v.0[j].0).abs() < 1e-6;
                            let pick = if one { vec![i] } else { vec![i, j] };
                            if v.0[i].1.is_block() {
                                Series::Samples(vec![])
                            } else {
                                let pick = pick.into_iter().map(|i| &v.0[i]).filter(|(_, v)| !v.is_block());
                                Series::Samples(
                                    pick.map(|(t, v)| (o.apply(*t), self.lift(v, n, k, map, false))).collect(),
                                )
                            }
                        }
                        (_, Some(Value::Spline(s)), _) if !no_animation => {
                            let v = s.eval_value(local);
                            Series::Final(v.map(|v| self.lift(&v, n, k, map, false)))
                        }
                        (.., Some(Value::Block)) => {
                            blocked = true;
                            return true;
                        }
                        (.., Some(Value::AnimationBlock)) => {
                            no_animation = true;
                            return false;
                        }
                        (.., Some(v)) => {
                            Series::Samples(vec![(f64::NEG_INFINITY, self.lift(v, n, k, map, false))])
                        }
                        _ => return false,
                    }
                }
                (_, Some(c)) if !no_animation => {
                    let p = n.path().property(attr.name.clone());
                    let local = c.offset.inverse().apply(t);
                    let lift = |v: &Value, t: f64| {
                        let layer = c.value_layer(&p, t);
                        v.transform(&ToStage { stage: self, node: n, layer, offset: c.offset, map, flatten: false })
                            .unwrap_or_else(|| v.clone())
                    };
                    if c.has_spline(&p) {
                        Series::Final(c.value(&p, local, mode).map(|v| lift(&v, local)))
                    } else {
                        let Some((l, u)) = c.bracket(&p, local) else { return false };
                        let one = mode == Interpolation::Held || (l - u).abs() < 1e-6;
                        let mut v = vec![];
                        if let Some(x) = c.value(&p, l, mode) {
                            v.push((c.offset.apply(l), lift(&x, l)));
                            if let Some(y) = c.value(&p, u, mode).filter(|_| !one) {
                                v.push((c.offset.apply(u), lift(&y, u)));
                            }
                        }
                        Series::Samples(v)
                    }
                }
                _ => return false,
            };
            match series {
                Series::Final(v) => {
                    if samples.0.is_empty() {
                        result = Some(v);
                    }
                    settled = true;
                }
                Series::Samples(v) => {
                    let (first, last) = (v.first(), v.last());
                    let lower = first.is_some_and(|x| x.1.can_compose());
                    let upper = last.is_some_and(|x| x.1.can_compose());
                    if !lower && upper && at.is_none() {
                        at = last.map(|x| x.0);
                    }
                    settled = !(lower || upper) || (at.is_some() && !upper);
                    samples = samples.over(&TimeSamples(v));
                    trim(&mut samples, t);
                    settled |= !samples.0.iter().any(|(_, v)| v.can_compose());
                }
            }
            settled
        });
        if let Some(r) = result {
            return r;
        }
        if !settled || blocked {
            if let Some(v) = fallback {
                samples = samples.over(&TimeSamples(vec![(f64::NEG_INFINITY, v.clone())]));
                trim(&mut samples, t);
            }
        }
        let mut v: Vec<(f64, Value)> = samples.0.into_iter().map(|(t, v)| (t, v.finish())).collect();
        if v.len() == 2 {
            let (t0, t1) = (v[0].0, v[1].0);
            if t0 < t1 && t != t0 && v[0].1.kind() == v[1].1.kind() {
                if let Some(r) = v[0].1.lerp(&v[1].1, (t - t0) / (t1 - t0)) {
                    return Some(r);
                }
            }
        }
        (!v.is_empty()).then(|| v.swap_remove(0).1)
    }

    /// Whether any opinion marks the property as custom. Built-in properties
    /// never are.
    pub(crate) fn is_custom(&self, p: &Property) -> bool {
        p.definition().is_none()
            && self
                .opinions(&p.prim.data.index, Some(&p.name))
                .any(|(_, _, s)| s.get(CUSTOM).and_then(Value::as_bool) == Some(true))
    }

    pub(crate) fn source(&self, attr: &Property) -> (Source, bool) {
        let mut source = Source::None;
        // Whether a default is an edit on top of weaker animation.
        let mut over_animation = false;
        let mut no_animation = false;
        let mut blocked = false;
        self.visit(attr, |_, _, spec, clip| {
            let mut found = |s: Source| {
                if source == Source::None {
                    source = s;
                    return s != Source::Default;
                }
                over_animation = s != Source::Default;
                over_animation
            };
            match (spec, clip) {
                (Some(s), _) => {
                    let sampled = matches!(s.get(TIME_SAMPLES), Some(Value::TimeSamples(v)) if !v.0.is_empty());
                    if sampled && !no_animation {
                        return found(Source::Samples);
                    }
                    if s.get(SPLINE).is_some() && !no_animation {
                        return found(Source::Spline);
                    }
                    match s.get(DEFAULT) {
                        Some(Value::Block) => {
                            blocked = true;
                            true
                        }
                        Some(Value::AnimationBlock) => {
                            no_animation = true;
                            false
                        }
                        Some(v) => found(Source::Default) || !v.can_compose(),
                        None => false,
                    }
                }
                (_, Some(_)) if !no_animation => found(Source::Clips),
                _ => false,
            }
        });
        if source == Source::None && attr.definition().is_some_and(|s| s.get(DEFAULT).is_some()) {
            source = Source::Fallback;
        }
        (source, over_animation)
    }
    pub(crate) fn has_authored_value(&self, attr: &Property) -> bool {
        attr.is_attribute() && !matches!(self.source(attr).0, Source::None | Source::Fallback)
    }
    pub(crate) fn might_vary(&self, attr: &Property) -> bool {
        match self.source(attr) {
            (_, true) => true,
            (Source::Samples, _) => self.sample_map(attr, false).0.len() > 1,
            (Source::Clips | Source::Spline, _) => true,
            _ => false,
        }
    }

    /// All time samples, composed, in stage time.
    pub(crate) fn sample_map(&self, attr: &Property, flatten: bool) -> TimeSamples {
        let map = self.prototype_map(&attr.prim);
        let mut samples = TimeSamples::default();
        let mut default: Option<Value> = None;
        let mut no_animation = false;
        let mut stop = false;
        let apply = |samples: &mut TimeSamples, default: &mut Option<Value>, v: Option<Value>, s: TimeSamples| -> bool {
            if let Some(v) = v {
                if samples.0.is_empty() {
                    *default = Some(default.as_ref().and_then(|d| d.over(&v)).unwrap_or(v));
                } else {
                    samples.0.iter_mut().for_each(|(_, x)| *x = x.over(&v).unwrap_or_else(|| x.clone()));
                }
            } else if let Some(d) = default.take() {
                samples.0 = s.0.into_iter().map(|(t, v)| (t, d.over(&v).unwrap_or(v))).collect();
                if samples.0.is_empty() {
                    *default = Some(d);
                }
            } else {
                *samples = samples.over(&s);
            }
            let open = if samples.0.is_empty() {
                default.as_ref().is_none_or(Value::can_compose)
            } else {
                samples.0.iter().any(|(_, v)| v.can_compose())
            };
            !open
        };
        self.visit(attr, |n, k, spec, clip| {
            stop = match (spec, clip) {
                (Some(s), _) => match (s.get(TIME_SAMPLES), s.get(SPLINE), s.get(DEFAULT)) {
                    (Some(v @ Value::TimeSamples(x)), ..) if !no_animation && !x.0.is_empty() => {
                        let Value::TimeSamples(x) = self.lift(v, n, k, &map, flatten) else { return false };
                        apply(&mut samples, &mut default, None, (*x).clone())
                    }
                    (_, Some(_), _) if !no_animation => true,
                    (.., Some(Value::Block)) => return true,
                    (.., Some(Value::AnimationBlock)) => {
                        no_animation = true;
                        false
                    }
                    (.., Some(v)) => {
                        let v = self.lift(v, n, k, &map, flatten);
                        apply(&mut samples, &mut default, Some(v), TimeSamples::default())
                    }
                    _ => false,
                },
                (_, Some(c)) if !no_animation => {
                    let p = n.path().property(attr.name.clone());
                    if c.has_spline(&p) {
                        return false;
                    }
                    let mut out = TimeSamples::default();
                    for t in c.times(&p) {
                        let v = match c.value(&p, t, self.options.interpolation) {
                            Some(v) => {
                                let layer = c.value_layer(&p, t);
                                let x = ToStage { stage: self, node: n, layer, offset: c.offset, map: &map, flatten };
                                v.transform(&x).unwrap_or(v)
                            }
                            None => Value::Block,
                        };
                        out.insert(c.offset.apply(t), v);
                    }
                    apply(&mut samples, &mut default, None, out)
                }
                _ => false,
            };
            stop
        });
        if !stop {
            if let Some(v) = attr.definition().and_then(|s| s.get(DEFAULT)) {
                apply(&mut samples, &mut default, Some(v.clone()), TimeSamples::default());
            }
        }
        samples.0.iter_mut().for_each(|(_, v)| *v = std::mem::replace(v, Value::Block).finish());
        samples
    }

    /// The attribute's spline, in stage time, if that is where it gets its
    /// value.
    pub(crate) fn spline(&self, attr: &Property) -> Option<Value> {
        let mut r = None;
        self.visit(attr, |n, k, spec, _| {
            if let Some(v) = spec.and_then(|s| s.get(SPLINE)) {
                r = Some(self.lift(v, n, k, &[], true));
            }
            r.is_some()
        });
        r
    }
}

/// Keep only the samples around `t`.
fn trim(s: &mut TimeSamples, t: f64) {
    if s.0.len() > 1 {
        let (i, j) = s.bracket(t).unwrap();
        s.0 = if i == j { vec![s.0[i].clone()] } else { vec![s.0[i].clone(), s.0[j].clone()] };
    }
}
