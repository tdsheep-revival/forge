//! The tracked lock: what the playground consumes, and the hash of every byte.
//!
//! The lock is the repository's record of the delivery the playground is allowed
//! to consume: the logical inputs each record describes, every delivered file with
//! its hash, and the aggregate of those hashes. It is written readably and with
//! sorted keys, so re-locking an unchanged delivery changes nothing.

use std::collections::BTreeMap;
use std::path::Path;
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::build::fingerprint;
use crate::build::provenance::ConversionRecord;
use crate::build::staging::install_bytes;
use crate::wire;

/// The lock file's name inside the playground.
pub const LOCK_NAME: &str = "assets.lock.json";

/// Schema of the lock.
///
/// The number deliberately differs from the reference implementation's schema, so
/// a lock the other implementation wrote is reported stale instead of being read
/// as if it described the same delivery.
pub const LOCK_SCHEMA: u32 = 2;

/// What one conversion record contributes to the lock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockInput {
    /// Recipe the record belongs to.
    pub recipe: String,
    /// Resource the record belongs to, or a reserved name.
    pub resource: String,
    /// Fingerprint of the manifest projection the catalog was rendered from.
    pub catalog_fingerprint: String,
    /// Fingerprint of the inputs that shaped the delivered artwork.
    pub artwork_fingerprint: String,
    /// Fingerprint of the artwork and the toolchain.
    pub build_fingerprint: String,
    /// Every input byte the conversion consumed, by role.
    pub consumed: BTreeMap<String, String>,
    /// Aggregate of the record's delivered file hashes.
    pub delivery_hash: String,
}

impl LockInput {
    /// Describes one record.
    pub fn of(record: &ConversionRecord) -> Self {
        Self {
            recipe: record.recipe.clone(),
            resource: record.resource.clone(),
            catalog_fingerprint: record.catalog_fingerprint.clone(),
            artwork_fingerprint: record.artwork_fingerprint.clone(),
            build_fingerprint: record.build_fingerprint.clone(),
            consumed: record.consumed.clone(),
            delivery_hash: record.delivery_hash.clone(),
        }
    }
}

/// The tracked description of what the playground consumes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    /// Schema this lock was written with.
    pub schema: u32,
    /// The Godot resource namespace the described files live under.
    pub namespace: String,
    /// One entry per conversion record, ordered by recipe and resource.
    pub inputs: Vec<LockInput>,
    /// Every delivered file, by delivery-relative path, with its hash.
    pub files: BTreeMap<String, String>,
    /// Aggregate of [`Self::files`].
    pub aggregate: String,
}

impl Lock {
    /// Describes a delivery from its records and its delivered file hashes.
    pub fn describe(
        namespace: &str,
        records: &[ConversionRecord],
        files: &BTreeMap<String, String>,
    ) -> Self {
        Self {
            schema: LOCK_SCHEMA,
            namespace: namespace.to_string(),
            inputs: records.iter().map(LockInput::of).collect(),
            aggregate: fingerprint::aggregate(files),
            files: files.clone(),
        }
    }

    /// Reads the lock, or reports that there is none to compare against.
    ///
    /// A lock that cannot be read or was written by another schema is treated as
    /// absent, so the caller asks for `--update-lock` rather than trusting it.
    pub fn load(path: &Path) -> Option<Self> {
        let text = fs::read_to_string(path).ok()?;
        let lock: Self = serde_json::from_str(&text).ok()?;
        (lock.schema == LOCK_SCHEMA).then_some(lock)
    }

    /// Writes the lock readably, with sorted keys.
    pub fn write(&self, path: &Path) -> io::Result<()> {
        let bytes = wire::stable_json(self).map_err(io::Error::other)?;
        install_bytes(path, &bytes).map(|_| ())
    }
}
