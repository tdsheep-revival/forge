//! Verify a delivery against its records and mirror it into the playground.
//!
//! The playground consumes exactly the delivered tree, so it is only mirrored once
//! every recorded file still matches its hash and every delivered file is claimed
//! by a record. A file no record owns has no provenance, and consuming it would put
//! a resource in the playground that no build can explain.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{fmt, fs, io};

use super::lock::{LOCK_NAME, Lock};
use crate::build::context::BuildPaths;
use crate::build::fingerprint;
use crate::build::provenance::{self, ConversionRecord};
use crate::delivery::{ROOT_NAMESPACE, names};

/// The directory inside the playground that mirrors the delivered tree.
pub const MIRROR_NAME: &str = "framewright";
/// The directory inside the playground holding readable intermediate data.
pub const DEBUG_NAME: &str = "debug";

/// Finder metadata, never verified, locked or copied.
const DS_STORE: &str = ".DS_Store";
/// A tracked placeholder, which a mirror never prunes.
const GITKEEP: &str = ".gitkeep";

/// Why a sync did not mirror anything.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// There is no delivered tree to verify.
    #[error("no delivered resources under {root}; run `tdsheep-forge build all` first")]
    MissingDelivery {
        /// The delivery root that is missing.
        root: String,
    },
    /// The delivered tree contradicts its own records.
    #[error("delivered resources no longer match their records; rebuild ({})", problems.join("; "))]
    Verification {
        /// Every way the delivery contradicts its records.
        problems: Vec<String>,
    },
    /// The tracked lock is not there.
    #[error("{path} is missing; rerun with --update-lock")]
    MissingLock {
        /// The lock file that is missing.
        path: String,
    },
    /// The tracked lock does not describe the delivery.
    #[error("{path} does not match the delivered resources; rerun with --update-lock")]
    StaleLock {
        /// The lock file that is stale.
        path: String,
    },
    /// The playground could not be mirrored into.
    #[error("could not mirror into {path}: {source}")]
    Io {
        /// The location that failed.
        path: String,
        /// What the file system reported.
        #[source]
        source: io::Error,
    },
}

impl SyncError {
    /// The process exit code this failure deserves.
    ///
    /// A missing delivery is a usage error: there is nothing to verify, so the
    /// caller has to build first. Everything else fails the verification.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::MissingDelivery { .. } => 2,
            Self::Verification { .. }
            | Self::MissingLock { .. }
            | Self::StaleLock { .. }
            | Self::Io { .. } => 1,
        }
    }
}

/// What one directory mirror copied and pruned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirrorReport {
    /// Files written because the mirror did not hold them yet.
    pub copied: usize,
    /// Stale files pruned because the source no longer holds them.
    pub removed: usize,
}

/// What one sync mirrored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncReport {
    /// Delivered files the lock describes.
    pub delivered: usize,
    /// Delivered files the mirror received.
    pub copied: usize,
    /// Stale delivered files pruned from the mirror.
    pub removed: usize,
    /// What the readable intermediates did, when they were asked for.
    pub debug: Option<MirrorReport>,
}

impl fmt::Display for SyncReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Playground synced: {} delivered file(s), {} copied, {} removed",
            self.delivered, self.copied, self.removed
        )?;
        if let Some(debug) = self.debug {
            write!(
                formatter,
                "; debug: {} copied, {} removed",
                debug.copied, debug.removed
            )?;
        }
        formatter.write_str(".")
    }
}

