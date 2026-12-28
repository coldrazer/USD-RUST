//! Stages: the composed scene, with prims, properties, values over time,
//! schema fallbacks and instancing. Ports the core of `pxr/usd/usd`.

mod clips;
mod edit;
mod flatten;
mod prim;
mod resolve;
pub mod schema;
mod stage;

pub use edit::Editor;
pub use prim::{Prim, Property};
pub(crate) use prim::{order_names, Flags, PrimData};
pub use stage::{Interpolation, Stage, StageOptions, Time};

use oxusd_sdf::Path;

/// Replace the longest matching prefix, leaving other paths alone.
pub(crate) fn map_longest(map: &[(Path, Path)], p: &Path) -> Path {
    map.iter()
        .filter(|(a, _)| p.has_prefix(a))
        .max_by_key(|(a, _)| a.depth())
        .map_or_else(|| p.clone(), |(a, b)| p.replace_prefix(a, b))
}
