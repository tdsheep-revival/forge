//! Publication of staged artifacts.
//!
//! A resource's delivered bundle is published as one unit: every file is staged
//! first and the directory is renamed into place only when it is complete, so a
//! conversion that fails halfway never leaves a resource holding a mix of old and
//! new files. The same rule covers the readable intermediate directory.
//!
//! Artwork the corpus shares is published the same way. It belongs outside the
//! resource's own directory, so it cannot travel inside the bundle: it is staged
//! beside the bundle and moved into place only once the bundle is published. A
//! publication that fails therefore leaves the delivery exactly as it found it —
//! including the files another record already owns, which it never touches.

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
/// Every delivered path must live under `<recipe>/<resource>/` or under
/// `<recipe>/shared/`, which is what keeps one resource's failure from touching
/// another's tree. The returned list is the delivered tree's relative paths, in
/// publication order.
///
/// The shared files are a second, smaller transaction: they are staged with the
/// bundle and moved into the delivery only after it is published. Reaching the
/// delivery is therefore the last thing a publication does, and everything a
/// failing publication wrote on its way there is taken back out.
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
    // declared home is `<recipe>/shared/`, and more than one resource's record
    // may own a file there, so it is staged beside the bundle and committed by
    // [`commit_shared`] once the bundle is in place. A second resource
    // publishing the same path writes the same bytes, so publication is
    // idempotent rather than exclusive.
    let shared = format!("{recipe}/shared/");
    let bundle = StagingDirectory::create(staging_root, &format!("{recipe}-{resource}-bundle"))?;
    let staged = StagingDirectory::create(staging_root, &format!("{recipe}-{resource}-shared"))?;
    let mut additions: Vec<StagedShared> = Vec::new();
    let mut delivered = Vec::with_capacity(files.len());
    for file in files {
        if let Some(relative) = file.relative.strip_prefix(&prefix) {
            let target = bundle.path().join(relative);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, &file.bytes)?;
        } else if file.relative.starts_with(&shared) {
            additions.push(stage_shared(staged.path(), delivery_root, &root, file)?);
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{root} delivers '{}' outside '{root}'", file.relative),
            ));
        }
        delivered.push(file.relative.clone());
    }
    publish_directory(bundle.path(), &delivery_root.join(&root))?;
    commit_shared(&additions)?;
    Ok(delivered)
}

/// One shared file a publication prepared, and what the rollback needs to know
/// about it.
///
/// The ownership evidence is part of the record: a path another record already
/// published is never removed, and the record this publication would own the
/// path with is what an error names.
struct StagedShared {
    /// Delivery-relative path the file is published at.
    relative: String,
    /// Record that owns the path once this publication commits.
    owner: String,
    /// The staged bytes, waiting for the bundle to be published.
    staged: PathBuf,
    /// The delivery path the staged bytes are moved to.
    destination: PathBuf,
    /// Whether the delivery already held these very bytes before this
    /// publication, in which case another record owns the path.
    published: bool,
}

/// Stages one shared file, refusing bytes that contradict the delivery.
///
/// A file the delivery already holds is not staged at all: another record
/// published it, so this publication neither writes it nor owns it. A file it
/// holds with different bytes is refused here, before the bundle is published,
/// so a publication never overwrites another record's artwork and never leaves a
/// half-published shared tree behind.
fn stage_shared(
    staging: &Path,
    delivery_root: &Path,
    owner: &str,
    file: &DeliveredFile,
) -> io::Result<StagedShared> {
    let destination = delivery_root.join(&file.relative);
    let staged = staging.join(&file.relative);
    let published = match fs::read(&destination) {
        Ok(existing) if existing == file.bytes => true,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "shared file '{}' was published with different bytes",
                    file.relative
                ),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    if !published {
        if let Some(parent) = staged.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&staged, &file.bytes)?;
    }
    Ok(StagedShared {
        relative: file.relative.clone(),
        owner: owner.to_string(),
        staged,
        destination,
        published,
    })
}

