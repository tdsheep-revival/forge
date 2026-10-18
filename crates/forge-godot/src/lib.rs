//! The engine half of a map scene export, as a Godot GDExtension.
//!
//! This crate is a build tool and nothing else. The host stages one throwaway
//! Godot project per build, copies this library into it and runs the tracked
//! bootstrap script, which hands the batch of every rebuilt map's scenes to
//! [`scene::ForgeGodotSceneBuilder`]. What comes back is a compressed scene the
//! engine saved itself for each job plus the report that names the files it
//! wrote; no delivered artifact links against this library and it is never
//! loaded by a shipped project.
//!
//! The job and the report are the types `tdsheep-forge` already defines, so the
//! wire form has exactly one definition on both sides of the process boundary
//! and a stale library is rejected by revision instead of being read wrongly.

use godot::prelude::*;

pub mod image;
pub mod job;
pub mod nodes;
pub mod scene;

/// The extension library the export project loads.
///
/// Registering it is all this type does: the scene builder is the class the
/// bootstrap script instantiates.
struct ForgeGodot;

#[gdextension]
unsafe impl ExtensionLibrary for ForgeGodot {}
