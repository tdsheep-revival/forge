//! Coverage for the reuse gate, ownership, cleanup and failure retention.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde_json::json;
use tdsheep_forge::build::fingerprint::{self, ArtworkInput, CompilerIdentity};
use tdsheep_forge::build::orchestrator::{OWNED_NAME, OWNED_SCHEMA, OwnershipLedger};
use tdsheep_forge::build::{
    BuildKind, BuildOptions, BuildPaths, BuildReport, Recipe, Status, provenance,
};
use tdsheep_forge::delivery::runtime;
use tdsheep_forge::manifest;

/// Runs one monsters build and requires it to succeed.
fn build(paths: &BuildPaths) -> BuildReport {
    support::run(paths, false).expect("the build runs")
}

/// Returns the delivered archive of one synthetic resource.
fn archive(paths: &BuildPaths, resource: &str) -> PathBuf {
    paths
        .delivery_root()
        .join("monsters")
        .join(resource)
        .join("animation.zip")
}

/// Returns the record of one synthetic resource.
fn record_path(paths: &BuildPaths, resource: &str) -> PathBuf {
    provenance::record_path(&paths.records_dir(), "monsters", resource)
}

/// Writes a corpus of `m1` and `x1` and builds both.
fn two_resource_corpus(name: &str) -> BuildPaths {
    let directory = support::test_directory(name);
    let paths = support::corpus(&directory);
    fs::write(paths.source_path("x1"), support::monster_source_named("x1"))
        .expect("the second source");
    let mut manifest = support::read_manifest(&paths);
    manifest["wolfs"]["x1"] = json!({"res": "x1"});
    support::write_manifest(&paths, &manifest);
    let report = build(&paths);
    assert_eq!(report.outcomes.len(), 2, "both resources convert");
    assert_eq!(report.exit_code(), 0, "both sources convert");
    paths
}

/// Fingerprints the runtime layer the way a build records it.
fn runtime_fingerprint() -> String {
    let hashes: BTreeMap<String, String> = runtime::RUNTIME_FILES
        .iter()
        .map(|(relative, bytes)| ((*relative).to_string(), fingerprint::sha256_bytes(bytes)))
        .collect();
    fingerprint::fingerprint(&hashes).expect("the runtime hashes encode")
}

/// Asserts the ledger records both the runtime layer and one recipe's files.
fn assert_ledger(paths: &BuildPaths, resources: &[&str]) -> OwnershipLedger {
    let ledger = OwnershipLedger::load(&paths.intermediate);
    assert_eq!(ledger.schema, OWNED_SCHEMA);
    assert_eq!(ledger.namespace, "res://framewright");
    let expected: BTreeSet<String> = runtime::RUNTIME_FILES
        .iter()
        .map(|(relative, _)| (*relative).to_string())
        .collect();
    assert_eq!(ledger.runtime, expected, "the runtime layer is owned");

    let mut files = BTreeSet::from(["monsters/catalog.zip".to_string()]);
    for resource in resources {
        files.insert(format!("monsters/{resource}/animation.zip"));
    }
    assert_eq!(ledger.recipes["monsters"], files);
    ledger
}

