//! Coverage for delivery verification, the tracked lock and playground mirroring.

mod support;

use std::fs;
use std::path::PathBuf;

use serde_json::json;
use tdsheep_forge::build::{BuildPaths, BuildReport, fingerprint, provenance};
use tdsheep_forge::playground::{
    self, DEBUG_NAME, LOCK_NAME, LOCK_SCHEMA, Lock, MIRROR_NAME, SyncError,
};

/// Builds one synthetic corpus and returns its locations and playground.
fn corpus(name: &str) -> (BuildPaths, PathBuf) {
    let directory = support::test_directory(name);
    let paths = support::corpus(&directory);
    (paths, directory.join("playground"))
}

/// Runs one monsters build and requires it to succeed.
fn build(paths: &BuildPaths) -> BuildReport {
    support::run(paths, false).expect("the build runs")
}

/// Mirrors the delivered catalog manifest.
fn catalog(paths: &BuildPaths) -> serde_json::Value {
    support::member_json(
        &paths.delivery_root().join("monsters/catalog.zip"),
        "manifest.json",
    )
}

#[test]
fn a_sync_mirrors_the_delivery_and_writes_the_lock() {
    let (paths, playground_dir) = corpus("sync-mirror");
    build(&paths);
    let delivered =
        playground::delivered_files(&paths.delivery_root()).expect("the delivery hashes");
    assert!(
        delivered.contains_key("monsters/m1/animation.zip"),
        "the archive is delivered"
    );
    assert!(delivered.contains_key("monsters/catalog.zip"));

    let report = playground::sync(&paths, &playground_dir, true, false).expect("the sync runs");
    assert_eq!(report.delivered, delivered.len());
    assert_eq!(
        report.copied,
        delivered.len(),
        "the empty mirror receives everything"
    );
    assert_eq!(report.removed, 0);
    assert_eq!(report.debug, None, "debug data is only mirrored on request");
    assert!(
        report.to_string().starts_with("Playground synced: "),
        "unexpected summary {report}"
    );

    let lock = Lock::load(&playground_dir.join(LOCK_NAME)).expect("the lock is written");
    assert_eq!(lock.schema, LOCK_SCHEMA);
    assert_eq!(lock.namespace, "res://framewright");
    assert_eq!(
        lock.files, delivered,
        "the lock describes every delivered file"
    );
    assert_eq!(lock.aggregate, fingerprint::aggregate(&delivered));
    let inputs: Vec<(&str, &str)> = lock
        .inputs
        .iter()
        .map(|input| (input.recipe.as_str(), input.resource.as_str()))
        .collect();
    assert_eq!(
        inputs,
        [
            ("_runtime", "_runtime"),
            ("monsters", "_catalog"),
            ("monsters", "m1"),
        ],
        "the lock describes the runtime layer, the catalog and the resource"
    );
    let resource = lock
        .inputs
        .iter()
        .find(|input| input.resource == "m1")
        .expect("the resource is described");
    assert_eq!(resource.recipe, "monsters");
    let record = provenance::load_record(&provenance::record_path(
        &paths.records_dir(),
        "monsters",
        "m1",
    ))
    .expect("the record is written");
    assert_eq!(resource.delivery_hash, record.delivery_hash);
    assert_eq!(resource.consumed, record.consumed);
    assert_eq!(resource.catalog_fingerprint, record.catalog_fingerprint);

    let mirror = playground_dir.join(MIRROR_NAME);
    assert_eq!(
        playground::delivered_files(&mirror).expect("the mirror hashes"),
        delivered,
        "the mirror holds exactly the delivery"
    );
    assert!(mirror.join("scripts/symbol_character_2d.gd").is_file());
    assert!(catalog(&paths)["entries"]["m1"].is_object());
    let _ = fs::remove_dir_all(paths.assets.parent().expect("a parent directory"));
}

