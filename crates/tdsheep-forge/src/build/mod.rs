//! The manifest-driven build: select, convert, publish, record and reuse.
//!
//! Every resource converts independently and publishes through staging, so one
//! broken source neither stops the build nor damages the delivery: its failure is
//! recorded under `intermediate/failures/`, the previously delivered bundle, its
//! catalog entry and its share of the ownership ledger stay exactly as they were,
//! and the run reports a nonzero exit after converting everything else.
//!
//! A resource that is already delivered and whose fingerprints still match reuses
//! its record instead of converting again; [`orchestrator`] owns that gate and the
//! ledger of files the converter owns, [`fingerprint`] owns the canonical
//! fingerprints the gate compares, [`source_digest`] owns the tree digest the
//! compiler identity is built from, and [`provenance`] owns the records they are
//! read from and written to.

pub mod context;
pub mod fingerprint;
pub mod orchestrator;
pub mod provenance;
pub mod publish;
pub mod source_digest;
pub mod staging;

use std::collections::BTreeMap;
use std::io;

pub use context::{BuildKind, BuildOptions, BuildPaths, Profile, Recipe};
/// Runs one build over explicit paths.
pub use orchestrator::run;

use crate::delivery;
use crate::manifest::ManifestError;

/// Why a build could not run at all.
///
/// A single resource's failure is not a build error: it is recorded and reported,
/// and the build continues.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// The manifest could not be read or interpreted.
    #[error("{0}")]
    Manifest(#[from] ManifestError),
    /// The command line asked for something the manifest cannot satisfy.
    #[error("{0}")]
    Usage(String),
    /// A delivered artifact could not be assembled.
    #[error("{0}")]
    Delivery(#[from] delivery::DeliveryError),
    /// A canonical fingerprint could not be encoded.
    #[error("{0}")]
    Fingerprint(#[from] serde_json::Error),
    /// A conversion record could not be written.
    #[error("{0}")]
    Record(#[from] provenance::RecordError),
    /// An external tool a recipe needs could not be resolved or run.
    #[error("{0}")]
    Tool(#[from] crate::export::ExportError),
    /// A location the build needs could not be prepared.
    #[error("could not access {path}: {source}")]
    Io {
        /// The location that failed.
        path: String,
        /// What the file system reported.
        #[source]
        source: io::Error,
    },
}

impl BuildError {
    /// The process exit code this failure deserves.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Manifest(_) | Self::Usage(_) => 2,
            Self::Tool(error) => error.exit_code(),
            Self::Delivery(_) | Self::Fingerprint(_) | Self::Record(_) | Self::Io { .. } => 1,
        }
    }
}

/// How one resource ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The resource converted and published.
    Ok,
    /// The resource was already delivered and its record still matched.
    Reused,
    /// The resource failed; the previous delivery stands.
    Error,
}

impl Status {
    /// Returns the recorded status name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Reused => "reused",
            Self::Error => "error",
        }
    }
}

/// The result of one resource conversion attempt.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// Recipe the resource belongs to.
    pub recipe: String,
    /// Resource that was converted, reused or failed.
    pub resource: String,
    /// How it ended.
    pub status: Status,
    /// Delivered paths, relative to the delivery root.
    pub files: Vec<String>,
    /// What went wrong, for a failed resource.
    pub error: Option<String>,
}

/// What one build produced.
#[derive(Clone, Debug, Default)]
pub struct BuildReport {
    /// One outcome per selected resource, in selection order.
    pub outcomes: Vec<Outcome>,
}

impl BuildReport {
    /// Every failed outcome.
    pub fn failures(&self) -> impl Iterator<Item = &Outcome> {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.status == Status::Error)
    }

    /// How many outcomes each status holds, ordered by status name.
    pub fn counts(&self) -> BTreeMap<&'static str, usize> {
        let mut counts = BTreeMap::new();
        for outcome in &self.outcomes {
            *counts.entry(outcome.status.name()).or_insert(0) += 1;
        }
        counts
    }

    /// The process exit code this report deserves.
    pub fn exit_code(&self) -> i32 {
        if self.outcomes.is_empty() {
            return 0;
        }
        i32::from(self.failures().next().is_some())
    }
}
