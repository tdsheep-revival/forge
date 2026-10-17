//! SVG rendering of ordered drawing paths and of whole static symbols.
//!
//! A shape renders to one `<path>` per drawing path, in list order, plus the
//! `<defs>` a gradient fill or stroke needs. Identities are assigned in path
//! order, so the same shape always renders to the same bytes. Above that,
//! [`effects`] bakes color transforms and authored filters into wrapper
//! elements, and [`symbols`] decides which characters are static artwork and
//! renders their reusable bodies.

pub mod effects;
pub mod svg;
pub mod symbols;

pub use svg::{SvgBody, SvgOptions};