/// Verifies the delivery, checks the lock, and mirrors it into the playground.
///
/// `playground` receives the delivered tree as `framewright/` and, only when
/// `with_debug` is set, the readable intermediates as `debug/`. `update_lock`
/// rewrites the tracked lock instead of failing when it does not match.
pub fn sync(
    paths: &BuildPaths,
    playground: &Path,
    update_lock: bool,
    with_debug: bool,
) -> Result<SyncReport, SyncError> {
    let delivery_root = paths.delivery_root();
    if !delivery_root.is_dir() {
        return Err(SyncError::MissingDelivery {
            root: display(&delivery_root),
        });
    }
    let problems = verify(paths)?;
    if !problems.is_empty() {
        return Err(SyncError::Verification { problems });
    }

    let files = delivered_files(&delivery_root)?;
    let lock = Lock::describe(ROOT_NAMESPACE, &load_records(&paths.records_dir()), &files);
    let lock_path = playground.join(LOCK_NAME);
    if update_lock {
        fs::create_dir_all(playground).map_err(|error| io_error(playground, error))?;
        lock.write(&lock_path)
            .map_err(|error| io_error(&lock_path, error))?;
    } else if !lock_path.is_file() {
        return Err(SyncError::MissingLock {
            path: display(&lock_path),
        });
    } else if Lock::load(&lock_path).as_ref() != Some(&lock) {
        return Err(SyncError::StaleLock {
            path: display(&lock_path),
        });
    }

    let delivered = mirror(&tree_files(&delivery_root)?, &playground.join(MIRROR_NAME))?;
    let debug = with_debug
        .then(|| mirror(&debug_files(paths), &playground.join(DEBUG_NAME)))
        .transpose()?;
    Ok(SyncReport {
        delivered: lock.files.len(),
        copied: delivered.copied,
        removed: delivered.removed,
        debug,
    })
}

/// Returns every reason the delivery contradicts its own build records.
pub fn verify(paths: &BuildPaths) -> Result<Vec<String>, SyncError> {
    let delivery_root = paths.delivery_root();
    let records = load_records(&paths.records_dir());
    let mut problems = Vec::new();
    for record in &records {
        for (relative, digest) in &record.files {
            let path = delivery_root.join(relative);
            if !path.is_file() {
                problems.push(format!("missing delivered file {relative}"));
            } else if fingerprint::sha256_file(&path).map_err(|error| io_error(&path, error))?
                != *digest
            {
                problems.push(format!("modified delivered file {relative}"));
            }
        }
    }
    // A delivered file no record owns has no provenance, so the lock cannot
    // describe it and the playground must not consume it.
    let recorded: BTreeSet<&String> = records
        .iter()
        .flat_map(|record| record.files.keys())
        .collect();
    for relative in delivered_files(&delivery_root)?.keys() {
        if !recorded.contains(relative) {
            problems.push(format!("unrecorded delivered file {relative}"));
        }
    }
    Ok(problems)
}

/// Reads every record below `records_dir`, ordered by recipe and resource.
pub fn load_records(records_dir: &Path) -> Vec<ConversionRecord> {
    let mut records = Vec::new();
    collect_records(records_dir, &mut records);
    records.sort_by(|left, right| {
        (&left.recipe, &left.resource).cmp(&(&right.recipe, &right.resource))
    });
    records
}

/// Hashes every delivered file, excluding Finder metadata.
pub fn delivered_files(root: &Path) -> Result<BTreeMap<String, String>, SyncError> {
    let mut hashes = BTreeMap::new();
    for (relative, path) in tree_files(root)? {
        let digest = fingerprint::sha256_file(&path).map_err(|error| io_error(&path, error))?;
        hashes.insert(relative, digest);
    }
    Ok(hashes)
}

/// Maps every file below `root` by its POSIX relative path.
///
/// Finder's `.DS_Store` is skipped at every depth, so it enters neither the lock,
/// nor verification, nor a mirror.
pub fn tree_files(root: &Path) -> Result<BTreeMap<String, PathBuf>, SyncError> {
    let mut files = BTreeMap::new();
    collect_files(root, root, &mut files)?;
    Ok(files)
}

/// Reads the readable intermediates the playground may inspect.
///
/// Nothing here is delivered; the playground mirrors it for inspection only, and
/// a missing directory simply contributes nothing.
pub fn debug_files(paths: &BuildPaths) -> BTreeMap<String, PathBuf> {
    let mut sources = BTreeMap::new();
    let intermediate = &paths.intermediate;
    for resource in child_directories(&intermediate.join("maps")) {
        let path = resource.join("map.json");
        if path.is_file() {
            sources.insert(format!("maps/{}/map.json", name(&resource)), path);
        }
    }
    for resource in child_directories(&intermediate.join("monsters")) {
        let path = resource.join(names::CONVERSION_DIAGNOSTICS_NAME);
        if path.is_file() {
            sources.insert(
                format!(
                    "monsters/{}/{}",
                    name(&resource),
                    names::CONVERSION_DIAGNOSTICS_NAME
                ),
                path,
            );
        }
    }
    for corpus in child_directories(intermediate) {
        let Some(recipe) = corpus.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(recipe) = recipe.strip_suffix("_corpus") else {
            continue;
        };
        for report in ["report.json", "assets.json"] {
            let path = corpus.join(report);
            if path.is_file() {
                sources.insert(format!("{recipe}/_corpus/{report}"), path);
            }
        }
    }
    sources
}