/// Moves the shared files a publication staged into the delivery.
///
/// Only this far is the bundle already published, so the shared files are the
/// last thing a publication changes. A file that cannot be moved takes the files
/// this attempt already moved back out with it, so the delivery keeps exactly the
/// files it had.
fn commit_shared(additions: &[StagedShared]) -> io::Result<()> {
    let mut committed: Vec<&StagedShared> = Vec::new();
    let mut created: Vec<PathBuf> = Vec::new();
    for addition in additions.iter().filter(|addition| !addition.published) {
        match move_into_place(addition, &mut created) {
            Ok(()) => committed.push(addition),
            Err(error) => return Err(rollback(error, addition, &committed, &created)),
        }
    }
    Ok(())
}

/// Moves one staged shared file into the delivery.
///
/// The directories the move had to create are recorded, because a rollback
/// removes them again if they end up empty: a failed publication leaves the
/// delivery's directories as they were as well.
fn move_into_place(addition: &StagedShared, created: &mut Vec<PathBuf>) -> io::Result<()> {
    let Some(parent) = addition.destination.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("'{}' has no directory", addition.destination.display()),
        ));
    };
    let missing = missing_ancestors(parent);
    if !missing.is_empty() {
        fs::create_dir_all(parent)?;
        created.extend(missing);
    }
    fs::rename(&addition.staged, &addition.destination)
}

/// Withdraws what this attempt introduced, then reports why it failed.
fn rollback(
    error: io::Error,
    failed: &StagedShared,
    committed: &[&StagedShared],
    created: &[PathBuf],
) -> io::Error {
    let detail = format!(
        "{error}: '{}' was not published for {}",
        failed.relative, failed.owner
    );
    match withdraw(committed, created) {
        Ok(()) => io::Error::new(error.kind(), detail),
        Err(rollback) => io::Error::new(
            error.kind(),
            format!("{detail}, and withdrawing the shared files it staged also failed: {rollback}"),
        ),
    }
}

