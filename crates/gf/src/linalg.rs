use crate::Half;

pub type Mat2d = [[f64; 2]; 2];
pub type Mat3d = [[f64; 3]; 3];

/// A quaternion: real part first, then the imaginary vector.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Quat<T> {
    pub real: T,
    pub imag: [T; 3],
}
pub type Quatd = Quat<f64>;
pub type Quatf = Quat<f32>;
pub type Quath = Quat<Half>;

impl<T: Copy> Quat<T> {
    pub fn new(real: T, i: T, j: T, k: T) -> Self {
        Quat { real, imag: [i, j, k] }
    }
    pub fn map<U>(self, f: impl Fn(T) -> U) -> Quat<U> {
        Quat { real: f(self.real), imag: self.imag.map(f) }
    }
}

impl Quat<f64> {
    pub const IDENTITY: Quatd = Quat { real: 1.0, imag: [0.0; 3] };

    pub fn dot(self, o: Self) -> f64 {
        self.real * o.real + dot(self.imag, o.imag)
    }
    pub fn length(self) -> f64 {
        self.dot(self).sqrt()
    }
    pub fn scaled(self, s: f64) -> Self {
        self.map(|c| c * s)
    }
    pub fn normalized(self) -> Self {
        let l = self.length();
        if l < 1e-10 { Self::IDENTITY } else { self.scaled(1.0 / l) }
    }
    pub fn from_axis_angle(axis: [f64; 3], degrees: f64) -> Self {
        let (s, c) = (degrees.to_radians() * 0.5).sin_cos();
        let a = normalize(axis);
        Quat { real: c, imag: a.map(|x| x * s) }
    }
}

/// Spherical interpolation as in `GfSlerp`: takes the short way round and falls
/// back to a linear blend when the inputs are nearly parallel.
pub fn slerp(alpha: f64, a: Quatd, b: Quatd) -> Quatd {
    let mut cos = a.dot(b);
    let mut flip = false;
    if cos < 0.0 {
        cos = -cos;
        flip = true;
    }
    let (s0, mut s1) = if 1.0 - cos > 0.00001 {
        let theta = cos.acos();
        let sin = theta.sin();
        (((1.0 - alpha) * theta).sin() / sin, (alpha * theta).sin() / sin)
    } else {
        (1.0 - alpha, alpha)
    };
    if flip {
        s1 = -s1;
    }
    let (p, q) = (a.scaled(s0), b.scaled(s1));
    Quat {
        real: p.real + q.real,
        imag: [p.imag[0] + q.imag[0], p.imag[1] + q.imag[1], p.imag[2] + q.imag[2]],
    }
}

/// [`slerp`] in single precision, rounding where the reference
/// implementation does.
pub fn slerp_f32(alpha: f64, a: Quat<f32>, b: Quat<f32>) -> Quat<f32> {
    let mut cos = ((a.imag[0] * b.imag[0] + a.imag[1] * b.imag[1] + a.imag[2] * b.imag[2]) + a.real * b.real) as f64;
    let flip = cos < 0.0;
    cos = cos.abs();
    let (s0, s1) = if 1.0 - cos > 0.00001 {
        let theta = cos.acos() as f32;
        let sin = theta.sin() as f64;
        let theta = theta as f64;
        (((1.0 - alpha) * theta).sin() / sin, (alpha * theta).sin() / sin)
    } else {
        (1.0 - alpha, alpha)
    };
    let (s0, s1) = (s0 as f32, if flip { -s1 } else { s1 } as f32);
    let mix = |x: f32, y: f32| s0 * x + s1 * y;
    Quat {
        real: mix(a.real, b.real),
        imag: [mix(a.imag[0], b.imag[0]), mix(a.imag[1], b.imag[1]), mix(a.imag[2], b.imag[2])],
    }
}

