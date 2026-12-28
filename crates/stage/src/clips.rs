//! Value clips: animation split over a sequence of layers, with a mapping
//! from stage time to time within each.

use crate::{Interpolation, Stage};
use oxusd_pcp::{LayerStack, PrimIndex};
use oxusd_sdf::keys::*;
use oxusd_sdf::varexpr::evaluate_string;
use oxusd_sdf::{bracket, Dict, Duration, Layer, LayerData, LayerOffset, Path, TimeCode, TimeSamples, Token, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// `external` is time on the stage, `internal` time in the clip.
#[derive(Clone, Copy, Debug)]
struct Mapping {
    external: f64,
    internal: f64,
    /// The mapping jumps between this entry and the next.
    jump: bool,
}

struct Clip {
    layer: Arc<Layer>,
    data: Arc<LayerData>,
    /// Start as authored; the first clip also covers all earlier times.
    authored_start: f64,
    start: f64,
    end: f64,
}

pub(crate) struct ClipSet {
    pub stack: Arc<LayerStack>,
    /// Prim, in the stack's namespace, that the clips were authored on.
    pub prim: Path,
    pub layer: usize,
    pub offset: LayerOffset,
    clip_prim: Path,
    manifest: Clip,
    clips: Vec<Clip>,
    times: Vec<Mapping>,
    interpolate_missing: bool,
}

/// One named entry of the `clips` dictionary while it is being composed.
#[derive(Default, Clone)]
struct Definition {
    info: Dict,
    anchor: Option<Anchor>,
}
#[derive(Clone)]
struct Anchor {
    stack: Arc<LayerStack>,
    prim: Path,
    layer: usize,
    order: usize,
    offset_layer: usize,
    times_layer: usize,
    offset: LayerOffset,
    times_offset: LayerOffset,
}

fn over(strong: &Dict, weak: &Dict) -> Dict {
    match Value::Dictionary(strong.clone()).over(&Value::Dictionary(weak.clone())) {
        Some(Value::Dictionary(d)) => d,
        _ => strong.clone(),
    }
}
fn pairs(d: &Dict, k: &str) -> Option<Vec<[f64; 2]>> {
    match d.get(k)? {
        Value::Vec2dArray(v) => Some(v.to_vec()),
        _ => None,
    }
}
/// Retime stage times authored in one layer to go with those of another.
fn shift(times: &mut [[f64; 2]], a: &Anchor) {
    for t in times {
        t[0] = a.times_offset.apply(a.offset.inverse().apply(t[0]));
    }
}

fn definitions(index: &PrimIndex) -> Vec<Definition> {
    let mut all: BTreeMap<String, Definition> = BTreeMap::new();
    for n in index.nodes().iter().filter(|n| n.can_contribute() && n.has_specs) {
        let stack = n.stack();
        let mut here: BTreeMap<String, Definition> = BTreeMap::new();
        let mut names: Vec<String> = vec![];
        for (i, l) in stack.layers.iter().enumerate().rev() {
            for (name, v) in l.data.dict(n.path(), "clips").into_iter().flatten() {
                let Value::Dictionary(info) = v else { continue };
                if name.is_empty() {
                    continue;
                }
                let c = here.entry(name.clone()).or_default();
                if matches!(info.get("assetPaths"), Some(Value::AssetArray(_)))
                    || matches!(info.get("templateAssetPath"), Some(Value::String(_)))
                {
                    c.anchor = Some(Anchor {
                        stack: stack.clone(),
                        prim: n.path().clone(),
                        layer: i,
                        order: 0,
                        offset_layer: i,
                        times_layer: i,
                        offset: LayerOffset::IDENTITY,
                        times_offset: LayerOffset::IDENTITY,
                    });
                }
                if let Some(a) = &mut c.anchor {
                    if pairs(info, "active").is_some() && !c.info.contains_key("templateAssetPath") {
                        a.offset_layer = i;
                    }
                    if pairs(info, "times").is_some() {
                        a.times_layer = i;
                    }
                }
                c.info = over(info, &c.info);
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
            if let Some(Value::StringListOp(op)) = l.data.field(n.path(), "clipSets") {
                op.apply(&mut names);
            }
        }
        here.retain(|k, _| names.contains(k));
        for (name, mut c) in here {
            if let Some(a) = &mut c.anchor {
                a.order = names.iter().position(|n| *n == name).unwrap();
                let offset = |i: usize| n.map_to_root.offset.compose(&stack.layers[i].offset);
                a.offset = offset(a.offset_layer);
                if a.offset_layer != a.times_layer {
                    a.times_offset = offset(a.times_layer);
                    if let Some(mut t) = pairs(&c.info, "times") {
                        shift(&mut t, a);
                        c.info.insert("times".into(), Value::Vec2dArray(Arc::new(t)));
                    }
                }
            }
            let d = all.entry(name).or_default();
            if d.anchor.is_none() {
                d.anchor = c.anchor;
            }
            d.info = over(&d.info, &c.info);
        }
    }
    let mut v: Vec<Definition> = all.into_values().filter(|d| d.anchor.is_some()).collect();
    v.sort_by_key(|d| d.anchor.as_ref().unwrap().order);
    v
}

/// Expand a template such as `clip.###.usd` over a range of times.
fn expand(stage: &Stage, d: &Definition) -> Option<(Vec<String>, Vec<[f64; 2]>, Vec<[f64; 2]>)> {
    let a = d.anchor.as_ref().unwrap();
    let num = |k: &str| d.info.get(k).and_then(Value::as_f64);
    let template = d.info.get("templateAssetPath")?.as_str()?;
    let (stride, start, end) = (num("templateStride")?, num("templateStartTime")?, num("templateEndTime")?);
    let active_offset = num("templateActiveOffset");
    if stride <= 0.0 || start > end || active_offset.is_some_and(|o| o.abs() > stride) {
        return None;
    }
    let (template, args) = template.find(":SDF_FORMAT_ARGS:").map_or((template, ""), |i| template.split_at(i));
    let (dir, base) = template.rfind('/').map_or(("", template), |i| template.split_at(i + 1));
    let mut parts: Vec<String> = base.split('.').filter(|p| !p.is_empty()).map(String::from).collect();
    let hashes: Vec<usize> =
        (0..parts.len()).filter(|&i| parts[i].bytes().all(|c| c == b'#')).collect();
    if !(hashes.len() == 1 || (hashes.len() == 2 && hashes[1] == hashes[0] + 1)) {
        return None;
    }
    let widths: Vec<usize> = hashes.iter().map(|&i| parts[i].len()).collect();
    // Work in fixed point so that fractional strides do not drift.
    const SCALE: f64 = 10000.0;
    let (mut assets, mut times, mut active) = (vec![], vec![], vec![]);
    let lead = active_offset.map(|o| o.abs() * SCALE);
    if let Some(o) = lead {
        let t = (start * SCALE - o) / SCALE;
        times.push([t, t]);
    }
    let layer = &a.stack.layers[a.layer].layer;
    let mut p = start * SCALE;
    while p <= end * SCALE {
        let t = p / SCALE;
        parts[hashes[0]] = format!("{:0w$}", t as i64, w = widths[0]);
        if hashes.len() == 2 {
            let s = format!("{t:.w$}", w = widths[1]);
            parts[hashes[1]] = s.split_once('.').map_or(String::new(), |x| x.1.into());
        }
        let file = format!("{dir}{}", parts.join("."));
        if stage.store().resolve_from(layer, &file).is_some() {
            active.push([active_offset.map_or(t, |o| (p + o * SCALE) / SCALE), assets.len() as f64]);
            assets.push(file + args);
            times.push([t, t]);
        }
        p += stride * SCALE;
    }
    if let Some(o) = lead {
        let t = (end * SCALE + o) / SCALE;
        times.push([t, t]);
    }
    if a.offset_layer != a.times_layer {
        shift(&mut times, a);
    }
    Some((assets, times, active))
}

impl ClipSet {
    /// Collect the clip sets authored on a prim, ahead of inherited ones.
    pub fn add_from(stage: &Stage, index: &PrimIndex, clips: &mut Vec<Arc<ClipSet>>) {
        if !index.nodes().iter().any(|n| n.can_contribute() && n.stack().has_field(n.path(), "clips")) {
            return;
        }
        let new: Vec<Arc<ClipSet>> =
            definitions(index).iter().filter_map(|d| ClipSet::new(stage, d)).map(Arc::new).collect();
        clips.splice(0..0, new);
    }

    fn new(stage: &Stage, d: &Definition) -> Option<ClipSet> {
        let a = d.anchor.as_ref()?;
        let (assets, times, active) = match d.info.get("assetPaths") {
            Some(Value::AssetArray(v)) => (
                v.iter().map(|a| a.path.clone()).collect(),
                pairs(&d.info, "times").unwrap_or_default(),
                pairs(&d.info, "active")?,
            ),
            _ => expand(stage, d)?,
        };
        let clip_prim = Path::parse(d.info.get("primPath")?.as_str()?)?;
        if !clip_prim.is_absolute() || !clip_prim.is_prim() || assets.iter().any(String::is_empty) {
            return None;
        }
        let source = &a.stack.layers[a.layer].layer;
        let open = |path: &str, start: f64| -> Clip {
            // A missing clip counts as an empty one.
            let layer = evaluate_string(path, &a.stack.variables, &mut BTreeSet::new())
                .and_then(|p| stage.store().open(&stage.store().identifier(source, &p)))
                .unwrap_or_else(|_| Layer::anonymous("missing clip"));
            let data = layer.data();
            Clip { layer, data, authored_start: start, start, end: f64::INFINITY }
        };
        let mut starts = active;
        starts.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut clips: Vec<Clip> = vec![];
        for [t, i] in &starts {
            if *i < 0.0 || *i >= assets.len() as f64 || clips.last().is_some_and(|c| c.start == *t) {
                return None;
            }
            clips.push(open(&assets[*i as usize], *t));
        }
        clips.first_mut()?.start = f64::NEG_INFINITY;
        for i in 1..clips.len() {
            clips[i - 1].end = clips[i].start;
        }

        let mut times: Vec<Mapping> =
            times.iter().map(|t| Mapping { external: t[0], internal: t[1], jump: false }).collect();
        times.sort_by(|a, b| a.external.total_cmp(&b.external));
        if !times.is_empty() {
            let step = f64::EPSILON * 1e6 * 10.0 * 2.0;
            for i in 0..times.len() - 1 {
                if times[i].external == times[i + 1].external {
                    times[i].external -= step;
                    times[i].jump = true;
                }
            }
            let mut previous = true;
            times.retain(|t| !std::mem::replace(&mut previous, t.jump) || !t.jump);
            times.insert(0, *times.first()?);
            times.push(*times.last()?);
        }
        let manifest = match d.info.get("manifestAssetPath") {
            Some(Value::Asset(p)) => open(&p.path, f64::NEG_INFINITY),
            _ => generate_manifest(&clips, &clip_prim),
        };
        Some(ClipSet {
            stack: a.stack.clone(),
            prim: a.prim.clone(),
            layer: a.layer,
            offset: a.offset,
            clip_prim,
            manifest,
            clips,
            times,
            interpolate_missing: d.info.get("interpolateMissingClipValues").and_then(Value::as_bool) == Some(true),
        })
    }

    fn local(&self, p: &Path) -> Path {
        p.replace_prefix(&self.prim, &self.clip_prim)
    }
    /// Whether these clips govern an attribute, by the manifest's account.
    pub fn covers(&self, stack: &Arc<LayerStack>, attr: &Path) -> bool {
        Arc::ptr_eq(stack, &self.stack)
            && attr.has_prefix(&self.prim)
            && matches!(
                self.manifest.data.field(&self.local(attr), VARIABILITY),
                Some(Value::Variability(oxusd_sdf::Variability::Varying))
            )
    }
    pub fn has_spline(&self, attr: &Path) -> bool {
        let p = self.local(attr);
        self.manifest.data.field(&p, SPLINE).is_some() && self.manifest.data.field(&p, TIME_SAMPLES).is_none()
    }

    fn samples<'a>(&self, c: &'a Clip, p: &Path) -> Option<&'a TimeSamples> {
        match c.data.field(p, TIME_SAMPLES) {
            Some(Value::TimeSamples(s)) if !s.0.is_empty() => Some(s),
            _ => None,
        }
    }
    /// Whether a clip has its own values, going by the manifest first: it
    /// may block the times at which clips are known to have none.
    fn has_values(&self, c: &Clip, p: &Path) -> bool {
        let blocked = self
            .samples(&self.manifest, p)
            .and_then(|s| s.get(c.authored_start))
            .is_some_and(Value::is_block);
        !blocked && self.samples(c, p).is_some()
    }
    fn fallback(&self, p: &Path) -> Option<&Value> {
        self.manifest.data.field(p, DEFAULT).filter(|v| !v.is_block())
    }
    fn contributes(&self, c: &Clip, p: &Path) -> bool {
        !self.interpolate_missing || self.has_values(c, p) || self.manifest.data.field(p, DEFAULT).is_some()
    }
    fn active(&self, t: f64) -> usize {
        self.clips.partition_point(|c| c.start <= t).max(1) - 1
    }
    /// The layer whose location asset paths in a value are relative to.
    pub fn value_layer(&self, attr: &Path, t: f64) -> &Arc<Layer> {
        let c = &self.clips[self.active(t)];
        if self.has_values(c, &self.local(attr)) { &c.layer } else { &self.manifest.layer }
    }

    /// The segment of the time mapping that contains stage time `t`.
    fn segment(&self, t: f64) -> Option<(usize, usize)> {
        let v = &self.times;
        let n = v.len();
        if n == 0 {
            return None;
        }
        Some(if t <= v[0].external {
            (0, 1)
        } else if t >= v[n - 1].external {
            (n - 2, n - 1)
        } else {
            let i = v.partition_point(|m| m.external < t);
            (i - 1, i)
        })
    }
    /// The ends of a segment, with a jump at the far end undone.
    fn ends(&self, i: usize, j: usize) -> (Mapping, Mapping) {
        let mut b = self.times[j];
        if b.jump && j + 1 < self.times.len() {
            b.external = self.times[j + 1].external;
        }
        (self.times[i], b)
    }
    fn to_internal(&self, t: f64) -> f64 {
        let Some((i, j)) = self.segment(t) else { return t };
        let (a, b) = self.ends(i, j);
        match t {
            _ if a.external == b.external || t == a.external => a.internal,
            _ if t == b.external => b.internal,
            _ => (b.internal - a.internal) / (b.external - a.external) * (t - a.external) + a.internal,
        }
    }
    fn to_external(&self, t: f64, i: usize, j: usize) -> f64 {
        let (a, b) = self.ends(i, j);
        match t {
            _ if a.internal == b.internal || t == a.internal => a.external,
            _ if t == b.internal => b.external,
            _ => (t - a.internal) * (b.external - a.external) / (b.internal - a.internal) + a.external,
        }
    }
    /// The slope and offset that carry time-valued data out of the clip.
    fn value_mapping(&self, t: f64) -> LayerOffset {
        let Some((mut i, mut j)) = self.segment(t) else { return LayerOffset::IDENTITY };
        let n = self.times.len();
        if !self.times[j].jump {
            if self.times[i].jump && j + 1 < n {
                (i, j) = (j, j + 1);
            } else if i == 0 && n >= 3 {
                (i, j) = (1, 2);
            } else if j == n - 1 && n >= 3 {
                (i, j) = (n - 3, n - 2);
            }
        }
        let (a, b) = self.ends(i, j);
        if a.internal == b.internal {
            return LayerOffset::new(a.external - a.internal, 1.0);
        }
        let scale = (b.external - a.external) / (b.internal - a.internal);
        LayerOffset::new(a.external - scale * a.internal, scale)
    }

    fn clip_bracket(&self, c: &Clip, p: &Path, t: f64) -> Option<(f64, f64)> {
        let mut times: Vec<f64> = vec![];
        if let Some(s) = self.samples(c, p) {
            let (i, j) = s.bracket(self.to_internal(t))?;
            let (lo, hi) = (s.0[i].0, s.0[j].0);
            match self.segment(t) {
                None => times.extend([lo, hi]),
                Some((a, b)) => {
                    let find = |x: f64, lower: bool, i: usize| -> Option<f64> {
                        let (m, n) = (self.times[i], self.times[i + 1]);
                        if m.jump || x < m.internal.min(n.internal) || x > m.internal.max(n.internal) {
                            return None;
                        }
                        Some(if m.internal != n.internal {
                            self.to_external(x, i, i + 1)
                        } else if lo == hi && (t == m.external || t == n.external) {
                            t
                        } else if lower {
                            m.external
                        } else {
                            n.external
                        })
                    };
                    let mut l = (0..=a).rev().find_map(|i| find(lo, true, i));
                    let mut u = (b - 1..self.times.len() - 1).find_map(|i| find(hi, false, i));
                    let edge = |x: f64| {
                        let (f, l) = (self.times[0], self.times[self.times.len() - 1]);
                        if x < f.internal {
                            Some(f.external)
                        } else if x > l.internal {
                            Some(l.external)
                        } else {
                            None
                        }
                    };
                    if l.is_none() && u.is_none() {
                        (l, u) = (edge(lo), edge(hi));
                    }
                    times.extend(l.or(u));
                    times.extend(u.or(l));
                }
            }
        }
        if let Some((i, j)) = bracket(&self.times, |m| m.external, t) {
            times.extend([self.times[i].external, self.times[j].external]);
        }
        times.push(c.authored_start);
        times.retain(|x| c.start <= *x && *x < c.end);
        times.sort_by(f64::total_cmp);
        times.dedup();
        let (i, j) = bracket(&times, |x| *x, t)?;
        Some((times[i], times[j]))
    }
    /// The stage-layer times around `t` that values are interpolated between.
    pub fn bracket(&self, attr: &Path, t: f64) -> Option<(f64, f64)> {
        let p = &self.local(attr);
        let at = self.active(t);
        let (mut lower, mut upper) = (None, None);
        if self.contributes(&self.clips[at], p) {
            let (l, u) = self.clip_bracket(&self.clips[at], p, t)?;
            lower = Some(l);
            upper = Some(u).filter(|_| !(l == u && t > u));
        }
        if lower.is_none() {
            if let Some(c) = self.clips[..at].iter().rev().find(|c| self.contributes(c, p)) {
                lower = Some(self.clip_bracket(c, p, t)?.1);
            }
        }
        if upper.is_none() {
            upper = self.clips[at + 1..].iter().find(|c| self.contributes(c, p)).map(|c| c.start);
        }
        let first = self.clips[0].authored_start;
        Some((lower.or(upper).unwrap_or(first), upper.or(lower).unwrap_or(first)))
    }

    /// Every time at which the clips have a sample.
    pub fn times(&self, attr: &Path) -> Vec<f64> {
        let p = &self.local(attr);
        let mut v: Vec<f64> = vec![];
        for c in self.clips.iter().filter(|c| self.contributes(c, p)) {
            let inside = |t: &f64| c.start <= *t && *t < c.end;
            for (t, _) in self.samples(c, p).iter().flat_map(|s| &s.0) {
                if self.times.is_empty() {
                    v.extend(Some(*t).filter(inside));
                    continue;
                }
                for i in 0..self.times.len() - 1 {
                    let (m, n) = (self.times[i], self.times[i + 1]);
                    if m.jump || m.external >= c.end || n.external < c.start {
                        continue;
                    }
                    if m.internal.min(n.internal) <= *t && *t <= m.internal.max(n.internal) {
                        if m.internal == n.internal {
                            v.extend([m.external, n.external].iter().filter(|t| inside(t)));
                        } else {
                            v.extend(Some(self.to_external(*t, i, i + 1)).filter(inside));
                        }
                    }
                }
            }
            v.extend(self.times.iter().map(|m| m.external).filter(inside));
            v.push(c.authored_start);
        }
        if v.is_empty() {
            v.push(self.clips[0].authored_start);
        }
        v.sort_by(f64::total_cmp);
        v.dedup();
        v
    }

    /// The value at a time, looking in the active clip and then to the
    /// manifest's default.
    pub fn value(&self, attr: &Path, t: f64, mode: Interpolation) -> Option<Value> {
        let p = &self.local(attr);
        let c = &self.clips[self.active(t)];
        let inner = self.to_internal(t);
        let v = match c.data.field(p, SPLINE) {
            Some(Value::Spline(s)) if self.has_spline(attr) => s.eval_value(inner),
            _ => self.samples(c, p).and_then(|s| sample(s, inner, mode)),
        };
        match v {
            Some(v) if v.is_block() => None,
            Some(v) => Some(retime(v, &self.value_mapping(t))),
            None => self.fallback(p).cloned(),
        }
    }
}