#[test]
fn a_second_build_reuses_every_resource() {
    let directory = support::test_directory("reuse-second");
    let paths = support::corpus(&directory);
    let first = build(&paths);
    assert_eq!(first.exit_code(), 0);
    assert_eq!(
        first.counts().get("ok"),
        Some(&1),
        "the first build converts"
    );

    let delivered = fs::read(archive(&paths, "m1")).expect("the archive is delivered");
    let record =
        provenance::load_record(&record_path(&paths, "m1")).expect("the record is written");
    assert_eq!(record.schema, provenance::RECORD_SCHEMA);
    assert_eq!(
        record.files,
        BTreeMap::from([(
            "monsters/m1/animation.zip".to_string(),
            fingerprint::sha256_bytes(&delivered)
        )])
    );
    assert_eq!(record.delivery_hash, fingerprint::aggregate(&record.files));
    assert_eq!(
        record.consumed["swf"],
        fingerprint::sha256_bytes(&support::monster_source()),
        "the consumed source bytes are recorded"
    );
    assert_eq!(
        record.compiler_identity,
        CompilerIdentity::current(),
        "the record names the compiler that produced it"
    );
    let options = record.options.as_ref().expect("the options are recorded");
    assert_eq!(options.profile, "rendering");
    assert!(options.sprite_frame_rates.is_empty());
    assert!(record.toolchain.contains_key("godot"));
    assert_eq!(
        record.catalog_fingerprint,
        fingerprint::fingerprint(
            &manifest::monster_entries(&support::read_manifest(&paths))
                .expect("the manifest projects")[0]
                .projection
        )
        .expect("the projection encodes"),
        "the catalog fingerprint covers the manifest projection"
    );

    let second = build(&paths);
    assert_eq!(second.exit_code(), 0);
    assert_eq!(
        second.counts().get("reused"),
        Some(&1),
        "the second build converts nothing: {:?}",
        second.counts()
    );
    assert_eq!(second.outcomes[0].status, Status::Reused);
    assert_eq!(
        fs::read(archive(&paths, "m1")).expect("the archive"),
        delivered,
        "reuse changes no delivered byte"
    );
    assert_eq!(
        provenance::load_record(&record_path(&paths, "m1")).expect("the record"),
        record,
        "reuse leaves the record exactly as it was"
    );
    assert_ledger(&paths, &["m1"]);
    assert!(
        paths.records_dir().join("monsters/_catalog.json").is_file(),
        "a recipe's catalog has its own record"
    );
    assert!(
        paths.records_dir().join("_runtime.json").is_file(),
        "the runtime layer's record lives at the records root"
    );
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_source_only_compiler_change_forces_a_rebuild() {
    let directory = support::test_directory("reuse-compiler");
    let paths = support::corpus(&directory);
    build(&paths);
    let path = record_path(&paths, "m1");
    let mut record = provenance::load_record(&path).expect("the record is written");
    let artwork = record.artwork_fingerprint.clone();

    // Rebuild the record as a build of different sources would have left it:
    // only the source part of the compiler identity moves on, every other part
    // stays exactly as this build records it.
    let mut compiler_identity = record.compiler_identity.clone();
    compiler_identity.sources = "0".repeat(64);
    assert_eq!(
        compiler_identity.differing_parts(&record.compiler_identity),
        ["sources"],
        "the record differs from this compiler in its sources alone"
    );
    let other = fingerprint::artwork_fingerprint(&ArtworkInput {
        consumed: &record.consumed,
        options: record.options.as_ref().expect("the options are recorded"),
        corpus_stage: &BTreeMap::new(),
        compiler_identity: &compiler_identity,
        runtime_fingerprint: &runtime_fingerprint(),
    })
    .expect("the projection encodes");
    assert_ne!(other, artwork, "another compiler is another artwork");
    record.compiler_identity = compiler_identity.clone();
    record.build_fingerprint =
        fingerprint::build_fingerprint(&other, &record.toolchain).expect("it encodes");
    record.artwork_fingerprint = other;
    provenance::write_record(&path, &record).expect("the foreign record is written");

    let second = build(&paths);
    assert_eq!(
        second.outcomes[0].status,
        Status::Ok,
        "a source-only compiler change is converted again"
    );
    let refreshed = provenance::load_record(&path).expect("the record is rewritten");
    assert_eq!(refreshed.compiler_identity, CompilerIdentity::current());
    assert_eq!(refreshed.artwork_fingerprint, artwork);
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_manifest_only_edit_refreshes_the_catalog_without_recompiling() {
    let directory = support::test_directory("reuse-manifest");
    let paths = support::corpus(&directory);
    build(&paths);
    let delivered = fs::read(archive(&paths, "m1")).expect("the archive is delivered");
    let catalog = paths.delivery_root().join("monsters/catalog.zip");
    let catalog_before = fs::read(&catalog).expect("the catalog is delivered");

    let mut edited = support::read_manifest(&paths);
    edited["wolfs"]["R_m1"] = json!({"res": "m1", "name": "Renamed"});
    support::write_manifest(&paths, &edited);

    let entries = manifest::monster_entries(&edited).expect("the manifest projects");
    assert_ne!(
        fingerprint::fingerprint(&entries[0].projection).expect("it encodes"),
        provenance::load_record(&record_path(&paths, "m1"))
            .expect("the record")
            .catalog_fingerprint,
        "the manifest projection moved on"
    );

    let second = build(&paths);
    assert_eq!(
        second.outcomes[0].status,
        Status::Reused,
        "a manifest-only edit recompiles no artwork"
    );
    assert_eq!(
        fs::read(archive(&paths, "m1")).expect("the archive"),
        delivered
    );
    let refreshed = fs::read(&catalog).expect("the catalog");
    assert_ne!(refreshed, catalog_before, "the catalog is refreshed");
    let entries = support::member_json(&catalog, "manifest.json");
    assert!(
        entries["entries"]["R_m1"].is_object(),
        "the new key reaches the refreshed catalog"
    );
    assert!(entries["entries"]["m1"].is_object());
    assert_eq!(
        entries["packages"]["m1"]["catalog_keys"],
        json!(["D_m1", "R_m1", "m1"]),
        "the package lists every key that resolves to it"
    );
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_corrupted_delivered_file_forces_a_rebuild() {
    let directory = support::test_directory("reuse-corrupt");
    let paths = support::corpus(&directory);
    build(&paths);
    let delivered = fs::read(archive(&paths, "m1")).expect("the archive is delivered");

    fs::write(archive(&paths, "m1"), b"corrupted").expect("the archive is corrupted");
    let second = build(&paths);
    assert_eq!(second.exit_code(), 0);
    assert_eq!(
        second.outcomes[0].status,
        Status::Ok,
        "a delivered file whose hash moved on is converted again"
    );
    assert_eq!(
        fs::read(archive(&paths, "m1")).expect("the archive"),
        delivered,
        "the rebuild restores the recorded bytes"
    );
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_failing_source_keeps_the_previous_delivery_and_exits_one() {
    let directory = support::test_directory("reuse-failure");
    let paths = support::corpus(&directory);
    build(&paths);
    let delivered = fs::read(archive(&paths, "m1")).expect("the archive is delivered");
    let catalog = paths.delivery_root().join("monsters/catalog.zip");
    let catalog_before = fs::read(&catalog).expect("the catalog is delivered");

    fs::write(paths.source_path("m1"), b"not a swf").expect("the source is replaced");
    let failed = build(&paths);
    assert_eq!(failed.exit_code(), 1, "a failed resource fails the build");
    assert_eq!(failed.outcomes[0].status, Status::Error);
    assert!(
        failed.outcomes[0].error.is_some(),
        "the failure carries the reason the conversion gave"
    );
    assert_eq!(
        fs::read(archive(&paths, "m1")).expect("the archive"),
        delivered,
        "a failure never removes a delivered bundle"
    );
    assert_eq!(
        fs::read(&catalog).expect("the catalog"),
        catalog_before,
        "the previous catalog entry stays exactly as it was"
    );
    let failure = paths.intermediate.join("failures/monsters/m1.json");
    let recorded: serde_json::Value =
        serde_json::from_slice(&fs::read(&failure).expect("the failure is recorded"))
            .expect("the failure is JSON");
    assert_eq!(recorded["recipe"], json!("monsters"));
    assert_eq!(recorded["resource"], json!("m1"));
    assert!(recorded["error"].is_string());
    assert_ledger(&paths, &["m1"]);
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn force_converts_a_resource_whose_record_still_matches() {
    let directory = support::test_directory("reuse-force");
    let paths = support::corpus(&directory);
    build(&paths);
    let delivered = fs::read(archive(&paths, "m1")).expect("the archive is delivered");

    let forced = support::run_with(
        &paths,
        BuildOptions {
            kind: BuildKind::One(Recipe::Monsters),
            force: true,
            ..BuildOptions::default()
        },
    )
    .expect("the forced build runs");
    assert_eq!(forced.counts().get("ok"), Some(&1));
    assert_eq!(forced.outcomes[0].status, Status::Ok);
    assert_eq!(
        fs::read(archive(&paths, "m1")).expect("the archive"),
        delivered,
        "a forced rebuild produces the same bytes"
    );
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn dropping_a_resource_prunes_only_the_files_the_ledger_owns() {
    let paths = two_resource_corpus("reuse-prune");
    let directory = paths.assets.parent().expect("the assets have a parent");
    let dropped = archive(&paths, "x1");
    let record = record_path(&paths, "x1");
    assert!(dropped.is_file() && record.is_file());
    let handwritten = paths.delivery_root().join("monsters/x1/notes.txt");
    fs::write(&handwritten, b"kept").expect("a hand-written file is written");
    let unowned = paths.delivery_root().join("README.txt");
    fs::write(&unowned, b"kept").expect("an unowned file is written");
    assert_ledger(&paths, &["m1", "x1"]);

    let directory_before = paths.delivery_root().join("monsters/x1");
    assert!(directory_before.is_dir());

    let mut edited = support::read_manifest(&paths);
    edited["wolfs"]
        .as_object_mut()
        .expect("the wolf section is an object")
        .remove("x1");
    support::write_manifest(&paths, &edited);

    let pruned = build(&paths);
    assert_eq!(pruned.outcomes.len(), 1, "only m1 is selected now");
    assert!(!dropped.exists(), "the dropped bundle is pruned");
    assert!(!record.exists(), "its record is pruned with it");
    assert!(
        handwritten.is_file(),
        "a file the ledger does not own survives a cleanup"
    );
    assert!(
        unowned.is_file(),
        "and so does a file outside a resource tree"
    );
    assert!(
        archive(&paths, "m1").is_file(),
        "the surviving resource stays"
    );
    let ledger = assert_ledger(&paths, &["m1"]);
    assert!(!ledger.recipes["monsters"].contains("monsters/x1/animation.zip"));
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn a_restricted_build_keeps_the_ownership_it_did_not_consider() {
    let paths = two_resource_corpus("reuse-only");
    let directory = paths.assets.parent().expect("the assets have a parent");
    let archive_x1 = archive(&paths, "x1");
    assert!(archive_x1.is_file());

    let restricted = support::run_with(
        &paths,
        BuildOptions {
            kind: BuildKind::One(Recipe::Monsters),
            only: vec!["m1".to_string()],
            ..BuildOptions::default()
        },
    )
    .expect("the restricted build runs");
    assert_eq!(restricted.outcomes.len(), 1);
    assert_eq!(restricted.outcomes[0].resource, "m1");
    assert!(
        archive_x1.is_file(),
        "a resource the restricted build did not consider stays delivered"
    );
    assert!(
        record_path(&paths, "x1").is_file(),
        "and its record stays with it"
    );
    assert_ledger(&paths, &["m1", "x1"]);
    let catalog = support::member_json(
        &paths.delivery_root().join("monsters/catalog.zip"),
        "manifest.json",
    );
    assert!(
        catalog["entries"]["x1"].is_object(),
        "the restricted catalog keeps the entry it did not consider"
    );
    assert!(catalog["entries"]["m1"].is_object());
    let _ = fs::remove_dir_all(directory);
}

#[test]
fn a_ledger_from_another_schema_claims_nothing() {
    let directory = support::test_directory("reuse-ledger-schema");
    let paths = support::corpus(&directory);
    build(&paths);
    let stale = paths.delivery_root().join("monsters/m1/stale.txt");
    fs::write(&stale, b"kept").expect("a stale file is written");
    fs::write(
        paths.intermediate.join(OWNED_NAME),
        serde_json::to_vec_pretty(&json!({
            "schema": 1,
            "namespace": "res://framewright",
            "runtime": [],
            "recipes": {"monsters": ["monsters/m1/stale.txt"]},
        }))
        .expect("the foreign ledger serializes"),
    )
    .expect("the foreign ledger is written");

    build(&paths);
    assert!(
        stale.is_file(),
        "an ignored ledger owns nothing, so nothing is pruned from it"
    );
    assert_eq!(
        OwnershipLedger::load(&paths.intermediate).schema,
        OWNED_SCHEMA
    );
    assert!(
        !OwnershipLedger::load(&paths.intermediate)
            .owned()
            .is_empty()
    );

    // A ledger this build wrote does claim the file, and a later build prunes it.
    let mut ledger = OwnershipLedger::load(&paths.intermediate);
    ledger
        .recipes
        .get_mut("monsters")
        .expect("the recipe is owned")
        .insert("monsters/m1/stale.txt".to_string());
    ledger
        .write(&paths.intermediate)
        .expect("the ledger is written");
    build(&paths);
    assert!(
        !stale.exists(),
        "a claimed file is pruned once nothing delivers it"
    );
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_resource_without_a_delivered_tree_is_converted() {
    let directory = support::test_directory("reuse-missing");
    let paths = support::corpus(&directory);
    build(&paths);
    fs::remove_dir_all(paths.delivery_root().join("monsters/m1")).expect("the bundle is removed");

    let second = build(&paths);
    assert_eq!(
        second.outcomes[0].status,
        Status::Ok,
        "a missing bundle is not current, so it is converted again"
    );
    assert!(archive(&paths, "m1").is_file());
    let _ = fs::remove_dir_all(&directory);
}