#[test]
fn a_second_sync_copies_nothing_and_prunes_stale_files() {
    let (paths, playground_dir) = corpus("sync-prune");
    build(&paths);
    playground::sync(&paths, &playground_dir, true, false).expect("the first sync runs");
    let mirror = playground_dir.join(MIRROR_NAME);
    fs::write(mirror.join("stale.txt"), b"stale").expect("a stale file is written");
    fs::create_dir_all(mirror.join("monsters/stale")).expect("a stale directory is created");
    fs::write(mirror.join("monsters/stale/deep.txt"), b"stale").expect("a nested stale file");
    fs::write(mirror.join("monsters/.gitkeep"), b"").expect("a tracked placeholder is written");
    fs::write(mirror.join(".DS_Store"), b"finder").expect("Finder metadata is written");
    fs::write(mirror.join("monsters/m1/animation.zip.import"), b"sidecar")
        .expect("an importer sidecar is written");

    let report = playground::sync(&paths, &playground_dir, false, false).expect("the sync runs");
    assert_eq!(report.copied, 0, "an unchanged delivery copies nothing");
    assert_eq!(report.removed, 2, "the two stale files are pruned");
    assert!(!mirror.join("stale.txt").exists());
    assert!(
        !mirror.join("monsters/stale").exists(),
        "the empty directory is pruned"
    );
    assert!(mirror.join("monsters/.gitkeep").is_file());
    assert!(
        mirror.join(".DS_Store").is_file(),
        "Finder metadata is left alone"
    );
    assert!(mirror.join("monsters/m1/animation.zip.import").is_file());
    assert!(
        !playground::delivered_files(&mirror)
            .expect("the mirror hashes")
            .contains_key(".DS_Store"),
        "Finder metadata never enters a mirror's file set"
    );
    let _ = fs::remove_dir_all(paths.assets.parent().expect("a parent directory"));
}

#[test]
fn a_sync_without_update_lock_requires_a_current_lock() {
    let (paths, playground_dir) = corpus("sync-lock");
    build(&paths);
    let lock_path = playground_dir.join(LOCK_NAME);

    let missing = playground::sync(&paths, &playground_dir, false, false)
        .expect_err("a missing lock is refused");
    assert!(
        matches!(missing, SyncError::MissingLock { .. }),
        "{missing}"
    );
    assert_eq!(missing.exit_code(), 1);

    playground::sync(&paths, &playground_dir, true, false).expect("the lock is written");
    let mut payload: serde_json::Value =
        serde_json::from_slice(&fs::read(&lock_path).expect("the lock is readable"))
            .expect("the lock is JSON");
    payload["aggregate"] = json!("0".repeat(64));
    fs::write(
        &lock_path,
        serde_json::to_vec_pretty(&payload).expect("the payload serializes"),
    )
    .expect("the tampered lock is written");

    let stale = playground::sync(&paths, &playground_dir, false, false)
        .expect_err("a stale lock is refused");
    assert!(matches!(stale, SyncError::StaleLock { .. }), "{stale}");
    assert_eq!(stale.exit_code(), 1);

    playground::sync(&paths, &playground_dir, true, false).expect("the lock is refreshed");
    playground::sync(&paths, &playground_dir, false, false)
        .expect("the refreshed lock is accepted");
    let _ = fs::remove_dir_all(paths.assets.parent().expect("a parent directory"));
}

#[test]
fn a_modified_or_unrecorded_delivered_file_fails_verification() {
    let (paths, playground_dir) = corpus("sync-verify");
    build(&paths);
    playground::sync(&paths, &playground_dir, true, false).expect("the sync runs");
    assert!(
        playground::verify(&paths)
            .expect("verification runs")
            .is_empty()
    );

    let archive = paths.delivery_root().join("monsters/m1/animation.zip");
    let delivered = fs::read(&archive).expect("the archive is delivered");
    fs::write(&archive, b"broken").expect("the archive is edited");
    let problems = playground::verify(&paths).expect("verification runs");
    assert_eq!(
        problems,
        ["modified delivered file monsters/m1/animation.zip"],
        "an edited delivered file is reported"
    );
    let error = playground::sync(&paths, &playground_dir, false, false)
        .expect_err("an edited delivery is not mirrored");
    assert!(matches!(error, SyncError::Verification { .. }), "{error}");
    assert_eq!(error.exit_code(), 1);
    assert!(
        error.to_string().contains("modified delivered file"),
        "the message names the problem: {error}"
    );

    fs::write(&archive, &delivered).expect("the archive is restored");
    fs::write(
        paths.delivery_root().join("monsters/m1/extra.txt"),
        b"extra",
    )
    .expect("an unrecorded file is written");
    fs::write(paths.delivery_root().join(".DS_Store"), b"finder")
        .expect("Finder metadata is written");
    let problems = playground::verify(&paths).expect("verification runs");
    assert_eq!(
        problems,
        ["unrecorded delivered file monsters/m1/extra.txt"],
        "an unowned file has no provenance and Finder metadata is ignored"
    );
    let _ = fs::remove_dir_all(paths.assets.parent().expect("a parent directory"));
}