/// Interpolate a series of samples.
pub(crate) fn sample(s: &TimeSamples, t: f64, mode: Interpolation) -> Option<Value> {
    let (i, j) = s.bracket(t)?;
    let ((t0, a), (t1, b)) = (&s.0[i], &s.0[j]);
    if mode == Interpolation::Held || t0 == t1 || t == *t0 || a.is_block() || b.is_block() {
        return Some(a.clone());
    }
    Some(a.lerp(b, (t - t0) / (t1 - t0)).unwrap_or_else(|| a.clone()))
}

fn retime(v: Value, o: &LayerOffset) -> Value {
    if o.is_identity() {
        return v;
    }
    match v {
        Value::TimeCode(t) => Value::TimeCode(TimeCode(o.apply(t.0))),
        Value::TimeCodeArray(a) => Value::TimeCodeArray(Arc::new(a.iter().map(|t| TimeCode(o.apply(t.0))).collect())),
        Value::Duration(d) => Value::Duration(Duration(d.0 * o.scale)),
        Value::DurationArray(a) => Value::DurationArray(Arc::new(a.iter().map(|d| Duration(d.0 * o.scale)).collect())),
        v => v,
    }
}

/// Without a manifest, find out what the clips hold by looking.
fn generate_manifest(clips: &[Clip], prim: &Path) -> Clip {
    let layer = Layer::anonymous("generated_manifest.usda");
    layer.edit(|m| {
        for c in clips {
            for (p, s) in &c.data.specs {
                if !p.is_property() || !p.has_prefix(prim) || m.has_spec(p) && s.get(TIME_SAMPLES).is_none() {
                    continue;
                }
                let spline = s.get(SPLINE).is_some() && s.get(TIME_SAMPLES).is_none();
                let (Some(Value::Token(ty)), Some(Value::Variability(var))) = (s.get(TYPE_NAME), s.get(VARIABILITY))
                else {
                    continue;
                };
                if s.get(TIME_SAMPLES).is_some() || spline {
                    if !m.has_spec(p) {
                        m.create_prim(&p.prim_path());
                        m.create_attribute(p, ty, *var, false);
                    }
                    if spline {
                        m.set(p, Token::new(SPLINE), s.get(SPLINE).unwrap().clone());
                    } else if let Some(x) = m.specs.get_mut(p) {
                        x.remove(SPLINE);
                    }
                }
            }
        }
    });
    let data = layer.data();
    Clip { layer, data, authored_start: f64::NEG_INFINITY, start: f64::NEG_INFINITY, end: f64::INFINITY }
}
