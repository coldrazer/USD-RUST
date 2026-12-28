//! Animation curves (`TsSpline`): knots, extrapolation, evaluation and the
//! binary blob used in crate files.

use crate::value::{Dict, Kind, Value};
use crate::Token;
use oxusd_gf::{fmt_f32, fmt_f64, fmt_g6, Half};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CurveType {
    #[default]
    Bezier,
    Hermite,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Interp {
    Block,
    #[default]
    Held,
    Linear,
    Curve,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExtrapMode {
    Block,
    Held,
    Linear,
    Sloped,
    LoopRepeat,
    LoopReset,
    LoopOscillate,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TangentAlgorithm {
    #[default]
    None,
    Custom,
    AutoEase,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Extrapolation {
    pub mode: ExtrapMode,
    pub slope: f64,
    pub loop_boundary: Option<f64>,
}
impl Default for Extrapolation {
    fn default() -> Self {
        Self::new(ExtrapMode::Held)
    }
}
impl Extrapolation {
    pub fn new(mode: ExtrapMode) -> Self {
        Extrapolation { mode, slope: 0.0, loop_boundary: None }
    }
    pub fn is_looping(&self) -> bool {
        matches!(
            self.mode,
            ExtrapMode::LoopRepeat | ExtrapMode::LoopReset | ExtrapMode::LoopOscillate
        )
    }
}

/// One knot. Values are held as doubles whatever the spline's value type.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Knot {
    pub time: f64,
    pub value: f64,
    /// Value just before the knot, when it differs from `value`.
    pub pre_value: Option<f64>,
    pub interp: Interp,
    pub pre_width: f64,
    pub post_width: f64,
    pub pre_slope: f64,
    pub post_slope: f64,
    pub pre_algorithm: TangentAlgorithm,
    pub post_algorithm: TangentAlgorithm,
    pub custom_data: Dict,
}
impl Knot {
    fn pre(&self) -> f64 {
        self.pre_value.unwrap_or(self.value)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Spline {
    /// One of double, float, half, timecode or duration.
    pub kind: Kind,
    pub curve: CurveType,
    pub pre: Extrapolation,
    pub post: Extrapolation,
    /// Sorted by time.
    pub knots: Vec<Knot>,
}
impl Default for Spline {
    fn default() -> Self {
        Spline::new(Kind::Double)
    }
}

impl Spline {
    pub fn new(kind: Kind) -> Self {
        Spline {
            kind,
            curve: CurveType::Bezier,
            pre: Default::default(),
            post: Default::default(),
            knots: vec![],
        }
    }
    pub fn supports(kind: Kind) -> bool {
        matches!(kind, Kind::Double | Kind::Float | Kind::Half | Kind::TimeCode | Kind::Duration)
    }
    pub fn insert(&mut self, k: Knot) {
        match self.knots.binary_search_by(|x| x.time.total_cmp(&k.time)) {
            Ok(i) => self.knots[i] = k,
            Err(i) => self.knots.insert(i, k),
        }
    }
    /// Move the spline through a layer offset. The scale must be positive, as
    /// composition guarantees.
    pub fn retime(&self, o: &crate::LayerOffset) -> Spline {
        let mut s = self.clone();
        for e in [&mut s.pre, &mut s.post] {
            if e.is_looping() {
                e.loop_boundary = e.loop_boundary.map(|t| o.apply(t));
            }
            if e.mode == ExtrapMode::Sloped && !matches!(s.kind, Kind::TimeCode | Kind::Duration) {
                e.slope /= o.scale;
            }
        }
        for k in &mut s.knots {
            k.time = o.apply(k.time);
            k.pre_width *= o.scale;
            k.post_width *= o.scale;
            match s.kind {
                Kind::TimeCode => {
                    k.value = o.apply(k.value);
                    k.pre_value = k.pre_value.map(|v| o.apply(v));
                }
                Kind::Duration => {
                    k.value *= o.scale;
                    k.pre_value = k.pre_value.map(|v| v * o.scale);
                }
                _ => {
                    k.pre_slope /= o.scale;
                    k.post_slope /= o.scale;
                }
            }
        }
        s
    }


    /// Round to the precision of the spline's value type.
    pub fn quantize(&self, v: f64) -> f64 {
        match self.kind {
            Kind::Float => v as f32 as f64,
            Kind::Half => Half::from_f64(v).to_f64(),
            _ => v,
        }
    }
    fn fmt(&self, v: f64) -> String {
        match self.kind {
            Kind::Float => fmt_f32(v as f32),
            Kind::Half | Kind::TimeCode | Kind::Duration => fmt_g6(v),
            _ => fmt_f64(v),
        }
    }

    /// Recompute the widths and slopes that are derived from neighbors.
    pub fn update_tangents(&mut self) {
        for i in 0..self.knots.len() {
            for pre in [true, false] {
                let (prev, next) = (i.checked_sub(1).map(|j| &self.knots[j]), self.knots.get(i + 1));
                let k = &self.knots[i];
                let algorithm = if pre { k.pre_algorithm } else { k.post_algorithm };
                let span = match (pre, prev, next) {
                    (true, Some(p), _) => k.time - p.time,
                    (false, _, Some(n)) => n.time - k.time,
                    _ => continue,
                };
                let slope = if algorithm != TangentAlgorithm::AutoEase {
                    if self.curve == CurveType::Bezier {
                        continue;
                    }
                    None
                } else {
                    Some(self.quantize(auto_ease(prev, k, next)))
                };
                let k = &mut self.knots[i];
                let (w, s) = if pre {
                    (&mut k.pre_width, &mut k.pre_slope)
                } else {
                    (&mut k.post_width, &mut k.post_slope)
                };
                *w = span / 3.0;
                if let Some(v) = slope {
                    *s = v;
                }
            }
        }
    }

    /// Body of a `.spline = { ... }` block.
    pub fn write_text(&self, out: &mut String, indent: usize, dict: impl Fn(&Dict) -> String) {
        let pad = "    ".repeat(indent + 1);
        let curved = self.knots.iter().take(self.knots.len().saturating_sub(1)).any(|k| k.interp == Interp::Curve);
        if curved || self.curve == CurveType::Hermite {
            let name = if self.curve == CurveType::Bezier { "bezier" } else { "hermite" };
            out.push_str(&format!("{pad}{name},\n"));
        }
        for (label, e) in [("pre", &self.pre), ("post", &self.post)] {
            if *e == Extrapolation::default() {
                continue;
            }
            let mode = match e.mode {
                ExtrapMode::Block => "none",
                ExtrapMode::Held => "held",
                ExtrapMode::Linear => "linear",
                ExtrapMode::Sloped => "sloped",
                ExtrapMode::LoopRepeat => "loop repeat",
                ExtrapMode::LoopReset => "loop reset",
                ExtrapMode::LoopOscillate => "loop oscillate",
            };
            let arg = if e.mode == ExtrapMode::Sloped {
                format!("({})", fmt_f64(e.slope))
            } else {
                e.loop_boundary
                    .filter(|_| e.is_looping())
                    .map(|b| format!("({})", fmt_f64(b)))
                    .unwrap_or_default()
            };
            out.push_str(&format!("{pad}{label}: {mode}{arg},\n"));
        }
        let mut incoming = Interp::Curve;
        for k in &self.knots {
            out.push_str(&format!("{pad}{}:", fmt_f64(k.time)));
            if let Some(p) = k.pre_value {
                out.push_str(&format!(" {} &", self.fmt(p)));
            }
            out.push_str(&format!(" {}", self.fmt(k.value)));
            let tangent = |label: &str, w: f64, s: f64, a: TangentAlgorithm| {
                let algorithm = match a {
                    TangentAlgorithm::None => "",
                    TangentAlgorithm::Custom => ", custom",
                    TangentAlgorithm::AutoEase => ", autoEase",
                };
                let width = match self.curve {
                    CurveType::Bezier => format!("{}, ", fmt_f64(w)),
                    CurveType::Hermite => String::new(),
                };
                format!("; {label} ({width}{}{algorithm})", self.fmt(s))
            };
            if incoming == Interp::Curve {
                out.push_str(&tangent("pre", k.pre_width, k.pre_slope, k.pre_algorithm));
            }
            incoming = k.interp;
            out.push_str(&match k.interp {
                Interp::Curve => tangent("post curve", k.post_width, k.post_slope, k.post_algorithm),
                Interp::Block => "; post none".into(),
                Interp::Held => "; post held".into(),
                Interp::Linear => "; post linear".into(),
            });
            if !k.custom_data.is_empty() {
                out.push_str("; ");
                out.push_str(&dict(&k.custom_data));
            }
            out.push_str(",\n");
        }
    }

    /// Oldest text version that can hold this spline, as a minor number.
    pub fn text_version(&self) -> u8 {
        let bounded = |e: &Extrapolation| e.is_looping() && e.loop_boundary.is_some();
        if bounded(&self.pre) || bounded(&self.post) {
            3
        } else {
            self.has_algorithms() as u8
        }
    }
    fn has_algorithms(&self) -> bool {
        self.knots.iter().any(|k| {
            k.pre_algorithm != TangentAlgorithm::None || k.post_algorithm != TangentAlgorithm::None
        })
    }
    pub fn binary_version(&self) -> u8 {
        let bounded = |e: &Extrapolation| e.is_looping() && e.loop_boundary.is_some();
        match self.kind {
            Kind::Duration => 4,
            Kind::TimeCode => 3,
            _ if bounded(&self.pre) || bounded(&self.post) => 3,
            _ if self.has_algorithms() => 2,
            _ => 1,
        }
    }

    fn put_value(&self, b: &mut Vec<u8>, v: f64) {
        match self.kind {
            Kind::Float => b.extend((v as f32).to_le_bytes()),
            Kind::Half => b.extend(Half::from_f64(v).to_bits().to_le_bytes()),
            _ => b.extend(v.to_le_bytes()),
        }
    }

    pub fn to_binary(&self) -> Vec<u8> {
        let version = self.binary_version();
        let ty = match self.kind {
            Kind::Float => 2,
            Kind::Half => 3,
            Kind::TimeCode => 4,
            Kind::Duration => 5,
            _ => 1,
        };
        let curve = (self.curve == CurveType::Hermite) as u8;
        let mut b = vec![version | ty << 4 | curve << 7, self.pre.mode as u8 | (self.post.mode as u8) << 3];
        if version > 2 {
            let bounds = [&self.pre, &self.post].map(|e| e.loop_boundary.filter(|_| e.is_looping()));
            b.push(bounds[0].is_some() as u8 | (bounds[1].is_some() as u8) << 1);
            for v in bounds.into_iter().flatten() {
                b.extend(v.to_le_bytes());
            }
        }
        for e in [&self.pre, &self.post] {
            if e.mode == ExtrapMode::Sloped {
                b.extend(e.slope.to_le_bytes());
            }
        }
        b.extend((self.knots.len() as u32).to_le_bytes());
        for k in &self.knots {
            b.push(k.pre_value.is_some() as u8 | (k.interp as u8) << 1 | curve << 3);
            b.extend(k.time.to_le_bytes());
            self.put_value(&mut b, k.value);
            if let Some(p) = k.pre_value {
                self.put_value(&mut b, p);
            }
            if self.curve == CurveType::Bezier {
                b.extend(k.pre_width.to_le_bytes());
                b.extend(k.post_width.to_le_bytes());
            }
            self.put_value(&mut b, k.pre_slope);
            self.put_value(&mut b, k.post_slope);
            if version > 1 {
                b.push(k.pre_algorithm as u8 | (k.post_algorithm as u8) << 4);
            }
        }
        b
    }

    pub fn custom_data(&self) -> BTreeMap<u64, &Dict> {
        self.knots
            .iter()
            .filter(|k| !k.custom_data.is_empty())
            .map(|k| (k.time.to_bits(), &k.custom_data))
            .collect()
    }

    pub fn from_binary(b: &[u8], mut custom: impl FnMut(f64) -> Dict) -> Option<Spline> {
        if b.is_empty() {
            return Some(Spline::default());
        }
        let mut r = Bytes(b);
        let head = r.u8()?;
        let version = head & 0xf;
        if !(1..=4).contains(&version) {
            return None;
        }
        let ty = if version > 2 { (head & 0x70) >> 4 } else { (head & 0x30) >> 4 };
        let mut kind = match ty {
            0 | 1 => Kind::Double,
            2 => Kind::Float,
            3 => Kind::Half,
            4 => Kind::TimeCode,
            5 => Kind::Duration,
            _ => return None,
        };
        if version <= 2 && head & 0x40 != 0 {
            kind = Kind::TimeCode;
        }
        let mut s = Spline::new(kind);
        if head & 0x80 != 0 {
            s.curve = CurveType::Hermite;
        }
        let modes = r.u8()?;
        s.pre.mode = extrap_mode(modes & 7)?;
        s.post.mode = extrap_mode((modes >> 3) & 7)?;
        if version > 2 {
            let f = r.u8()?;
            if f & 1 != 0 {
                s.pre.loop_boundary = Some(r.f64()?);
            }
            if f & 2 != 0 {
                s.post.loop_boundary = Some(r.f64()?);
            }
        }
        for e in [&mut s.pre, &mut s.post] {
            if e.mode == ExtrapMode::Sloped {
                e.slope = r.f64()?;
            }
        }
        let inner_loop = if modes & 0x40 != 0 {
            // The counts are 32-bit integers on disk. (The C++ this was ported
            // from reads doubles here, which does not match released files.)
            let (a, b) = (r.f64()?, r.f64()?);
            let (pre, post) = (r.u32()? as i32, r.u32()? as i32);
            Some([a, b, pre as f64, post as f64, r.f64()?])
        } else {
            None
        };
        for _ in 0..r.u32()? {
            let flags = r.u8()?;
            let mut k = Knot { time: r.f64()?, ..Default::default() };
            k.interp = [Interp::Block, Interp::Held, Interp::Linear, Interp::Curve][(flags >> 1 & 3) as usize];
            k.value = r.value(kind)?;
            if flags & 1 != 0 {
                k.pre_value = Some(r.value(kind)?);
            }
            if s.curve == CurveType::Bezier {
                k.pre_width = r.f64()?;
                k.post_width = r.f64()?;
            }
            k.pre_slope = r.value(kind)?;
            k.post_slope = r.value(kind)?;
            if version > 1 {
                let a = r.u8()?;
                k.pre_algorithm = tangent_algorithm(a & 0xf);
                k.post_algorithm = tangent_algorithm(a >> 4);
            }
            k.custom_data = custom(k.time);
            s.knots.push(k);
        }
        if let Some(l) = inner_loop {
            s.bake_inner_loop(l);
        }
        s.update_tangents();
        Some(s)
    }

    /// Expand the retired "inner loop" parameters into plain knots:
    /// `[start, end, pre count, post count, value offset]`.
    pub fn bake_inner_loop(&mut self, l: [f64; 5]) {
        let [start, end, pre, post, offset] = l;
        let (pre, post) = (pre.max(0.0) as i64, post.max(0.0) as i64);
        if end <= start || (pre == 0 && post == 0) || !self.knots.iter().any(|k| k.time == start) {
            return;
        }
        let span = end - start;
        let proto: Vec<Knot> =
            self.knots.iter().filter(|k| k.time >= start && k.time < end).cloned().collect();
        let (lo, hi) = (start - pre as f64 * span, end + post as f64 * span);
        self.knots.retain(|k| k.time < lo || k.time > hi);
        for i in -pre..=post {
            for k in &proto {
                let mut k = k.clone();
                k.time += i as f64 * span;
                k.value += i as f64 * offset;
                k.pre_value = k.pre_value.map(|v| v + i as f64 * offset);
                self.insert(k);
            }
        }
        // One more copy of the first knot closes the last iteration.
        let mut last = proto[0].clone();
        last.time = hi;
        last.value += (post + 1) as f64 * offset;
        last.pre_value = last.pre_value.map(|v| v + (post + 1) as f64 * offset);
        self.insert(last);
    }

    pub fn eval(&self, time: f64) -> Option<f64> {
        self.eval_at(time, false)
    }
    /// The limit from the left, which differs from [`Spline::eval`] at
    /// discontinuities.
    pub fn eval_pre(&self, time: f64) -> Option<f64> {
        self.eval_at(time, true)
    }
    /// The evaluated result as a value of the spline's type.
    pub fn eval_value(&self, time: f64) -> Option<Value> {
        Value::Double(self.eval(time)?).cast(self.kind)
    }

    fn eval_at(&self, mut time: f64, mut pre_side: bool) -> Option<f64> {
        let ks = &self.knots;
        let (first, last) = (ks.first()?, ks.last()?);
        let mut offset = 0.0;
        // Fold looped extrapolation back into the authored range.
        let inside = if pre_side {
            time > first.time && time <= last.time
        } else {
            time >= first.time && time < last.time
        };
        if ks.len() > 1 && !inside {
            let is_pre = self.pre.is_looping() && time < last.time;
            let is_post = !is_pre && self.post.is_looping() && time > first.time;
            if is_pre || is_post {
                let e = if is_pre { &self.pre } else { &self.post };
                let (mut a, mut b) = (0, ks.len() - 1);
                if let Some(t) = e.loop_boundary {
                    let i = ks.iter().position(|k| k.time == t)?;
                    if is_pre { b = i } else { a = i }
                }
                let (start, end) = (ks[a].time, ks[b].time);
                let span = end - start;
                if span == 0.0 {
                    time = if is_pre { first.time } else { last.time };
                    pre_side = is_pre;
                } else {
                    let dist = if is_pre { first.time - time } else { time - last.time };
                    let n = dist / span;
                    let whole = n.trunc();
                    let short = whole == n && is_pre != pre_side;
                    let iters = if short { whole } else { whole + 1.0 };
                    let hop = if is_pre { iters } else { -iters };
                    time += hop * span;
                    match e.mode {
                        ExtrapMode::LoopRepeat => {
                            let v = |k: &Knot| if is_pre { k.pre() } else { k.value };
                            offset = -hop * (v(&ks[b]) - v(&ks[a]));
                        }
                        ExtrapMode::LoopOscillate if hop % 2.0 != 0.0 => {
                            time = start + (span - (time - start));
                            pre_side = !pre_side;
                        }
                        _ => {}
                    }
                }
            }
        }

        let i = ks.partition_point(|k| k.time < time);
        let hit = ks.get(i).filter(|k| k.time == time);
        let v = if let Some(k) = hit {
            if pre_side {
                match i.checked_sub(1).map(|j| &ks[j]) {
                    None if self.pre.mode == ExtrapMode::Block => return None,
                    None => k.pre(),
                    Some(p) if p.interp == Interp::Block => return None,
                    Some(p) if p.interp == Interp::Held => p.value,
                    Some(_) => k.pre(),
                }
            } else {
                let blocked = if i + 1 == ks.len() {
                    self.post.mode == ExtrapMode::Block
                } else {
                    k.interp == Interp::Block
                };
                if blocked {
                    return None;
                }
                k.value
            }
        } else if i == 0 {
            let slope = self.extrap_slope(&self.pre, true)?;
            first.pre() - slope * (first.time - time)
        } else if i == ks.len() {
            let slope = self.extrap_slope(&self.post, false)?;
            last.value + slope * (time - last.time)
        } else {
            self.interpolate(&ks[i - 1], &ks[i], time)?
        };
        Some(v + offset)
    }

    fn extrap_slope(&self, e: &Extrapolation, pre: bool) -> Option<f64> {
        let ks = &self.knots;
        match e.mode {
            ExtrapMode::Block => return None,
            ExtrapMode::Held => return Some(0.0),
            ExtrapMode::Sloped => return Some(e.slope),
            _ if ks.len() < 2 => return Some(0.0),
            _ => {}
        }
        let (k, seg) = if pre { (&ks[0], (&ks[0], &ks[1])) } else {
            (&ks[ks.len() - 1], (&ks[ks.len() - 2], &ks[ks.len() - 1]))
        };
        if k.pre_value.is_some() {
            return Some(0.0);
        }
        Some(match seg.0.interp {
            Interp::Block | Interp::Held => 0.0,
            Interp::Linear => segment_slope(seg.0, seg.1),
            Interp::Curve => if pre { k.post_slope } else { k.pre_slope },
        })
    }

    fn interpolate(&self, a: &Knot, b: &Knot, time: f64) -> Option<f64> {
        Some(match a.interp {
            Interp::Block => return None,
            Interp::Held => a.value,
            Interp::Linear => a.value + segment_slope(a, b) * (time - a.time),
            Interp::Curve if self.curve == CurveType::Hermite => {
                let dt = b.time - a.time;
                let dv = b.pre() - a.value;
                let u = (time - a.time) / dt;
                let (m0, m1) = (a.post_slope * dt, b.pre_slope * dt);
                u * (u * (u * (-2.0 * dv + m0 + m1) + 3.0 * dv - 2.0 * m0 - m1) + m0) + a.value
            }
            Interp::Curve => {
                let (w0, w1) = keep_ratio(a.post_width, b.pre_width, b.time - a.time);
                let t = monotonic_zero(cubic(
                    a.time - time,
                    a.time + w0 - time,
                    b.time - w1 - time,
                    b.time - time,
                ))
                .clamp(0.0, 1.0);
                let [c3, c2, c1, c0] = cubic(
                    a.value,
                    a.value + w0 * a.post_slope,
                    b.pre() - w1 * b.pre_slope,
                    b.pre(),
                );
                t * (t * (t * c3 + c2) + c1) + c0
            }
        })
    }
}

fn segment_slope(a: &Knot, b: &Knot) -> f64 {
    (b.pre() - a.value) / (b.time - a.time)
}

fn auto_ease(prev: Option<&Knot>, k: &Knot, next: Option<&Knot>) -> f64 {
    let (Some(p), Some(n)) = (prev, next) else { return 0.0 };
    if k.pre_value.is_some() || k.interp == Interp::Block || p.interp == Interp::Block {
        return 0.0;
    }
    let a = (k.value - p.value) / (k.time - p.time);
    let b = (n.pre() - k.value) / (n.time - k.time);
    if a * b <= 0.0 {
        return 0.0;
    }
    let u = (k.time - p.time) / (n.time - p.time) - 0.5;
    let s = oxusd_gf::lerp(0.5 + u * (0.5 + 2.0 * u * u), a, b);
    if b > 0.0 { s.min(3.0 * b).min(3.0 * a) } else { s.max(3.0 * b).max(3.0 * a) }
}

/// Shorten tangents that would make time run backwards, keeping the ratio of
/// their lengths (`TsAntiRegressionKeepRatio`).
fn keep_ratio(w0: f64, w1: f64, span: f64) -> (f64, f64) {
    const READ_PAD: f64 = 1e-6;
    const WRITE_PAD: f64 = 1e-5;
    let (a, b) = (w0 / span, w1 / span);
    let limit = 1.0 + READ_PAD;
    if a < limit && b < limit {
        return (w0, w1);
    }
    let vertical = 4.0 / 3.0;
    let regressive = a > vertical + READ_PAD
        || b > vertical + READ_PAD
        || a * a + b * b + a * b - 2.0 * (a + b) + 1.0 > READ_PAD;
    if !regressive {
        return (w0, w1);
    }
    let (a, b) = if a < READ_PAD {
        (a, 1.0 - WRITE_PAD)
    } else if b < READ_PAD {
        (1.0 - WRITE_PAD, b)
    } else {
        let r = a / b;
        let o = (r.sqrt() + r + 1.0) / (r * r + r + 1.0);
        (r * o - WRITE_PAD, o - WRITE_PAD)
    };
    (a * span, b * span)
}

/// Bezier control values to polynomial coefficients, highest power first.
fn cubic(p0: f64, p1: f64, p2: f64, p3: f64) -> [f64; 4] {
    [-p0 + 3.0 * p1 - 3.0 * p2 + p3, 3.0 * p0 - 6.0 * p1 + 3.0 * p2, -3.0 * p0 + 3.0 * p1, p0]
}

/// The root in [0, 1] of a cubic known to be monotonic there.
fn monotonic_zero([a, b, c, d]: [f64; 4]) -> f64 {
    const EPS: f64 = 1e-10;
    let zero = |x: f64| x.abs() < EPS;
    let best = |roots: &[f64]| {
        roots.iter().copied().min_by(|x, y| (x - 0.5).abs().total_cmp(&(y - 0.5).abs())).unwrap()
    };
    if zero(a) && zero(b) && zero(c) {
        return 0.0;
    }
    if zero(a) && zero(b) {
        return -d / c;
    }
    if zero(a) {
        let q = (c * c - 4.0 * b * d).sqrt();
        return best(&[(-c - q) / (2.0 * b), (-c + q) / (2.0 * b)]);
    }
    let (b, c, d) = (b / a, c / a, d / a);
    let p3 = (3.0 * c - b * b) / 9.0;
    let p33 = p3 * p3 * p3;
    let q = (2.0 * b * b * b - 9.0 * b * c + 27.0 * d) / 27.0;
    let q2 = q / 2.0;
    let disc = q2 * q2 + p33;
    let b3 = b / 3.0;
    if disc < 0.0 {
        let r = (-p33).sqrt();
        let phi = (-q / (2.0 * r)).clamp(-1.0, 1.0).acos();
        let t = 2.0 * r.cbrt();
        let tau = std::f64::consts::TAU;
        best(&[0.0, 1.0, 2.0].map(|k| t * ((phi + k * tau) / 3.0).cos() - b3))
    } else if disc == 0.0 {
        let u = -q2.cbrt();
        best(&[2.0 * u - b3, -u - b3])
    } else {
        let sd = disc.sqrt();
        (sd - q2).cbrt() - (sd + q2).cbrt() - b3
    }
}

fn extrap_mode(v: u8) -> Option<ExtrapMode> {
    use ExtrapMode::*;
    [Block, Held, Linear, Sloped, LoopRepeat, LoopReset, LoopOscillate].get(v as usize).copied()
}
fn tangent_algorithm(v: u8) -> TangentAlgorithm {
    match v {
        1 => TangentAlgorithm::Custom,
        2 => TangentAlgorithm::AutoEase,
        _ => TangentAlgorithm::None,
    }
}

struct Bytes<'a>(&'a [u8]);
impl Bytes<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (a, b) = self.0.split_first_chunk::<N>()?;
        self.0 = b;
        Some(*a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn f64(&mut self) -> Option<f64> {
        self.take().map(f64::from_le_bytes)
    }
    fn value(&mut self, kind: Kind) -> Option<f64> {
        match kind {
            Kind::Float => self.take().map(|b| f32::from_le_bytes(b) as f64),
            Kind::Half => self.take().map(|b| Half::from_bits(u16::from_le_bytes(b)).to_f64()),
            _ => self.f64(),
        }
    }
}

/// Property name suffix used by text layers.
pub fn spline_field() -> Token {
    "spline".into()
}