/// Writes `sources` into `destination` and drops the files it no longer holds.
///
/// A tracked placeholder, Finder metadata and Godot's `.import` sidecars survive
/// pruning wherever they appear; everything else the source no longer lists is
/// stale. Directories that end up empty are pruned, deepest first, but the mirror
/// root itself stays so the tracked placeholder always has a parent.
pub fn mirror(
    sources: &BTreeMap<String, PathBuf>,
    destination: &Path,
) -> Result<MirrorReport, SyncError> {
    let mut copied = 0;
    for (relative, source) in sources {
        let payload = fs::read(source).map_err(|error| io_error(source, error))?;
        let target = destination.join(relative);
        if fs::read(&target).ok().as_deref() == Some(payload.as_slice()) {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        }
        fs::write(&target, &payload).map_err(|error| io_error(&target, error))?;
        copied += 1;
    }

    let mut removed = 0;
    for (relative, path) in tree_files(destination)?.iter().rev() {
        if sources.contains_key(relative) || keeps_mirror_file(path) {
            continue;
        }
        fs::remove_file(path).map_err(|error| io_error(path, error))?;
        removed += 1;
    }
    prune_empty_directories(destination)?;
    Ok(MirrorReport { copied, removed })
}

/// Whether a mirror file belongs to something other than the converter.
fn keeps_mirror_file(path: &Path) -> bool {
    let Some(entry) = path.file_name().and_then(|name| name.to_str()) else {
        return true;
    };
    entry == GITKEEP
        || entry == DS_STORE
        || path.extension().and_then(|extension| extension.to_str()) == Some("import")
}

/// Collects every record below one directory.
fn collect_records(directory: &Path, records: &mut Vec<ConversionRecord>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_records(&path, records);
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("json")
            && let Some(record) = provenance::load_record(&path)
        {
            records.push(record);
        }
    }
}

/// Collects every file below one directory, excluding Finder metadata.
fn collect_files(
    root: &Path,
    directory: &Path,
    files: &mut BTreeMap<String, PathBuf>,
) -> Result<(), SyncError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error(directory, error)),
    };
    for entry in entries {
        let path = entry.map_err(|error| io_error(directory, error))?.path();
        if path.is_dir() {
            collect_files(root, &path, files)?;
        } else if path.file_name().and_then(|name| name.to_str()) != Some(DS_STORE) {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            files.insert(relative, path);
        }
    }
    Ok(())
}

/// Every directory directly below `parent`, ordered by name.
fn child_directories(parent: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut directories: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    directories.sort();
    directories
}

/// Prunes the empty directories below `root`, deepest first.
fn prune_empty_directories(root: &Path) -> Result<(), SyncError> {
    let mut directories = Vec::new();
    collect_directories(root, &mut directories)?;
    directories.sort_by_key(|directory| Reverse(directory.components().count()));
    for directory in directories {
        match fs::remove_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) => return Err(io_error(&directory, error)),
        }
    }
    Ok(())
}

/// Collects the directories below `root`, never `root` itself.
fn collect_directories(root: &Path, directories: &mut Vec<PathBuf>) -> Result<(), SyncError> {
    for child in child_directories(root) {
        collect_directories(&child, directories)?;
        directories.push(child);
    }
    Ok(())
}

/// Returns the last path component.
fn name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Renders a path for diagnostics.
fn display(path: &Path) -> String {
    path.display().to_string()
}

/// Renders a file-system failure with the path it belongs to.
fn io_error(path: &Path, error: io::Error) -> SyncError {
    SyncError::Io {
        path: display(path),
        source: error,
    }
}
