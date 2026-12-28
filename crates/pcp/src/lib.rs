//! The composition engine: turns layers full of sublayers, references,
//! payloads, inherits, specializes, variants and relocates into an ordered
//! list of opinions for each prim. Ports `pxr/usd/pcp` in its USD mode.

mod cache;
mod graph;
mod index;
mod map;
mod stack;

pub use cache::{Cache, Payloads, PrimIndex, Targets};
pub use graph::{ArcType, Graph, Node, NodeId, Site};
pub use map::MapFunction;
pub use stack::{time_codes_per_second, LayerStack, StackLayer};
