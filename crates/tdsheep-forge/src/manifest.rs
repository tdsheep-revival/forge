//! Interpretation of the user-supplied `sys_config.json` manifest.
//!
//! Only the sections and fields a recipe actually consumes enter the effective
//! projection, so an unrelated manifest edit never changes what this crate
//! converts — and never enters a fingerprint. Monster catalog keys that name the
//! same SWF stay grouped: the delivered catalog keeps every one of them, while
//! the SWF is converted once.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

/// Manifest section holding the public map catalog.
pub const MAP_SECTION: &str = "umaps";
/// Manifest section holding the monster catalog.
pub const MONSTER_SECTION: &str = "wolfs";
/// Monster field naming the SWF resource that backs a catalog entry.
pub const MONSTER_RESOURCE_FIELD: &str = "res";

/// Why a manifest could not be interpreted.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// The manifest file could not be read, or is not JSON.
    #[error("could not read manifest {path}: {detail}")]
    Read {
        /// Manifest path as it was requested.
        path: String,
        /// What the reader or the JSON parser reported.
        detail: String,
    },
    /// The manifest is readable JSON but not the shape the pipeline expects.
    #[error("{0}")]
    Shape(String),
}

/// One resource selected from the manifest for conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceEntry {
    /// The SWF resource this entry converts.
    pub resource_id: String,
    /// Every catalog key that resolves to this resource, sorted.
    pub keys: Vec<String>,
    /// The manifest facts this conversion depends on.
    pub projection: Projection,
}

/// The manifest projection of one resource.
///
/// A fingerprint covers exactly these fields, so an unrelated manifest edit
/// never invalidates a converted resource: a monster record's display name,
/// attributes and skills stay out of it, and so does every map field a
/// conversion does not read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Projection {
    /// One monster resource and the catalog keys that resolve to it.
    Monster {
        /// The SWF resource the catalog keys resolve to.
        resource: String,
        /// Every catalog key that resolves to this resource, sorted.
        keys: Vec<String>,
    },
    /// One map resource and the catalog facts its entry carries.
    Map {
        /// The map id, which is also the export name and the resource name.
        id: String,
        /// The map's authored display name.
        name: String,
        /// The map's catalog order.
        index: i64,
        /// The level a player needs, when the map declares one.
        need_lev: Option<i64>,
    },
}

/// Reads the manifest JSON object, or fails with an actionable error.
pub fn load_manifest(path: &Path) -> Result<Value, ManifestError> {
    let text = std::fs::read_to_string(path).map_err(|error| ManifestError::Read {
        path: display(path),
        detail: error.to_string(),
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|error| ManifestError::Read {
        path: display(path),
        detail: error.to_string(),
    })?;
    if !value.is_object() {
        return Err(ManifestError::Shape(format!(
            "manifest {} must contain a JSON object",
            display(path)
        )));
    }
    Ok(value)
}

/// Returns one required manifest section.
pub fn section<'a>(manifest: &'a Value, name: &str) -> Result<&'a Value, ManifestError> {
    match manifest.get(name) {
        Some(value) if value.is_object() => Ok(value),
        _ => Err(ManifestError::Shape(format!(
            "manifest must contain an object at '{name}'"
        ))),
    }
}

/// Resolves monster catalog keys to the resources that share one SWF.
///
/// Aliases that point at the same resource stay grouped so the delivered
/// catalog keeps every key, while the resource itself is converted once. The
/// resource an entry belongs to is its [`MONSTER_RESOURCE_FIELD`] override when
/// that is a non-empty string, and its own id otherwise.
pub fn monster_entries(manifest: &Value) -> Result<Vec<ResourceEntry>, ManifestError> {
    let section = section(manifest, MONSTER_SECTION)?;
    let entries = section
        .as_object()
        .expect("a manifest section is an object");
    // The recorded policy reads the catalog in sorted key order, so the order is
    // established here instead of being inherited from the JSON object.
    let mut keys: Vec<&String> = entries.keys().collect();
    keys.sort();
    let mut by_resource: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for key in keys {
        let entry = &entries[key];
        by_resource
            .entry(resource_name(key, entry)?)
            .or_default()
            .push(key.clone());
    }
    Ok(by_resource
        .into_iter()
        .map(|(resource, mut keys)| {
            // Sort explicitly: the manifest object's iteration order depends on
            // whether any crate in the build enables `serde_json`'s
            // `preserve_order` feature, and a delivered catalog must not.
            keys.sort();
            ResourceEntry {
                projection: Projection::Monster {
                    resource: resource.clone(),
                    keys: keys.clone(),
                },
                resource_id: resource,
                keys,
            }
        })
        .collect())
}

