//! Reusable SWF source adaptation, timeline evaluation, and vector symbol generation.
//!
//! `framewright` turns authored Flash sources into resource-neutral vector symbols
//! and stepped placement timelines. It never reads repository paths, a Godot
//! project, or application state: every input arrives as bytes or as an explicit
//! argument, and every output is an owned value.
//!
//! The source format is implemented by the pinned Ruffle crates. This library
//! owns the adaptation boundary: strict framing that rejects damaged inputs, an
//! owned model with no borrowed decoder types, and explicit rejection of every
//! reachable feature the model cannot represent.

pub mod core;
pub mod render;
pub mod script;
pub mod shape;
pub mod source;
pub mod timeline;

#[cfg(feature = "fixtures")]
pub mod fixtures;
