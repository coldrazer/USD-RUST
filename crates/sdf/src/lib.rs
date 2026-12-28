//! Scene description: paths, values, layers and the file formats.
//!
//! Ports `pxr/usd/sdf` along with the parts of `ar`, `vt` and `ts` it rests on.

mod array_edit;
mod codec;
mod compose;
mod layer;
mod listop;
mod path;
pub mod schema;
mod spline;
mod token;
mod types;
mod unicode;
pub mod value;

pub use array_edit::{default_elem, ArrayEdit, Edit, END};
pub use compose::Transform;
pub use layer::{keys, Layer, LayerData, Spec};
pub use listop::{apply_order, ListOp, ListOpKind};
pub use path::{Elem as PathElem, Path};
pub use spline::*;
pub use token::{dictionary_cmp, Token};
pub use types::*;
pub use value::{Dict, Elem, Kind, Value};

pub mod pathexpr;
mod usda_parse;
mod usda_write;
mod usdc_read;
mod usdc_write;
pub use usda_parse::{parse_usda, parse_value, ParseError, MAX_VERSION};
pub use usda_write::write_usda;
pub use usdc_read::{parse_usdc, CrateError};
pub use usdc_write::write_usdc;

mod store;
pub mod varexpr;
mod zip;
pub use store::{join_package, normalize as normalize_asset_path, read_layer, save_layer, split_package, LayerStore};
pub use zip::{read_zip, write_zip, ZipEntry};
