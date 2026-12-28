//! Transform operations and their composition down the hierarchy.

use crate::Geometry;
use oxusd_gf::{Mat4d, Quatd};
use oxusd_sdf::Value;
use oxusd_stage::{Prim, Time};

const INVERT: &str = "!invert!";
const RESET: &str = "!resetXformStack!";

/// The rotation that `GfRotation` makes of a quaternion: the real part gives
/// the angle and the rest only the axis.
fn rotation(q: Quatd) -> Mat4d {
    let len = oxusd_gf::length(q.imag);
    if len <= 1e-10 {
        return Mat4d::IDENTITY;
    }
    let half = q.real.clamp(-1.0, 1.0).acos();
    Mat4d::rotation(Quatd { real: half.cos(), imag: q.imag.map(|x| x / len * half.sin()) })
}

fn op_matrix(kind: &str, v: &Value, invert: bool) -> Option<Mat4d> {
    const AXES: [[f64; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let sign = if invert { -1.0 } else { 1.0 };
    let axis = |c: char| "XYZ".find(c);
    if kind == "transform" {
        let Value::Matrix4d(m) = v else { return None };
        return if invert { m.inverse() } else { Some(*m) };
    }
    if kind == "orient" {
        let mut q = v.as_quat()?;
        if invert {
            q.imag = q.imag.map(|x| -x);
        }
        return Some(rotation(q));
    }
    if let Some(x) = v.as_f64() {
        let i = axis(kind.chars().last()?)?;
        let mut t = [0.0; 3];
        return Some(match &kind[..kind.len() - 1] {
            "rotate" => Mat4d::axis_angle(AXES[i], sign * x),
            "translate" => {
                t[i] = sign * x;
                Mat4d::translation(t)
            }
            "scale" => {
                // As in the reference, the inverse of a single-axis scale
                // negates it.
                t = [1.0; 3];
                t[i] = sign * x;
                Mat4d::scale(t)
            }
            _ => return None,
        });
    }
    let x = v.as_vec3()?;
    match kind {
        "translate" => Some(Mat4d::translation(x.map(|c| sign * c))),
        "scale" => Some(Mat4d::scale(if invert { x.map(|c| 1.0 / c) } else { x })),
        _ => {
            let order: Vec<usize> = kind.strip_prefix("rotate")?.chars().map(axis).collect::<Option<_>>()?;
            if order.len() != 3 {
                return None;
            }
            let turn = |i: usize| Mat4d::axis_angle(AXES[i], sign * x[i]);
            let (a, b, c) = (turn(order[0]), turn(order[1]), turn(order[2]));
            Some(if invert { c * b * a } else { a * b * c })
        }
    }
}

impl Geometry {
    /// A prim's own transform, and whether it ignores its ancestors'.
    pub fn local_transform(&self, prim: &Prim) -> (Mat4d, bool) {
        let mut m = Mat4d::IDENTITY;
        if !prim.is_a("Xformable") {
            return (m, false);
        }
        let Some(Value::TokenArray(order)) = prim.get("xformOpOrder", Time::Default) else { return (m, false) };
        let mut i = order.len();
        while i > 0 {
            i -= 1;
            let name = order[i].as_str();
            let bare = name.strip_prefix(INVERT).unwrap_or(name);
            if i > 0 {
                // An op next to its own inverse, as for a pivot, cancels.
                let next = order[i - 1].as_str();
                if next != name && next.strip_prefix(INVERT).unwrap_or(next) == bare {
                    i -= 1;
                    continue;
                }
            }
            if name == RESET {
                return (m, true);
            }
            let kind = bare.split(':').nth(1).unwrap_or("");
            let op = prim.get(bare, self.time).and_then(|v| op_matrix(kind, &v, bare.len() != name.len()));
            if let Some(op) = op {
                m = m * op;
            }
        }
        (m, false)
    }

    /// The transform from a prim's space to the stage's.
    pub fn world_transform(&self, prim: &Prim) -> Mat4d {
        if let Some(m) = self.world.borrow().get(prim.path()) {
            return *m;
        }
        let (local, reset) = self.local_transform(prim);
        let m = match prim.parent().filter(|_| !reset) {
            Some(p) => local * self.world_transform(&p),
            None => local,
        };
        self.world.borrow_mut().insert(prim.path().clone(), m);
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_ops_cancel() {
        let x = Value::Vec3d([10.0, -20.0, 30.0]);
        let q = Value::Quatd(Quatd { real: 0.6, imag: [0.0, 0.8, 0.0] });
        for (kind, v) in [("rotateXYZ", &x), ("rotateZXY", &x), ("translate", &x), ("scale", &x), ("orient", &q)] {
            let m = op_matrix(kind, v, false).unwrap() * op_matrix(kind, v, true).unwrap();
            for r in 0..4 {
                for c in 0..4 {
                    assert!((m.0[r][c] - Mat4d::IDENTITY.0[r][c]).abs() < 1e-12, "{kind}");
                }
            }
        }
    }

    #[test]
    fn rotation_order_reads_left_to_right() {
        // Row vectors: rotateXYZ turns about X first.
        let m = op_matrix("rotateXYZ", &Value::Vec3d([90.0, 0.0, 90.0]), false).unwrap();
        let p = m.transform_point([0.0, 1.0, 0.0]);
        assert!((p[2] - 1.0).abs() < 1e-12 && p[0].abs() < 1e-12, "{p:?}");
    }
}
