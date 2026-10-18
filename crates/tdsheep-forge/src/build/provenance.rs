//! Durable provenance for one converted resource.
//!
//! A record is what lets a later build skip work: the fingerprints the conversion
//! was made from, every input byte it consumed, the delivered files with their
//! hashes and the aggregate delivery hash, the diagnostics it reported, and the
//! toolchain it ran with. A record never holds an absolute path or a timestamp,
//! so the same conversion always writes the same bytes.
//!
//! Records live under `intermediate/records/<recipe>/<resource>.json`. Three
//! resource names are reserved: `_shared` names the files a corpus stage produced
//! for several resources, `_catalog` names a recipe's delivered catalog, and
//! `_runtime` names the delivered runtime layer, which belongs to no recipe and
//! therefore has its record at the records root.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::fingerprint::{self, CompilerIdentity};
use super::staging::install_bytes;
use crate::wire;

/// Schema of a conversion record.
///
/// The number deliberately differs from the reference implementation's schema:
/// its records describe a different layout, so a stale record is rejected outright
/// instead of being read as if its fields meant the same thing. It is also bumped
/// whenever a field's shape changes, as the compiler identity did when it grew
/// from one digest into the parts the reuse gate reports.
pub const RECORD_SCHEMA: u32 = 3;

/// Reserved recipe and resource name of the delivered runtime layer.
pub const RUNTIME: &str = "_runtime";

/// Reserved resource name of a recipe's delivered catalog record.
pub const CATALOG: &str = "_catalog";

/// Returns the record path of one resource of one recipe.
pub fn record_path(records: &Path, recipe: &str, resource: &str) -> PathBuf {
    records.join(recipe).join(format!("{resource}.json"))
}

/// Returns the record path of the delivered runtime layer.
///
/// The runtime layer belongs to no recipe, so its record sits at the records root
/// under the reserved `_runtime` name, exactly as the reference records it.
pub fn runtime_record_path(records: &Path) -> PathBuf {
    records.join(format!("{RUNTIME}.json"))
}

/// The normalized conversion options a resource fingerprint covers.
///
/// Only what a recipe actually converts with enters here, so an unrelated build
/// option never invalidates artwork. The overrides are keyed by character id, so
/// the same set of overrides always serializes the same way, and a recipe that
/// converts with options of its own records them in `conversion` under their
/// own names instead of widening this type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Options {
    /// Name of the conversion profile the build ran under.
    pub profile: String,
    /// Nested-clip frame rates this resource overrides, by character id.
    pub sprite_frame_rates: BTreeMap<String, f64>,
    /// Options a recipe defines for itself, by name.
    ///
    /// An empty map is omitted, so a recipe without options of its own keeps
    /// recording exactly the two fields it always recorded.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub conversion: BTreeMap<String, Value>,
}

impl Options {
    /// Builds options from the profile and a resource's own overrides.
    pub fn new(profile: &str, sprite_frame_rates: BTreeMap<String, f64>) -> Self {
        Self {
            profile: profile.to_string(),
            sprite_frame_rates,
            conversion: BTreeMap::new(),
        }
    }

    /// Records one recipe-defined option.
    pub fn with(mut self, name: &str, value: Value) -> Self {
        self.conversion.insert(name.to_string(), value);
        self
    }
}