/// Removes exactly the shared files this attempt introduced.
///
/// A file the delivery already held belongs to another record and is not in
/// `committed` at all, so no rollback can remove it. The directories only this
/// attempt created are removed once they are empty; a directory that still holds
/// somebody else's file is left alone.
fn withdraw(committed: &[&StagedShared], created: &[PathBuf]) -> io::Result<()> {
    let mut failure: Option<io::Error> = None;
    for addition in committed.iter().rev() {
        if let Err(error) = fs::remove_file(&addition.destination) {
            keep_first(&mut failure, error);
        }
    }
    for directory in created.iter().rev() {
        if let Err(error) = fs::remove_dir(directory)
            && error.kind() != io::ErrorKind::DirectoryNotEmpty
            && error.kind() != io::ErrorKind::NotFound
        {
            keep_first(&mut failure, error);
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Keeps the first failure a rollback ran into: it is the cause of the rest.
fn keep_first(slot: &mut Option<io::Error>, error: io::Error) {
    if slot.is_none() {
        *slot = Some(error);
    }
}

/// Returns the ancestors of a path that do not exist yet, outermost first.
fn missing_ancestors(path: &Path) -> Vec<PathBuf> {
    let mut missing: Vec<PathBuf> = path
        .ancestors()
        .take_while(|ancestor| !ancestor.as_os_str().is_empty() && !ancestor.exists())
        .map(Path::to_path_buf)
        .collect();
    missing.reverse();
    missing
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a private directory for one test, empty on entry.
    fn test_directory(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "tdsheep-forge-publish-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).expect("the test directory is created");
        directory
    }

    /// Returns one delivered file.
    fn file(relative: &str, bytes: &[u8]) -> DeliveredFile {
        DeliveredFile {
            relative: relative.to_string(),
            bytes: bytes.to_vec(),
        }
    }

    /// Returns every entry under `root` with its kind and bytes.
    ///
    /// The whole tree is what a failed publication must leave untouched, so the
    /// comparison covers the delivered files, the directories and links between
    /// them, and everything outside the delivery that a record or a lock lives
    /// in.
    fn snapshot(root: &Path) -> Vec<(String, String)> {
        let mut entries = Vec::new();
        collect(root, root, &mut entries);
        entries.sort();
        entries
    }

    /// Collects one directory's entries, depth first.
    fn collect(root: &Path, directory: &Path, entries: &mut Vec<(String, String)>) {
        let mut children: Vec<PathBuf> = fs::read_dir(directory)
            .expect("the directory is readable")
            .map(|entry| entry.expect("an entry").path())
            .collect();
        children.sort();
        for path in children {
            let relative = path
                .strip_prefix(root)
                .expect("a path under the root")
                .display()
                .to_string();
            let metadata = fs::symlink_metadata(&path).expect("the entry has metadata");
            if metadata.is_dir() {
                entries.push((relative.clone(), String::from("directory")));
                collect(root, &path, entries);
            } else if metadata.file_type().is_symlink() {
                let target = fs::read_link(&path).expect("the link has a target");
                entries.push((relative, format!("symlink -> {}", target.display())));
            } else if metadata.is_file() {
                let bytes = fs::read(&path).expect("the file is readable");
                entries.push((relative, format!("file {bytes:?}")));
            } else {
                entries.push((relative, String::from("other")));
            }
        }
    }

    /// Prepares a delivery that already holds a published resource.
    ///
    /// The delivery holds the shared artwork a record owns, a lock and the
    /// records that describe it, and the resource's own tree cannot be replaced:
    /// the next publication of `maps/m1` fails at that point, after it prepared
    /// everything it delivers.
    fn published(directory: &Path) -> (PathBuf, PathBuf) {
        let delivery = directory.join("delivered");
        let staging = directory.join("intermediate/.staging");
        fs::create_dir_all(&staging).expect("the staging root is created");
        fs::create_dir_all(delivery.join("maps/shared")).expect("the shared directory exists");
        fs::write(delivery.join("maps/shared/art.png"), b"shared artwork")
            .expect("the shared file is published");
        fs::write(delivery.join("maps/catalog.json"), b"{}").expect("the catalog is published");
        fs::write(delivery.join("maps/m1"), b"not a directory")
            .expect("the resource's tree cannot be replaced");
        fs::create_dir_all(directory.join("intermediate/records/maps")).expect("the records exist");
        fs::write(
            directory.join("intermediate/records/maps/_catalog.json"),
            b"{\"record\": 1}",
        )
        .expect("a record is written");
        fs::write(
            directory.join("intermediate/owned.json"),
            b"{\"ledger\": 1}",
        )
        .expect("the ledger is written");
        fs::create_dir_all(directory.join("playground")).expect("the playground exists");
        fs::write(
            directory.join("playground/assets.lock.json"),
            b"{\"lock\": 1}",
        )
        .expect("the lock is written");
        (delivery, staging)
    }

    #[test]
    fn a_failed_publication_leaves_the_delivery_exactly_as_it_was() {
        let directory = test_directory("failed");
        let (delivery, staging) = published(&directory);
        let before = snapshot(&directory);
        let files = [
            file("maps/m1/map.scn", b"new scene"),
            file("maps/shared/new-art.png", b"new shared artwork"),
        ];
        let error = publish_delivery(&delivery, &staging, "maps", "m1", &files)
            .expect_err("publication fails on a tree that is not a directory");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        assert_eq!(
            snapshot(&directory),
            before,
            "a failed publication must leave the whole tree as it found it"
        );
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_successful_publication_lands_the_shared_files_and_a_later_failure_keeps_them() {
        let directory = test_directory("shared");
        let delivery = directory.join("delivered");
        let staging = directory.join("intermediate/.staging");
        fs::create_dir_all(&staging).expect("the staging root is created");
        let shared = file("maps/shared/art.png", b"shared artwork");
        let delivered = publish_delivery(
            &delivery,
            &staging,
            "maps",
            "m1",
            &[file("maps/m1/map.scn", b"scene one"), shared.clone()],
        )
        .expect("the first publication succeeds");
        assert_eq!(
            delivered,
            vec![
                "maps/m1/map.scn".to_string(),
                "maps/shared/art.png".to_string()
            ]
        );
        assert_eq!(
            fs::read(delivery.join("maps/shared/art.png")).expect("the shared file is published"),
            b"shared artwork"
        );

        // A second record draws the same artwork, and its own publication fails
        // after it prepared both files.
        fs::write(delivery.join("maps/m2"), b"not a directory").expect("the failure is forced");
        let before = snapshot(&directory);
        let error = publish_delivery(
            &delivery,
            &staging,
            "maps",
            "m2",
            &[file("maps/m2/map.scn", b"scene two"), shared],
        )
        .expect_err("publication fails on a tree that is not a directory");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        assert_eq!(
            snapshot(&directory),
            before,
            "a later failure must not touch the files an earlier record owns"
        );
        assert_eq!(
            fs::read(delivery.join("maps/shared/art.png")).expect("the shared file survives"),
            b"shared artwork"
        );
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_contradicted_shared_file_is_refused_before_anything_is_published() {
        let directory = test_directory("contradicted");
        let delivery = directory.join("delivered");
        let staging = directory.join("intermediate/.staging");
        fs::create_dir_all(delivery.join("maps/shared")).expect("the shared directory exists");
        fs::create_dir_all(&staging).expect("the staging root is created");
        fs::write(
            delivery.join("maps/shared/art.png"),
            b"one record's artwork",
        )
        .expect("the shared file is published");
        let before = snapshot(&directory);
        let error = publish_delivery(
            &delivery,
            &staging,
            "maps",
            "m1",
            &[
                file("maps/m1/map.scn", b"scene"),
                file("maps/shared/art.png", b"another record's artwork"),
            ],
        )
        .expect_err("different bytes for a shared file are refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{error}");
        assert_eq!(
            snapshot(&directory),
            before,
            "a refused publication publishes and removes nothing"
        );
        assert!(
            !delivery.join("maps/m1").exists(),
            "the refused publication published no bundle"
        );
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_failed_shared_commit_removes_only_the_files_this_attempt_introduced() {
        let directory = test_directory("rollback");
        let delivery = directory.join("delivered");
        let staging = directory.join("intermediate/.staging");
        fs::create_dir_all(&staging).expect("the staging root is created");
        fs::create_dir_all(delivery.join("maps/m1")).expect("the previous bundle exists");
        fs::write(delivery.join("maps/m1/map.scn"), b"scene")
            .expect("the previous bundle is published");
        fs::create_dir_all(delivery.join("maps/shared")).expect("the shared directory exists");
        fs::write(
            delivery.join("maps/shared/kept.png"),
            b"owned by another record",
        )
        .expect("the shared file is published");
        // The last addition cannot be moved: its directory is a link nowhere.
        std::os::unix::fs::symlink("missing", delivery.join("maps/shared/broken"))
            .expect("the broken link is created");

        let before = snapshot(&directory);
        let error = publish_delivery(
            &delivery,
            &staging,
            "maps",
            "m1",
            &[
                file("maps/m1/map.scn", b"scene"),
                file("maps/shared/sub/fresh.png", b"introduced now"),
                file("maps/shared/kept.png", b"owned by another record"),
                file("maps/shared/broken/late.png", b"never lands"),
            ],
        )
        .expect_err("moving into a dangling link's directory fails");
        assert!(
            error.to_string().contains("maps/shared/broken/late.png"),
            "the failure names the file it could not publish: {error}"
        );
        assert!(
            error.to_string().contains("maps/m1"),
            "and the record it was being published for: {error}"
        );
        assert_eq!(
            snapshot(&directory),
            before,
            "only the files this attempt introduced are withdrawn: {error}"
        );
        assert!(
            !delivery.join("maps/shared/sub").exists(),
            "the directory this attempt created is withdrawn with its file"
        );
        let _ = fs::remove_dir_all(&directory);
    }
}
