//! Coverage for the manifest projection, its aliases and `--only` resolution.

use std::fs;
use std::path::PathBuf;

use serde_json::json;
use tdsheep_forge::manifest::{self, ManifestError, ResourceEntry};

/// Creates a private test directory under the system temporary directory.
fn test_directory(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "tdsheep-forge-manifest-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).expect("the test directory is created");
    directory
}

/// Projects one inline manifest.
fn entries(manifest: &serde_json::Value) -> Vec<ResourceEntry> {
    manifest::monster_entries(manifest).expect("the manifest projects")
}

/// Returns one entry's keys.
fn keys(entry: &ResourceEntry) -> Vec<&str> {
    entry.keys.iter().map(String::as_str).collect()
}

#[test]
fn aliases_group_under_the_resource_they_name() {
    let manifest = json!({
        "wolfs": {
            "D_b": {"res": "b", "name": "ignored"},
            "b": {},
            "a": {"res": "a"},
            "D_a": {"res": "a"},
        }
    });
    let projected = entries(&manifest);
    assert_eq!(
        projected
            .iter()
            .map(|entry| entry.resource_id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(keys(&projected[0]), ["D_a", "a"]);
    assert_eq!(keys(&projected[1]), ["D_b", "b"]);
}

#[test]
fn the_projection_holds_only_what_a_conversion_depends_on() {
    let manifest = json!({
        "wolfs": {"a": {"res": "a", "name": "unrelated", "skills": [1, 2, 3]}}
    });
    let projected = entries(&manifest);
    assert_eq!(
        serde_json::to_value(&projected[0].projection).expect("the projection serializes"),
        json!({"resource": "a", "keys": ["a"]})
    );
}

#[test]
fn a_resource_falls_back_to_its_own_id() {
    let manifest = json!({
        "wolfs": {"plain": 7, "empty": {"res": ""}, "unset": {"res": null}}
    });
    let projected = entries(&manifest);
    assert_eq!(
        projected
            .iter()
            .map(|entry| entry.resource_id.as_str())
            .collect::<Vec<_>>(),
        ["empty", "plain", "unset"]
    );
}

#[test]
fn unsafe_resource_names_are_rejected() {
    for manifest in [
        json!({"wolfs": {"a/b": {}}}),
        json!({"wolfs": {"key": {"res": "a/b"}}}),
        json!({"wolfs": {"key": {"res": ".."}}}),
        json!({"wolfs": {".": {}}}),
        json!({"wolfs": {"key": {"res": "a\\b"}}}),
    ] {
        let error = manifest::monster_entries(&manifest).expect_err("the name is rejected");
        assert!(
            matches!(error, ManifestError::Shape(_)),
            "unexpected error: {error}"
        );
    }
}

#[test]
fn a_manifest_that_is_not_the_expected_shape_is_rejected() {
    assert!(manifest::monster_entries(&json!({})).is_err());
    assert!(manifest::monster_entries(&json!({"wolfs": []})).is_err());
    assert!(manifest::monster_entries(&json!({"wolfs": {"a": {}}})).is_ok());
}

#[test]
fn only_resolves_resources_and_catalog_keys() {
    let projected = entries(&json!({
        "wolfs": {"D_b": {"res": "b"}, "b": {}, "a": {"res": "a"}, "D_a": {"res": "a"}}
    }));

    let (selected, unknown) = manifest::select_entries(&projected, &["D_a".to_string()]);
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].resource_id, "a");
    assert!(unknown.is_empty());

    let (selected, unknown) = manifest::select_entries(
        &projected,
        &["b".to_string(), "ghost".to_string(), "D_a".to_string()],
    );
    assert_eq!(
        selected
            .iter()
            .map(|entry| entry.resource_id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(unknown, ["ghost"]);
}

#[test]
fn an_empty_only_selects_everything() {
    let projected = entries(&json!({"wolfs": {"a": {}, "b": {}}}));
    let (selected, unknown) = manifest::select_entries(&projected, &[]);
    assert_eq!(selected.len(), 2);
    assert!(unknown.is_empty());
}

#[test]
fn load_manifest_reads_a_json_object_or_fails_actionably() {
    let directory = test_directory("load");
    let path = directory.join("sys_config.json");
    fs::write(&path, br#"{"wolfs": {"a": {}}}"#).expect("the manifest is written");
    let manifest = manifest::load_manifest(&path).expect("the manifest loads");
    assert_eq!(entries(&manifest).len(), 1);

    fs::write(&path, b"[]").expect("the manifest is written");
    assert!(matches!(
        manifest::load_manifest(&path),
        Err(ManifestError::Shape(_))
    ));

    fs::write(&path, b"{").expect("the manifest is written");
    assert!(matches!(
        manifest::load_manifest(&path),
        Err(ManifestError::Read { .. })
    ));

    let missing = directory.join("absent.json");
    assert!(matches!(
        manifest::load_manifest(&missing),
        Err(ManifestError::Read { .. })
    ));
    let _ = fs::remove_dir_all(&directory);
}