/// Durable provenance for one converted resource.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConversionRecord {
    /// Schema this record was written with.
    pub schema: u32,
    /// Recipe the record belongs to.
    pub recipe: String,
    /// Resource the record belongs to, or a reserved name.
    pub resource: String,
    /// Fingerprint of the inputs that shape the delivered artwork.
    pub artwork_fingerprint: String,
    /// Fingerprint of the manifest projection the catalog was rendered from.
    pub catalog_fingerprint: String,
    /// Fingerprint of the artwork and the probed toolchain.
    pub build_fingerprint: String,
    /// Compiler identity of the build that wrote the record.
    pub compiler_identity: CompilerIdentity,
    /// The normalized options, absent for a record that converts nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Options>,
    /// Every input byte the conversion consumed, by role.
    #[serde(default)]
    pub consumed: BTreeMap<String, String>,
    /// Delivered files, by delivery-relative path, with their hashes.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// Aggregate of [`Self::files`], recomputed on every write.
    #[serde(default)]
    pub delivery_hash: String,
    /// The diagnostics the conversion reported, recorded verbatim.
    #[serde(default)]
    pub diagnostics: Value,
    /// Versions of the external tools the build probed.
    #[serde(default)]
    pub toolchain: BTreeMap<String, Option<String>>,
}

impl Default for ConversionRecord {
    /// Returns an empty record carrying the current schema.
    fn default() -> Self {
        Self {
            schema: RECORD_SCHEMA,
            recipe: String::new(),
            resource: String::new(),
            artwork_fingerprint: String::new(),
            catalog_fingerprint: String::new(),
            build_fingerprint: String::new(),
            compiler_identity: CompilerIdentity::default(),
            options: None,
            consumed: BTreeMap::new(),
            files: BTreeMap::new(),
            delivery_hash: String::new(),
            diagnostics: Value::Null,
            toolchain: BTreeMap::new(),
        }
    }
}

/// Reads a record, or reports that there is none to honor.
///
/// A record that cannot be read, is not a record, or was written by another
/// schema is treated as absent: the resource it described then converts again
/// instead of being reused on a guess.
pub fn load_record(path: &Path) -> Option<ConversionRecord> {
    let text = fs::read_to_string(path).ok()?;
    let record: ConversionRecord = serde_json::from_str(&text).ok()?;
    (record.schema == RECORD_SCHEMA).then_some(record)
}

/// Writes a record, recomputing its delivery hash from the files it lists.
///
/// The hash is derived, so it is recomputed here rather than trusted: a record on
/// disk always agrees with its own file list, and an unchanged record never
/// rewrites the file.
pub fn write_record(path: &Path, record: &ConversionRecord) -> Result<(), RecordError> {
    let mut record = record.clone();
    record.delivery_hash = fingerprint::aggregate(&record.files);
    let bytes = wire::stable_json(&record).map_err(|source| RecordError::Encode {
        path: display(path),
        source,
    })?;
    install_bytes(path, &bytes)
        .map(|_| ())
        .map_err(|source| RecordError::Io {
            path: display(path),
            source,
        })
}

/// Whether every delivered file a record lists is still there with its hash.
///
/// A file that is missing, modified or unreadable counts as changed: the recorded
/// bundle is then no longer what is delivered, so it converts again.
pub fn record_is_current(record: &ConversionRecord, delivery_root: &Path) -> bool {
    record.files.iter().all(|(relative, digest)| {
        fingerprint::sha256_file(&delivery_root.join(relative)).is_ok_and(|hash| hash == *digest)
    })
}

/// Prefers a stable relative path in diagnostics.
///
/// A path outside `root` is reported as it is: a diagnostic may name where a
/// caller pointed the build, even though no record ever contains that.
pub fn relative_display(path: &Path, root: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let display = resolved.strip_prefix(&root).unwrap_or(&resolved);
    display.to_string_lossy().replace('\\', "/")
}

/// Why a record could not be written.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    /// The record could not be encoded.
    #[error("could not encode the record for {path}: {source}")]
    Encode {
        /// Record that could not be encoded.
        path: String,
        /// What the encoder reported.
        #[source]
        source: serde_json::Error,
    },
    /// The record could not be installed.
    #[error("could not write {path}: {source}")]
    Io {
        /// Record that could not be installed.
        path: String,
        /// What the file system reported.
        #[source]
        source: io::Error,
    },
}

/// Renders a path for diagnostics.
fn display(path: &Path) -> String {
    path.display().to_string()
}