#[test]
fn a_missing_delivery_is_a_usage_error() {
    let (paths, playground_dir) = corpus("sync-missing");
    let error = playground::sync(&paths, &playground_dir, true, false)
        .expect_err("there is nothing to sync");
    assert!(
        matches!(error, SyncError::MissingDelivery { .. }),
        "{error}"
    );
    assert_eq!(error.exit_code(), 2);
    assert!(
        error.to_string().contains("build all"),
        "the message says what to run first: {error}"
    );
    assert!(!playground_dir.exists(), "nothing is mirrored");
    let _ = fs::remove_dir_all(paths.assets.parent().expect("a parent directory"));
}

#[test]
fn debug_mirroring_follows_the_flag() {
    let (paths, playground_dir) = corpus("sync-debug");
    build(&paths);
    let debug = playground_dir.join(DEBUG_NAME);
    playground::sync(&paths, &playground_dir, true, false).expect("the sync runs");
    assert!(
        !debug.exists(),
        "readable intermediates are only mirrored on request"
    );

    let report =
        playground::sync(&paths, &playground_dir, true, true).expect("the debug sync runs");
    assert_eq!(report.debug.map(|debug| debug.copied), Some(1));
    let mirrored = debug.join("monsters/m1/conversion_diagnostics.json");
    assert_eq!(
        fs::read(&mirrored).expect("the diagnostics are mirrored"),
        fs::read(
            paths
                .intermediate
                .join("monsters/m1/conversion_diagnostics.json")
        )
        .expect("the diagnostics are published"),
    );
    assert!(!debug.join("monsters/m1/animation_debug.json").exists());

    fs::write(debug.join("stale.txt"), b"stale").expect("a stale debug file is written");
    let report =
        playground::sync(&paths, &playground_dir, true, true).expect("the debug sync runs");
    assert_eq!(report.debug.map(|debug| debug.removed), Some(1));
    assert!(!debug.join("stale.txt").exists());
    let _ = fs::remove_dir_all(paths.assets.parent().expect("a parent directory"));
}

#[test]
fn the_lock_ignores_what_the_delivery_does_not_contain() {
    let (paths, playground_dir) = corpus("sync-lock-inputs");
    build(&paths);
    let report = playground::sync(&paths, &playground_dir, true, false).expect("the sync runs");
    let lock = Lock::load(&playground_dir.join(LOCK_NAME)).expect("the lock is written");

    // Dropping a resource refreshes both the catalog and the lock without
    // recompiling the surviving artwork.
    let mut edited = support::read_manifest(&paths);
    edited["wolfs"]
        .as_object_mut()
        .expect("the wolf section is an object")
        .remove("D_m1");
    support::write_manifest(&paths, &edited);
    let second = build(&paths);
    assert_eq!(second.counts().get("reused"), Some(&1));
    let refreshed = playground::sync(&paths, &playground_dir, true, false)
        .expect("the refreshed delivery syncs");
    assert_eq!(refreshed.delivered, report.delivered);
    let lock_after = Lock::load(&playground_dir.join(LOCK_NAME)).expect("the lock is rewritten");
    assert_ne!(lock_after, lock, "the delivered catalog moved on");
    assert!(
        !catalog(&paths)["entries"]["D_m1"].is_object(),
        "the dropped alias leaves the catalog"
    );
    assert_eq!(refreshed.copied, 1, "only the refreshed catalog is copied");
    let _ = fs::remove_dir_all(paths.assets.parent().expect("a parent directory"));
}
