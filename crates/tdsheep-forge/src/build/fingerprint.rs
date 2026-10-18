//! Canonical SHA-256 fingerprints over normalized JSON projections.
//!
//! A fingerprint is the digest of a JSON projection encoded with sorted keys and
//! no insignificant whitespace, so two builds that consumed the same inputs
//! produce the same digest whatever order the values were assembled in. Only the
//! consumed projection may enter it: a projection never carries an absolute path,
//! a timestamp, or a manifest field the conversion does not read.
//!
//! Three fingerprints decide whether a resource converts again:
//!
//! - the artwork fingerprint covers the source bytes, the normalized conversion
//!   options, the corpus stage a shared recipe produced, the compiler identity and
//!   the delivered runtime layer;
//! - the catalog fingerprint covers the resource's manifest projection alone, so a
//!   manifest-only edit refreshes a catalog without recompiling artwork;
//! - the build fingerprint covers the artwork fingerprint and the versions of the
//!   external tools the build probed.
//!
//! The compiler identity comes from `build.rs`, which digests the sources of the
//! crates that convert or write delivered files, the embedded `runtime/` tree,
//! and the resolved dependency graph — the checked-in `Cargo.lock`, the resolved
//! versions of `framewright` and `tdsheep-forge`, and `rustc -vV`. A source or
//! dependency change therefore invalidates artwork instead of reusing a bundle
//! that was built by different code. The Godot extension binary is resolved at
//! run time, the way the pipeline resolves it, so a build that launches another
//! extension is also a different compiler.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, io, thread};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::provenance::Options;
use crate::wire;

/// Recorded for [`CompilerIdentity::extension`] when no extension is present.
pub const ABSENT_EXTENSION: &str = "absent";

/// The parts of the compiler identity, each the digest of one component.
///
/// The record keeps the parts separate rather than one folded digest so the reuse
/// gate can name which part moved on, telling an operator why artwork is being
/// recompiled.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompilerIdentity {
    /// The sources of the crates that convert or write delivered files.
    pub sources: String,
    /// The embedded delivered runtime layer.
    pub runtime: String,
    /// The resolved dependency graph and the compiler that built it.
    pub toolchain: String,
    /// The digest of the launched Godot extension, or [`ABSENT_EXTENSION`].
    pub extension: String,
}

impl CompilerIdentity {
    /// Returns the identity of the running build.
    ///
    /// The source, runtime and toolchain parts are baked in by `build.rs`; the
    /// extension is resolved the way the pipeline resolves it, so pointing the
    /// build at another extension binary moves the identity.
    pub fn current() -> Self {
        Self {
            sources: env!("TDSHEEP_FORGE_COMPILER_SOURCES").to_string(),
            runtime: env!("TDSHEEP_FORGE_COMPILER_RUNTIME").to_string(),
            toolchain: env!("TDSHEEP_FORGE_COMPILER_TOOLCHAIN").to_string(),
            extension: extension_digest(),
        }
    }

    /// Returns the names of the parts that differ from `other`, in fixed order.
    pub fn differing_parts(&self, other: &Self) -> Vec<&'static str> {
        let mut parts = Vec::new();
        if self.sources != other.sources {
            parts.push("sources");
        }
        if self.runtime != other.runtime {
            parts.push("runtime");
        }
        if self.toolchain != other.toolchain {
            parts.push("toolchain");
        }
        if self.extension != other.extension {
            parts.push("extension");
        }
        parts
    }
}

/// Returns the digest of the extension library the build launches.
///
/// A library that cannot be resolved or read records [`ABSENT_EXTENSION`] rather
/// than being left out: a build that runs without the extension is a different
/// compiler than one that runs with it.
fn extension_digest() -> String {
    crate::export::extension_library()
        .ok()
        .and_then(|path| sha256_file(&path).ok())
        .unwrap_or_else(|| ABSENT_EXTENSION.to_string())
}

/// External tools whose version a build records when it finds them.
///
/// Neither is required to convert a monster, but a delivery assembled with a
/// different engine or rasteriser is a different delivery, so the versions
/// participate in the build fingerprint.
pub const OPTIONAL_TOOLS: [&str; 2] = ["godot", "resvg"];

/// How long one tool may take to report its version.
const VERSION_DEADLINE: Duration = Duration::from_secs(60);

/// How often a probe looks at the tool it started.
const PROBE_INTERVAL: Duration = Duration::from_millis(10);

