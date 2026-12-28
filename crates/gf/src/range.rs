use crate::Mat4d;

/// An axis-aligned box. The default is empty (min > max), as in `GfRange3d`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Range3d {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Default for Range3d {
    fn default() -> Self {
        Range3d { min: [f32::MAX as f64; 3], max: [-(f32::MAX as f64); 3] }
    }
}

impl Range3d {
    pub fn new(min: [f64; 3], max: [f64; 3]) -> Self {
        Range3d { min, max }
    }
    pub fn is_empty(&self) -> bool {
        (0..3).any(|i| self.min[i] > self.max[i])
    }
    pub fn extend(&mut self, p: [f64; 3]) {
        for i in 0..3 {
            self.min[i] = self.min[i].min(p[i]);
            self.max[i] = self.max[i].max(p[i]);
        }
    }
    pub fn union(&mut self, o: &Range3d) {
        if !o.is_empty() {
            self.extend(o.min);
            self.extend(o.max);
        }
    }
    pub fn corners(&self) -> [[f64; 3]; 8] {
        std::array::from_fn(|i| {
            std::array::from_fn(|a| if i >> a & 1 == 1 { self.max[a] } else { self.min[a] })
        })
    }
    pub fn size(&self) -> [f64; 3] {
        std::array::from_fn(|i| self.max[i] - self.min[i])
    }
    pub fn center(&self) -> [f64; 3] {
        std::array::from_fn(|i| 0.5 * (self.max[i] + self.min[i]))
    }
}

/// An oriented box: a range plus the matrix that places it.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct BBox3d {
    pub range: Range3d,
    pub matrix: Mat4d,
}

impl BBox3d {
    pub fn aligned_range(&self) -> Range3d {
        let mut r = Range3d::default();
        if !self.range.is_empty() {
            for c in self.range.corners() {
                r.extend(self.matrix.transform_point(c));
            }
        }
        r
    }
}

impl BBox3d {
    pub fn volume(&self) -> f64 {
        if self.range.is_empty() {
            return 0.0;
        }
        let s = self.range.size();
        let m = &self.matrix.0;
        let c = crate::cross([m[1][0], m[1][1], m[1][2]], [m[2][0], m[2][1], m[2][2]]);
        (crate::dot([m[0][0], m[0][1], m[0][2]], c) * s[0] * s[1] * s[2]).abs()
    }
    /// A box around both, in whichever of the two frames fits more tightly.
    pub fn combine(&self, o: &BBox3d) -> BBox3d {
        if self.range.is_empty() || o.range.is_empty() {
            return if self.range.is_empty() { *o } else { *self };
        }
        let into = |a: &BBox3d, b: &BBox3d| {
            let mut r = *a;
            r.range.union(&BBox3d { range: b.range, matrix: b.matrix * a.matrix.inverse()? }.aligned_range());
            Some(r)
        };
        match (into(self, o), into(o, self)) {
            (Some(a), Some(b)) => {
                let (v, w) = (a.volume(), b.volume());
                if (v - w).abs() <= (1e-6 * v.max(w)).max(1e-10) || v < w { a } else { b }
            }
            (Some(a), None) | (None, Some(a)) => a,
            _ => {
                let mut r = self.aligned_range();
                r.union(&o.aligned_range());
                BBox3d { range: r, matrix: Mat4d::IDENTITY }
            }
        }
    }
}
