//! Records the compiler identity every build fingerprint is built from.
//!
//! A converted bundle may only be reused when the code that produced it is
//! unchanged, so the identity covers three kinds of content: the sources of the
//! crates that convert or write delivered files, the embedded `runtime/` tree,
//! and the resolved dependency graph — the checked-in `Cargo.lock`, the resolved
//! versions of `framewright` and `tdsheep-forge`, and the `rustc` that compiled
//! them. Each part is a digest, so it reaches the crate as three environment
//! values and never carries a path, a host name or a timestamp into a record.
//!
//! The Godot extension binary is the fourth part of the identity, but it belongs
//! to the running build rather than this compile: a build may point at a
//! different extension, so the crate resolves and digests it at run time.

#[path = "src/build/source_digest.rs"]
mod source_digest;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use sha2::{Digest, Sha256};

/// Crates whose resolved version participates in the identity.
const CRATES: [&str; 2] = ["framewright", "tdsheep-forge"];

/// Source trees whose content decides converted bytes.
const SOURCE_TREES: [&str; 2] = ["crates/framewright/src", "crates/tdsheep-forge/src"];

/// The delivered runtime layer the sources embed.
const RUNTIME_TREE: &str = "runtime";

/// Environment variables carrying the identity to the crate.
const SOURCES_VARIABLE: &str = "TDSHEEP_FORGE_COMPILER_SOURCES";
const RUNTIME_VARIABLE: &str = "TDSHEEP_FORGE_COMPILER_RUNTIME";
const TOOLCHAIN_VARIABLE: &str = "TDSHEEP_FORGE_COMPILER_TOOLCHAIN";

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets this"));
    let workspace = manifest
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| manifest.clone());
    let lock = workspace.join("Cargo.lock");
    println!("cargo:rerun-if-changed={}", lock.display());
    println!("cargo:rerun-if-changed=build.rs");
    for crate_name in CRATES {
        let manifest = workspace.join("crates").join(crate_name).join("Cargo.toml");
        println!("cargo:rerun-if-changed={}", manifest.display());
    }
    for tree in SOURCE_TREES {
        println!("cargo:rerun-if-changed={}", workspace.join(tree).display());
    }
    println!(
        "cargo:rerun-if-changed={}",
        workspace.join(RUNTIME_TREE).display()
    );

    let sources =
        source_digest::tree_digest(&workspace, &SOURCE_TREES).expect("the sources are readable");
    let runtime = source_digest::tree_digest(&workspace, &[RUNTIME_TREE])
        .expect("the runtime layer is readable");

    let lock_bytes = fs::read(&lock).unwrap_or_default();
    let lock_text = String::from_utf8_lossy(&lock_bytes);
    let mut toolchain = format!("lock {:x}\n", Sha256::digest(&lock_bytes));
    for crate_name in CRATES {
        let version = locked_version(&lock_text, crate_name).unwrap_or_else(|| "unknown".into());
        toolchain.push_str(&format!("crate {crate_name} {version}\n"));
    }
    toolchain.push_str("rustc ");
    toolchain.push_str(&rustc_version().unwrap_or_else(|| "unknown".into()));
    toolchain.push('\n');
    let toolchain = format!("{:x}", Sha256::digest(toolchain.as_bytes()));

    println!("cargo:rustc-env={SOURCES_VARIABLE}={sources}");
    println!("cargo:rustc-env={RUNTIME_VARIABLE}={runtime}");
    println!("cargo:rustc-env={TOOLCHAIN_VARIABLE}={toolchain}");
}

/// Returns the resolved version of one package in a `Cargo.lock`.
///
/// Every lock entry names its package before its version, and the lockfile's own
/// format version carries no name, so a plain scan reads exactly the resolved
/// versions without a TOML parser.
fn locked_version(lock: &str, package: &str) -> Option<String> {
    let mut current: Option<&str> = None;
    for line in lock.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("name = ") {
            current = quoted(name);
        } else if let Some(version) = line.strip_prefix("version = ")
            && current == Some(package)
        {
            return quoted(version).map(str::to_string);
        }
    }
    None
}

/// Returns the text between the surrounding quotes of a lockfile value.
fn quoted(text: &str) -> Option<&str> {
    text.strip_prefix('"')?.strip_suffix('"')
}

/// Returns everything `rustc -vV` reports, or `None` when it cannot be run.
fn rustc_version() -> Option<String> {
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let output = Command::new(rustc).arg("-vV").output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}