/// The versions the external tools reported, by tool name, in name order.
///
/// Only the reported version text is kept, never the resolved path, so a record
/// never carries a location that differs between machines.
pub type Toolchain = BTreeMap<String, Option<String>>;

/// Returns the SHA-256 digest of `payload` as lowercase hexadecimal.
pub fn sha256_bytes(payload: &[u8]) -> String {
    hex(&Sha256::digest(payload))
}

/// Returns the SHA-256 digest of a file's bytes.
///
/// The file is read in chunks, so a large archive is never held in memory just to
/// be hashed.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut file = fs::File::open(path)?;
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

/// Encodes a projection canonically: sorted keys, compact, no insignificant
/// whitespace.
pub fn canonical_json<T: Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    Ok(encode(&wire::to_value(value)?).into_bytes())
}

/// Returns the fingerprint of a canonical JSON projection.
pub fn fingerprint<T: Serialize>(value: &T) -> Result<String, serde_json::Error> {
    canonical_json(value).map(|bytes| sha256_bytes(&bytes))
}

/// Fingerprints the empty projection.
///
/// A record that covers no options, no consumed input and no manifest fact still
/// records a fingerprint, and that fingerprint is the digest of the empty object.
pub fn empty() -> String {
    sha256_bytes(encode(&Value::Object(serde_json::Map::new())).as_bytes())
}

/// Aggregates a delivery from its recorded per-file hashes.
///
/// The files are hashed as a sorted map, so the aggregate does not depend on the
/// order a build happened to publish them in.
pub fn aggregate(files: &BTreeMap<String, String>) -> String {
    let projection: serde_json::Map<String, Value> = files
        .iter()
        .map(|(relative, digest)| (relative.clone(), Value::String(digest.clone())))
        .collect();
    sha256_bytes(encode(&Value::Object(projection)).as_bytes())
}

/// The inputs one resource's artwork fingerprint covers.
pub struct ArtworkInput<'a> {
    /// Every input byte the conversion consumed, by role.
    pub consumed: &'a BTreeMap<String, String>,
    /// The normalized conversion options.
    pub options: &'a Options,
    /// The delivered files a recipe's corpus stage produced for several resources.
    pub corpus_stage: &'a BTreeMap<String, String>,
    /// The compiler identity of the running build.
    pub compiler_identity: &'a CompilerIdentity,
    /// Fingerprint of the delivered runtime layer.
    pub runtime_fingerprint: &'a str,
}

/// Returns the artwork fingerprint of one conversion.
pub fn artwork_fingerprint(input: &ArtworkInput<'_>) -> Result<String, serde_json::Error> {
    #[derive(Serialize)]
    struct Projection<'a> {
        consumed: &'a BTreeMap<String, String>,
        options: &'a Options,
        shared: &'a BTreeMap<String, String>,
        compiler: &'a CompilerIdentity,
        runtime: &'a str,
    }
    fingerprint(&Projection {
        consumed: input.consumed,
        options: input.options,
        shared: input.corpus_stage,
        compiler: input.compiler_identity,
        runtime: input.runtime_fingerprint,
    })
}

/// Returns the build fingerprint: the artwork it was computed from, and the tools.
pub fn build_fingerprint(
    artwork: &str,
    toolchain: &Toolchain,
) -> Result<String, serde_json::Error> {
    #[derive(Serialize)]
    struct Projection<'a> {
        artwork: &'a str,
        toolchain: &'a Toolchain,
    }
    fingerprint(&Projection { artwork, toolchain })
}

/// Probes every optional tool and records the version it reports.
///
/// A tool that is missing, fails or does not answer within the deadline records
/// no version. Nothing about the build depends on the answer: it only decides
/// whether a previously recorded delivery still describes the tools that made it.
pub fn probe_toolchain() -> Toolchain {
    OPTIONAL_TOOLS
        .iter()
        .map(|name| ((*name).to_string(), tool_version(name)))
        .collect()
}

/// Returns the first non-empty line a tool's `--version` reports.
fn tool_version(name: &str) -> Option<String> {
    let mut child = Command::new(name)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + VERSION_DEADLINE;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(PROBE_INTERVAL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = if output.stdout.is_empty() {
        &output.stderr
    } else {
        &output.stdout
    };
    String::from_utf8_lossy(text)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// Encodes a JSON value the one way every fingerprint and record hashes it.
///
/// [`wire::to_value`] has already ordered every object by key, so the compact
/// rendering of a value is its canonical projection, and a value always renders.
fn encode(value: &Value) -> String {
    value.to_string()
}

/// Returns a digest as lowercase hexadecimal.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
