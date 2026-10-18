//! A deterministic digest of a set of file trees.
//!
//! The compiler identity must see the content that decides converted bytes, not
//! only the resolved dependency graph: a source-only edit changes no `Cargo.lock`
//! entry and no `rustc`, so it would otherwise reuse artwork produced by older
//! code. This digest covers a set of trees by hashing every regular file under
//! them in sorted relative-path order, so it depends on content alone — never on
//! a modification time, an absolute root, or the order the file system happens to
//! report — and it reads each file exactly once.
//!
//! The function takes the directory root and the trees below it rather than
//! discovering a repository root, so a caller can point it at any tree. `build.rs`
//! compiles this module with `#[path]` so the build script and the crate hash a
//! tree exactly the same way instead of keeping two copies in step.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::{fs, io};

use sha2::{Digest, Sha256};

/// Returns the SHA-256 digest of every regular file under `trees`, relative to `root`.
///
/// Each file's own digest is folded in after its `/`-separated relative path, so
/// two files can never be mistaken for one: paths are sorted, a null byte
/// separates a path from its digest, and a newline separates one entry from the
/// next. A tree that cannot be read is an error rather than a silently empty
/// contribution, so the digest never claims to cover content it could not read.
pub fn tree_digest(root: &Path, trees: &[&str]) -> io::Result<String> {
    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for tree in trees {
        collect(&root.join(tree), root, &mut files)?;
    }

    let mut hasher = Sha256::new();
    for (relative, path) in &files {
        hasher.update(relative.as_bytes());
        hasher.update(b"\0");
        hasher.update(file_digest(path)?.as_bytes());
        hasher.update(b"\n");
    }
    Ok(hex(&hasher.finalize()))
}

/// Records every regular file under `directory`, keyed by its `root`-relative path.
///
/// Directories are walked recursively and files are named with forward slashes,
/// so the same tree hashes the same way on every platform.
fn collect(directory: &Path, root: &Path, files: &mut BTreeMap<String, PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect(&path, root, files)?;
        } else if file_type.is_file() {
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

/// Returns the SHA-256 digest of one file's bytes, read in chunks.
fn file_digest(path: &Path) -> io::Result<String> {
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

/// Returns a digest as lowercase hexadecimal.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