/// [`slerp`] in half precision. Intermediate angles are rounded to halves
/// too, as the reference implementation does.
pub fn slerp_half(alpha: f64, a: Quat<Half>, b: Quat<Half>) -> Quat<Half> {
    let h = |x: f64| Half::from_f64(x);
    let f = |x: Half| x.to_f32();
    let im = f(a.imag[0]) * f(b.imag[0]) + f(a.imag[1]) * f(b.imag[1]) + f(a.imag[2]) * f(b.imag[2]);
    let mut cos = (f(Half::from_f32(im)) + f(a.real) * f(b.real)) as f64;
    let flip = cos < 0.0;
    cos = cos.abs();
    let (s0, s1) = if 1.0 - cos > 0.00001 {
        let theta = h(cos.acos()).to_f64();
        let sin = h(theta.sin()).to_f64();
        (((1.0 - alpha) * theta).sin() / sin, (alpha * theta).sin() / sin)
    } else {
        (1.0 - alpha, alpha)
    };
    let (s0, s1) = (h(s0), h(if flip { -s1 } else { s1 }));
    let mul = |s: Half, x: Half| Half::from_f32(f(s) * f(x));
    let mix = |x: Half, y: Half| Half::from_f32(f(mul(s0, x)) + f(mul(s1, y)));
    Quat {
        real: mix(a.real, b.real),
        imag: [mix(a.imag[0], b.imag[0]), mix(a.imag[1], b.imag[1]), mix(a.imag[2], b.imag[2])],
    }
}

pub fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn length(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}
pub fn normalize(a: [f64; 3]) -> [f64; 3] {
    let l = length(a).max(1e-10);
    a.map(|x| x / l)
}
/// `GfLerp`: `(1-t)*a + t*b`, evaluated in the same order as the reference.
pub fn lerp(t: f64, a: f64, b: f64) -> f64 {
    (1.0 - t) * a + t * b
}

/// A 4x4 double matrix in row-vector convention.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Mat4d(pub [[f64; 4]; 4]);

impl Default for Mat4d {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat4d {
    pub const IDENTITY: Mat4d = Mat4d([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);

    pub fn translation(t: [f64; 3]) -> Self {
        let mut m = Self::IDENTITY;
        m.0[3][..3].copy_from_slice(&t);
        m
    }
    pub fn scale(s: [f64; 3]) -> Self {
        let mut m = Self::IDENTITY;
        for i in 0..3 {
            m.0[i][i] = s[i];
        }
        m
    }
    /// Rotation matrix for a (not necessarily unit) quaternion.
    pub fn rotation(q: Quatd) -> Self {
        let (r, [x, y, z]) = (q.real, q.imag);
        let mut m = Self::IDENTITY;
        m.0[0][0] = 1.0 - 2.0 * (y * y + z * z);
        m.0[0][1] = 2.0 * (x * y + z * r);
        m.0[0][2] = 2.0 * (z * x - y * r);
        m.0[1][0] = 2.0 * (x * y - z * r);
        m.0[1][1] = 1.0 - 2.0 * (z * z + x * x);
        m.0[1][2] = 2.0 * (y * z + x * r);
        m.0[2][0] = 2.0 * (z * x + y * r);
        m.0[2][1] = 2.0 * (y * z - x * r);
        m.0[2][2] = 1.0 - 2.0 * (y * y + x * x);
        m
    }
    pub fn axis_angle(axis: [f64; 3], degrees: f64) -> Self {
        Self::rotation(Quatd::from_axis_angle(axis, degrees))
    }

    pub fn transpose(&self) -> Self {
        let mut m = [[0.0; 4]; 4];
        for (i, row) in m.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = self.0[j][i];
            }
        }
        Mat4d(m)
    }

    /// The 2x2 minors of the top and bottom halves, shared by the determinant
    /// and the inverse.
    fn minors(&self) -> ([f64; 6], [f64; 6]) {
        let m = &self.0;
        let f = |a: usize, b: usize, i: usize, j: usize| m[a][i] * m[b][j] - m[b][i] * m[a][j];
        const P: [(usize, usize); 6] = [(0, 1), (0, 2), (0, 3), (1, 2), (1, 3), (2, 3)];
        (P.map(|(i, j)| f(0, 1, i, j)), P.map(|(i, j)| f(2, 3, i, j)))
    }

    pub fn determinant(&self) -> f64 {
        let (s, c) = self.minors();
        s[0] * c[5] - s[1] * c[4] + s[2] * c[3] + s[3] * c[2] - s[4] * c[1] + s[5] * c[0]
    }

