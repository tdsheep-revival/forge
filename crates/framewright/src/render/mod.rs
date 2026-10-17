//! SVG rendering of ordered drawing paths.
//!
//! A shape renders to one `<path>` per drawing path, in list order, plus the
//! `<defs>` a gradient fill or stroke needs. Identities are assigned in path
//! order, so the same shape always renders to the same bytes.

pub mod svg;

pub use svg::{SvgBody, SvgOptions};
