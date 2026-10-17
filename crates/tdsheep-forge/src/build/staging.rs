//! Staging and installation primitives.
//!
//! Nothing is written in place while it is still being built: a conversion
//! produces its artifacts in a private staging directory, and installation
//! either skips a file that is already there with the same bytes or replaces it
//! through a temporary in the same directory.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, io};

/// A private staging directory, removed when it goes out of scope.
pub struct StagingDirectory {
    /// The directory itself.
    path: PathBuf,
}

impl StagingDirectory {
    /// Creates a private staging directory under `base`.
    pub fn create(base: &Path, name: &str) -> io::Result<Self> {
        fs::create_dir_all(base)?;
        let path = base.join(format!(".{name}.staging-{}", unique_suffix()));
        fs::create_dir(&path)?;
        Ok(Self { path })
    }

    /// Returns the directory's path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagingDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Writes bytes at `destination`, creating parents.
///
/// A file that already holds the same bytes is left untouched, so a repeat build
/// neither rewrites the delivered tree nor changes a modification time. Anything
/// else is written through a temporary and renamed, so a reader never sees a
/// half-written file.
///
/// Returns whether the file was written.
pub fn install_bytes(destination: &Path, bytes: &[u8]) -> io::Result<bool> {
    if let Ok(existing) = fs::read(destination)
        && existing == bytes
    {
        return Ok(false);
    }
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent"))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".install-{}", unique_suffix()));
    fs::write(&temporary, bytes)?;
    match fs::rename(&temporary, destination) {
        Ok(()) => Ok(true),
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            Err(error)
        }
    }
}

/// Returns a process-unique suffix for a temporary path.
pub fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Removes exactly the given converter-owned files, then prunes empty directories.
///
/// Nothing else is ever deleted: a file the ledger does not name belongs to
/// somebody else, so a hand-written scene, a tracked placeholder and Godot's
/// `.import` sidecars all survive a cleanup. Directories are pruned deepest first,
/// so a directory that only became empty because its own child was pruned is
/// pruned too; the root itself is never removed.
pub fn remove_owned(root: &Path, relative_paths: &BTreeSet<String>) -> io::Result<Vec<String>> {
    let mut removed = Vec::new();
    let mut directories: BTreeSet<PathBuf> = BTreeSet::new();
    for relative in relative_paths {
        let path = root.join(relative);
        if path.is_file() {
            fs::remove_file(&path)?;
            removed.push(relative.clone());
        }
        for ancestor in path.ancestors().skip(1) {
            if ancestor == root {
                break;
            }
            directories.insert(ancestor.to_path_buf());
        }
    }

    let mut deepest_first: Vec<PathBuf> = directories.into_iter().collect();
    deepest_first.sort_by_key(|directory| std::cmp::Reverse(directory.components().count()));
    for directory in deepest_first {
        if directory == root || !directory.is_dir() {
            continue;
        }
        match fs::remove_dir(&directory) {
            Ok(()) => {}
            // A directory that still holds a file the ledger does not own is left
            // exactly as it is.
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}