/// Resolves the map catalog to the resources that back it.
///
/// The projection is exactly the map's id, name, index and optional level, and
/// the entries are ordered by index and then id, so a catalog never depends on
/// the manifest object's own ordering. A map id becomes a file stem under the
/// assets directory and the export name inside its source, so it has to be a
/// bare basename.
pub fn map_entries(manifest: &Value) -> Result<Vec<ResourceEntry>, ManifestError> {
    let section = section(manifest, MAP_SECTION)?;
    let entries = section
        .as_object()
        .expect("a manifest section is an object");
    let mut keys: Vec<&String> = entries.keys().collect();
    keys.sort();
    let mut resolved: Vec<ResourceEntry> = Vec::with_capacity(keys.len());
    for key in keys {
        if key.is_empty() {
            return Err(ManifestError::Shape(
                "every map id must be a non-empty string".to_string(),
            ));
        }
        if !is_bare_basename(key) {
            return Err(ManifestError::Shape(format!(
                "map '{key}' has unsafe resource name '{key}'"
            )));
        }
        let entry = &entries[key];
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| ManifestError::Shape(format!("map '{key}' is missing its name")))?;
        let index = entry
            .get("index")
            .and_then(Value::as_i64)
            .ok_or_else(|| ManifestError::Shape(format!("map '{key}' has an invalid index")))?;
        let need_lev = match entry.get("need_lev") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_i64().ok_or_else(|| {
                ManifestError::Shape(format!("map '{key}' has an invalid need_lev"))
            })?),
        };
        resolved.push(ResourceEntry {
            resource_id: key.clone(),
            keys: vec![key.clone()],
            projection: Projection::Map {
                id: key.clone(),
                name: name.to_string(),
                index,
                need_lev,
            },
        });
    }
    resolved.sort_by(|left, right| {
        let key = |entry: &ResourceEntry| match &entry.projection {
            Projection::Map { index, id, .. } => (*index, id.clone()),
            Projection::Monster { resource, .. } => (0, resource.clone()),
        };
        key(left).cmp(&key(right))
    });
    Ok(resolved)
}

/// Resolves an optional `res` override, rejecting unsafe resource names.
///
/// A resource name becomes a file stem under the assets directory, so it must
/// be a bare basename: neither an empty name nor one carrying a path separator
/// is accepted, whichever direction the separator leans.
fn resource_name(key: &str, entry: &Value) -> Result<String, ManifestError> {
    let resource = entry
        .get(MONSTER_RESOURCE_FIELD)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(key);
    if !is_bare_basename(resource) {
        return Err(ManifestError::Shape(format!(
            "resource '{key}' has unsafe resource name '{resource}'"
        )));
    }
    Ok(resource.to_string())
}

/// Whether a resource name is a non-empty file stem without directory parts.
fn is_bare_basename(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\'])
}

/// Resolves `--only` values as either a resource id or a catalog key.
///
/// The selection is returned in resource-id order, and every value that matched
/// neither a resource nor a key is reported so the caller can refuse the build.
pub fn select_entries(
    entries: &[ResourceEntry],
    requested: &[String],
) -> (Vec<ResourceEntry>, Vec<String>) {
    if requested.is_empty() {
        return (entries.to_vec(), Vec::new());
    }
    let by_key = |key: &str| {
        entries
            .iter()
            .find(|entry| entry.keys.iter().any(|k| k == key))
    };
    let mut selected: BTreeMap<&str, &ResourceEntry> = BTreeMap::new();
    let mut unknown = Vec::new();
    for value in requested {
        let found = match entries.iter().find(|entry| entry.resource_id == *value) {
            Some(entry) => Some(entry),
            None => by_key(value),
        };
        match found {
            Some(entry) => {
                selected.insert(entry.resource_id.as_str(), entry);
            }
            None => unknown.push(value.clone()),
        }
    }
    (selected.into_values().cloned().collect(), unknown)
}

/// Renders a path for diagnostics.
fn display(path: &Path) -> String {
    path.display().to_string()
}
