//! Canonical names and relative paths of the generated runtime assets.

/// Delivered animation archive name.
pub const ANIMATION_ARCHIVE_NAME: &str = "animation.zip";
/// Member of that archive holding the schema-4 runtime payload.
pub const ANIMATION_MEMBER_NAME: &str = "animation.json";
/// Delivered catalog archive name.
pub const CATALOG_ARCHIVE_NAME: &str = "catalog.zip";
/// Member of that archive holding the delivered catalog manifest.
pub const CATALOG_MEMBER_NAME: &str = "manifest.json";
/// Readable conversion diagnostics of one resource.
pub const CONVERSION_DIAGNOSTICS_NAME: &str = "conversion_diagnostics.json";
/// Readable animation debug data of one resource.
pub const DEBUG_ANIMATION_NAME: &str = "animation_debug.json";
/// Prefix that marks an atlas page living inside the animation archive.
pub const ARCHIVE_PATH_PREFIX: &str = "zip://";
/// Schema version of the delivered runtime payload.
pub const RUNTIME_SCHEMA_VERSION: u32 = 4;
/// Schema version of the delivered catalog.
pub const CATALOG_SCHEMA_VERSION: u32 = 2;

/// Returns the member name of one atlas page.
pub fn atlas_name(page: usize) -> String {
    format!("atlas_{page}.svg")
}
