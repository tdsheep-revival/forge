//! Publication of staged artifacts.
//!
//! A resource's delivered bundle is published as one unit: every file is staged
//! first and the directory is renamed into place only when it is complete, so a
//! conversion that fails halfway never leaves a resource holding a mix of old and
//! new files. The same rule covers the readable intermediate directory.

use std::path::{Path, PathBuf};
use std::{fs, io};

use super::staging::{StagingDirectory, unique_suffix};
use crate::delivery::DeliveredFile;

/// Installs a staged directory, keeping the old one until the swap succeeds.
///
/// Replacing a directory is not one operation, so the destination is renamed
/// aside first; a failure restores it and never destroys the previous valid
/// artifact.
pub fn publish_directory(staging: &Path, destination: &Path) -> io::Result<()> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut backup: Option<PathBuf> = None;
    if destination.symlink_metadata().is_ok() {
        if destination.symlink_metadata()?.file_type().is_symlink() || !destination.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "refusing to replace non-directory {}",
                    destination.display()
                ),
            ));
        }
        let aside = destination.with_file_name(format!(
            ".{}.previous-{}",
            file_name(destination),
            unique_suffix()
        ));
        fs::rename(destination, &aside)?;
        backup = Some(aside);
    }
    match fs::rename(staging, destination) {
        Ok(()) => {}
        Err(error) => {
            if let Some(backup) = &backup
                && backup.exists()
                && !destination.exists()
            {
                let _ = fs::rename(backup, destination);
            }
            return Err(error);
        }
    }
    if let Some(backup) = &backup {
        let _ = fs::remove_dir_all(backup);
    }
    Ok(())
}

/// Publishes one resource's delivered files as a single atomic bundle.
///
/// Every delivered path must live under `<recipe>/<resource>/`, which is what
/// keeps one resource's failure from touching another's tree. The returned list
/// is the delivered tree's relative paths, in publication order.
pub fn publish_delivery(
    delivery_root: &Path,
    staging_root: &Path,
    recipe: &str,
    resource: &str,
    files: &[DeliveredFile],
) -> io::Result<Vec<String>> {
    let root = format!("{recipe}/{resource}");
    let prefix = format!("{root}/");
    // Artwork the corpus shares lives outside a resource's own directory. Its
    // declared home is `<recipe>/shared/`, and it is written straight into the
    // delivery because more than one resource owns it; a second resource
    // publishing the same path writes the same bytes, so publication is
    // idempotent rather than exclusive.
    let shared = format!("{recipe}/shared/");
    let bundle = StagingDirectory::create(staging_root, &format!("{recipe}-{resource}-bundle"))?;
    let mut delivered = Vec::with_capacity(files.len());
    for file in files {
        if let Some(relative) = file.relative.strip_prefix(&prefix) {
            let target = bundle.path().join(relative);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, &file.bytes)?;
        } else if file.relative.starts_with(&shared) {
            let target = delivery_root.join(&file.relative);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            match fs::read(&target) {
                Ok(existing) if existing == file.bytes => {}
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "shared file '{}' was published with different bytes",
                            file.relative
                        ),
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    fs::write(&target, &file.bytes)?;
                }
                Err(error) => return Err(error),
            }
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{root} delivers '{}' outside '{root}'", file.relative),
            ));
        }
        delivered.push(file.relative.clone());
    }
    publish_directory(bundle.path(), &delivery_root.join(&root))?;
    Ok(delivered)
}

/// Publishes one resource's readable files into its intermediate directory.
pub fn publish_intermediate(
    intermediate_root: &Path,
    staging_root: &Path,
    recipe: &str,
    resource: &str,
    files: &[DeliveredFile],
) -> io::Result<()> {
    let readable =
        StagingDirectory::create(staging_root, &format!("{recipe}-{resource}-readable"))?;
    for file in files {
        let name = file_name(Path::new(&file.relative));
        fs::write(readable.path().join(&name), &file.bytes)?;
    }
    publish_directory(
        readable.path(),
        &intermediate_root.join(recipe).join(resource),
    )
}

/// Returns the last component of a path.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}
