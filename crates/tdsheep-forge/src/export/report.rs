//! What a Godot scene export reports back.
//!
//! The engine process is the only writer of the scene, so its report is the
//! only evidence that one exists. Every delivered file it names carries the
//! digest of the bytes that were written, and the host re-reads and re-hashes
//! each one before the delivery accepts it: a report is a claim, not proof.

use serde::{Deserialize, Serialize};

use crate::compile::map::MapDiagnostics;

/// What one scene export produced.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExportReport {
    /// Contract revision the extension was built with.
    pub contract: u32,
    /// Whether the scene was built, saved, reloaded and inspected.
    pub ok: bool,
    /// Every file the extension wrote, with its digest.
    pub files: Vec<ExportedFile>,
    /// How many nodes the saved scene holds.
    pub nodes: usize,
    /// What the compiler measured, echoed back unchanged.
    pub diagnostics: MapDiagnostics,
    /// What went wrong, when it did.
    pub errors: Vec<String>,
}

/// One file a scene export wrote.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExportedFile {
    /// The file's path inside the export project.
    pub path: String,
    /// SHA-256 digest of the file's bytes, as lowercase hexadecimal.
    pub sha256: String,
}
