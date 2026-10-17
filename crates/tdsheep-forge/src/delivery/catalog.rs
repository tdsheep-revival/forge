//! The delivered catalog: every catalog key and the package that backs it.
//!
//! The catalog is what a downstream project reads to find a resource, so a key
//! never disappears because a conversion failed: the previously delivered entry
//! survives, and a restricted build keeps every entry it did not consider. Only
//! a successful conversion replaces one.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read as _};

use serde_json::{Map, Value};
use zip::ZipArchive;

use super::names::{
    ANIMATION_ARCHIVE_NAME, CATALOG_ARCHIVE_NAME, CATALOG_MEMBER_NAME, CATALOG_SCHEMA_VERSION,
};
use super::{DeliveryError, namespace_path, zip_bytes};
use crate::compile::Diagnostics;
use crate::manifest::ResourceEntry;
use crate::wire;

/// One resource's contribution to the delivered catalog.
#[derive(Clone, Debug)]
pub struct CatalogRow {
    /// The resource, and every catalog key that resolves to it.
    pub entry: ResourceEntry,
    /// Whether the conversion failed, so its previous entry keeps standing.
    pub failed: bool,
    /// The diagnostics of a converted resource.
    pub diagnostics: Option<Diagnostics>,
}

/// Renders the delivered catalog, merging the previously delivered one.
///
/// `keep` is the set of resources whose previous entry survives a build that
/// replaces the whole catalog, which is the resources that failed while their
/// delivered files stayed in place. `None` means the build is restricted, so
/// everything it did not consider also survives.
pub fn render(
    namespace: &str,
    rows: &[CatalogRow],
    previous: Option<&[u8]>,
    keep: Option<&BTreeSet<String>>,
) -> Result<Vec<u8>, DeliveryError> {
    let mut entries: BTreeMap<String, Value> = BTreeMap::new();
    let mut packages: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(previous) = previous {
        let (previous_entries, previous_packages) = read_previous(previous);
        for (key, entry) in previous_entries {
            let resource = entry
                .get("resource")
                .and_then(Value::as_str)
                .unwrap_or(&key)
                .to_string();
            if keeps_previous_entry(&resource, rows, keep) {
                entries.insert(key, entry);
            }
        }
        for (resource, package) in previous_packages {
            if keeps_previous_entry(&resource, rows, keep) {
                packages.insert(resource, package);
            }
        }
    }

    for row in rows {
        if row.failed {
            continue;
        }
        let resource = row.entry.resource_id.clone();
        let package = namespace_path(namespace, &["monsters", &resource, ANIMATION_ARCHIVE_NAME])?;
        for key in &row.entry.keys {
            let mut entry = Map::new();
            entry.insert("resource".to_string(), Value::from(resource.clone()));
            entry.insert("package".to_string(), Value::from(package.clone()));
            entries.insert(key.clone(), Value::Object(entry));
        }
        let mut fields = Map::new();
        fields.insert("package".to_string(), Value::from(package));
        fields.insert(
            "catalog_keys".to_string(),
            Value::Array(
                row.entry
                    .keys
                    .iter()
                    .map(|key| Value::from(key.clone()))
                    .collect(),
            ),
        );
        if let Some(diagnostics) = &row.diagnostics
            && let Value::Object(values) = wire::to_value(diagnostics)?
        {
            for (name, value) in values {
                if name != "catalog_keys" {
                    fields.insert(name, value);
                }
            }
        }
        packages.insert(resource, Value::Object(fields));
    }

    let mut manifest = Map::new();
    manifest.insert(
        "schema_version".to_string(),
        Value::from(CATALOG_SCHEMA_VERSION),
    );
    manifest.insert(
        "entries".to_string(),
        Value::Object(entries.into_iter().collect()),
    );
    manifest.insert(
        "packages".to_string(),
        Value::Object(packages.into_iter().collect()),
    );
    let payload = wire::compact_json(&Value::Object(manifest))?;
    zip_bytes(CATALOG_ARCHIVE_NAME, &[(CATALOG_MEMBER_NAME, &payload)])
}

/// Whether a previously delivered entry survives this build.
///
/// With `keep` unset the build is restricted, so everything it did not consider
/// survives. With `keep` set the build replaces the whole catalog, and only the
/// named resources — those that failed while their delivered files stay in
/// place — keep their previous entry.
pub fn keeps_previous_entry(
    identifier: &str,
    rows: &[CatalogRow],
    keep: Option<&BTreeSet<String>>,
) -> bool {
    match keep {
        None => !rows.iter().any(|row| row.entry.resource_id == identifier),
        Some(keep) => keep.contains(identifier),
    }
}

/// Reads the entries and packages of a previously delivered catalog.
///
/// A catalog that cannot be read is treated as absent: the published entries are
/// then rebuilt from this build's rows instead of failing a build that is
/// otherwise healthy.
fn read_previous(archive: &[u8]) -> (BTreeMap<String, Value>, BTreeMap<String, Value>) {
    let empty = (BTreeMap::new(), BTreeMap::new());
    let Ok(mut reader) = ZipArchive::new(Cursor::new(archive)) else {
        return empty;
    };
    let mut payload = String::new();
    let Ok(mut member) = reader.by_name(CATALOG_MEMBER_NAME) else {
        return empty;
    };
    if member.read_to_string(&mut payload).is_err() {
        return empty;
    }
    let Ok(manifest) = serde_json::from_str::<Value>(&payload) else {
        return empty;
    };
    let object = |name: &str| match manifest.get(name) {
        Some(Value::Object(values)) => values
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        _ => BTreeMap::new(),
    };
    (object("entries"), object("packages"))
}
