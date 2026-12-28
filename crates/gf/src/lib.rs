//! Linear algebra and number formatting, ported from `pxr/base/gf` and the
//! numeric parts of `pxr/base/tf/stringUtils`.
//!
//! Matrices use USD's row-vector convention: `p' = p * M`, with translation in
//! the last row.

mod fmt;
mod half;
mod linalg;
mod range;

pub use fmt::{fmt_f32, fmt_f64, fmt_g6, write_f32, write_f64};
pub use half::Half;
pub use linalg::{Mat2d, Mat3d, Mat4d, Quat, Quatd, Quatf, Quath};
pub use linalg::{cross, dot, length, lerp, normalize, slerp, slerp_f32, slerp_half};
pub use range::{BBox3d, Range3d};