    /// The inverse, or `None` when the matrix is singular.
    pub fn inverse(&self) -> Option<Self> {
        let det = self.determinant();
        if det.abs() <= 0.0 || !det.is_finite() {
            return None;
        }
        let (s, c) = self.minors();
        let m = &self.0;
        let k = 1.0 / det;
        Some(Mat4d([
            [
                (m[1][1] * c[5] - m[1][2] * c[4] + m[1][3] * c[3]) * k,
                (-m[0][1] * c[5] + m[0][2] * c[4] - m[0][3] * c[3]) * k,
                (m[3][1] * s[5] - m[3][2] * s[4] + m[3][3] * s[3]) * k,
                (-m[2][1] * s[5] + m[2][2] * s[4] - m[2][3] * s[3]) * k,
            ],
            [
                (-m[1][0] * c[5] + m[1][2] * c[2] - m[1][3] * c[1]) * k,
                (m[0][0] * c[5] - m[0][2] * c[2] + m[0][3] * c[1]) * k,
                (-m[3][0] * s[5] + m[3][2] * s[2] - m[3][3] * s[1]) * k,
                (m[2][0] * s[5] - m[2][2] * s[2] + m[2][3] * s[1]) * k,
            ],
            [
                (m[1][0] * c[4] - m[1][1] * c[2] + m[1][3] * c[0]) * k,
                (-m[0][0] * c[4] + m[0][1] * c[2] - m[0][3] * c[0]) * k,
                (m[3][0] * s[4] - m[3][1] * s[2] + m[3][3] * s[0]) * k,
                (-m[2][0] * s[4] + m[2][1] * s[2] - m[2][3] * s[0]) * k,
            ],
            [
                (-m[1][0] * c[3] + m[1][1] * c[1] - m[1][2] * c[0]) * k,
                (m[0][0] * c[3] - m[0][1] * c[1] + m[0][2] * c[0]) * k,
                (-m[3][0] * s[3] + m[3][1] * s[1] - m[3][2] * s[0]) * k,
                (m[2][0] * s[3] - m[2][1] * s[1] + m[2][2] * s[0]) * k,
            ],
        ]))
    }

    /// Transform a point, including the perspective divide.
    pub fn transform_point(&self, p: [f64; 3]) -> [f64; 3] {
        let m = &self.0;
        let h = |j: usize| p[0] * m[0][j] + p[1] * m[1][j] + p[2] * m[2][j] + m[3][j];
        let w = h(3);
        let k = if w != 0.0 { 1.0 / w } else { 1.0 };
        [h(0) * k, h(1) * k, h(2) * k]
    }

    /// Transform a direction, ignoring translation.
    pub fn transform_dir(&self, p: [f64; 3]) -> [f64; 3] {
        let m = &self.0;
        [0, 1, 2].map(|j| p[0] * m[0][j] + p[1] * m[1][j] + p[2] * m[2][j])
    }
}

impl std::ops::Mul for Mat4d {
    type Output = Mat4d;
    fn mul(self, o: Mat4d) -> Mat4d {
        let mut r = [[0.0; 4]; 4];
        for (i, row) in r.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = self.0[i][0] * o.0[0][j]
                    + self.0[i][1] * o.0[1][j]
                    + self.0[i][2] * o.0[2][j]
                    + self.0[i][3] * o.0[3][j];
            }
        }
        Mat4d(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_undoes_transform() {
        let m = Mat4d::scale([2.0, 3.0, 0.5])
            * Mat4d::axis_angle([1.0, 2.0, 3.0], 37.0)
            * Mat4d::translation([5.0, -6.0, 7.0]);
        let r = m * m.inverse().unwrap();
        for i in 0..4 {
            for j in 0..4 {
                assert!((r.0[i][j] - Mat4d::IDENTITY.0[i][j]).abs() < 1e-12);
            }
        }
        assert!(Mat4d::scale([1.0, 0.0, 1.0]).inverse().is_none());
    }

    #[test]
    fn rotates_the_right_way() {
        // +90 degrees about Z takes +X to +Y.
        let p = Mat4d::axis_angle([0.0, 0.0, 1.0], 90.0).transform_point([1.0, 0.0, 0.0]);
        assert!((p[0]).abs() < 1e-12 && (p[1] - 1.0).abs() < 1e-12);
    }
}
