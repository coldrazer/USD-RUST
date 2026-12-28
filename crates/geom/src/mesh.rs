//! Mesh topology.

use oxusd_sdf::Value;
use oxusd_stage::{Prim, Time};
use std::collections::HashSet;

/// A mesh's geometry at one time.
#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub points: Vec<[f64; 3]>,
    pub face_vertex_counts: Vec<i32>,
    pub face_vertex_indices: Vec<i32>,
    pub holes: Vec<i32>,
    pub left_handed: bool,
    /// `none` for a polygon mesh, otherwise the subdivision surface's scheme.
    pub subdivision_scheme: String,
}

impl Mesh {
    /// Read a `Mesh` prim. `None` if it is something else or has no points.
    pub fn read(prim: &Prim, time: impl Into<Time>) -> Option<Mesh> {
        let time = time.into();
        if !prim.is_a("Mesh") {
            return None;
        }
        let ints = |n: &str| prim.get(n, time).and_then(|v| v.slice::<i32>().map(<[i32]>::to_vec)).unwrap_or_default();
        let text = |n: &str| prim.get(n, time).as_ref().and_then(Value::as_str).unwrap_or("").to_string();
        Some(Mesh {
            points: prim.get("points", time)?.as_vec3_array()?,
            face_vertex_counts: ints("faceVertexCounts"),
            face_vertex_indices: ints("faceVertexIndices"),
            holes: ints("holeIndices"),
            left_handed: text("orientation") == "leftHanded",
            subdivision_scheme: text("subdivisionScheme"),
        })
    }

    /// Check that faces and indices agree with each other and the points.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(c) = self.face_vertex_counts.iter().find(|c| **c < 0) {
            return Err(format!("face with {c} vertices"));
        }
        let total: i64 = self.face_vertex_counts.iter().map(|c| *c as i64).sum();
        if total != self.face_vertex_indices.len() as i64 {
            return Err(format!("faces use {total} vertices but there are {} indices", self.face_vertex_indices.len()));
        }
        match self.face_vertex_indices.iter().find(|i| **i < 0 || **i as usize >= self.points.len()) {
            Some(i) => Err(format!("index {i} is out of range for {} points", self.points.len())),
            None => Ok(()),
        }
    }

    /// Triangles as positions in `points`, wound counter-clockwise.
    pub fn triangles(&self) -> Vec<[u32; 3]> {
        let at = |i: usize| self.face_vertex_indices.get(i).copied().unwrap_or(0) as u32;
        triangulate(&self.face_vertex_counts, &self.holes, self.left_handed).into_iter().map(|t| t.map(|i| at(i as usize))).collect()
    }
}

/// Split faces into fans of triangles. Results index into the mesh's face
/// vertices, so the same triangles work for face-varying data.
pub fn triangulate(counts: &[i32], holes: &[i32], left_handed: bool) -> Vec<[u32; 3]> {
    let holes: HashSet<i32> = holes.iter().copied().collect();
    let mut out = vec![];
    let mut start = 0u32;
    for (face, &n) in counts.iter().enumerate() {
        let n = n.max(0) as u32;
        if n >= 3 && !holes.contains(&(face as i32)) {
            for k in 1..n - 1 {
                let (a, b) = (start + k, start + k + 1);
                out.push(if left_handed { [start, b, a] } else { [start, a, b] });
            }
        }
        start += n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fans_skip_holes_and_keep_offsets() {
        assert_eq!(triangulate(&[4, 3, 3], &[1], false), [[0, 1, 2], [0, 2, 3], [7, 8, 9]]);
        assert_eq!(triangulate(&[3, 2], &[], true), [[0, 2, 1]]);
    }
}
