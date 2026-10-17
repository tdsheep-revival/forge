//! Assembly and publication form of one resource's delivered artifacts.
//!
//! Everything a resource delivers is built in memory and handed to the build
//! layer, which stages and publishes it. That keeps the delivery independent of
//! where the tree lands, and it is what makes two builds of one resource
//! byte-identical: the same payload, the same archive metadata, the same order.

pub mod animation;
pub mod catalog;
pub mod map;
pub mod names;
pub mod runtime;

use std::io::{Cursor, Write as _};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

use crate::compile::MonsterPlan;
use crate::wire;

/// The namespace every delivered resource path is built from.
pub const ROOT_NAMESPACE: &str = "res://framewright";

/// Why a delivery could not be assembled.
#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    /// A namespace is unusable, or a path segment would traverse upwards.
    #[error("{0}")]
    Namespace(String),
    /// An archive could not be encoded.
    #[error("could not write archive {name}: {detail}")]
    Archive {
        /// Archive the failure belongs to.
        name: String,
        /// What the encoder reported.
        detail: String,
    },
    /// A payload could not be serialized.
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    /// A catalog entry does not describe the recipe that renders it.
    #[error("{0}")]
    Catalog(String),
}

/// One file the converter produced, with the path it is published at.
///
/// A delivered file's relative path is rooted at the recipe, for example
/// `monsters/<resource>/animation.zip`; an intermediate's is the file name it
/// takes inside the resource's intermediate directory.
#[derive(Clone, Debug)]
pub struct DeliveredFile {
    /// Where the file belongs.
    pub relative: String,
    /// The file's bytes.
    pub bytes: Vec<u8>,
}

/// Everything one converted resource produces.
#[derive(Clone, Debug)]
pub struct ResourceArtifacts {
    /// The delivered animation archive.
    pub animation: DeliveredFile,
    /// Readable files published under `intermediate/<recipe>/<resource>/`.
    pub intermediates: Vec<DeliveredFile>,
}

/// Builds everything one converted resource delivers.
///
/// Writing the archive is the only stage that knows how large it became, so it
/// completes the plan's diagnostics and report on the way out.
pub fn build_resource(
    plan: &mut MonsterPlan,
    debug_json: bool,
) -> Result<ResourceArtifacts, DeliveryError> {
    let resource_dir = namespace_path(ROOT_NAMESPACE, &["monsters", &plan.resource])?;
    let archive = animation::build_archive(plan)?;
    plan.diagnostics
        .record_output(archive.animation_bytes, archive.pages);
    plan.report
        .output
        .record_output(archive.payload_bytes, archive.animation_bytes);

    let mut intermediates = vec![DeliveredFile {
        relative: names::CONVERSION_DIAGNOSTICS_NAME.to_string(),
        bytes: wire::stable_json(&plan.report)?,
    }];
    if debug_json {
        intermediates.push(DeliveredFile {
            relative: names::DEBUG_ANIMATION_NAME.to_string(),
            bytes: animation::debug_data(plan, &resource_dir)?,
        });
    }
    Ok(ResourceArtifacts {
        animation: DeliveredFile {
            relative: format!(
                "monsters/{}/{}",
                plan.resource,
                names::ANIMATION_ARCHIVE_NAME
            ),
            bytes: archive.bytes,
        },
        intermediates,
    })
}

/// Joins a namespace with child path segments, rejecting traversal.
pub fn namespace_path(namespace: &str, parts: &[&str]) -> Result<String, DeliveryError> {
    if !namespace.starts_with("res://") {
        return Err(DeliveryError::Namespace(format!(
            "Godot namespace '{namespace}' must start with 'res://'"
        )));
    }
    let mut segments: Vec<&str> = Vec::with_capacity(parts.len());
    for part in parts {
        let text = part.trim_matches('/');
        if text.is_empty() {
            continue;
        }
        if text.split('/').any(|segment| segment == "..") {
            return Err(DeliveryError::Namespace(format!(
                "namespace path segment '{part}' may not traverse upwards"
            )));
        }
        segments.push(text);
    }
    let base = namespace.trim_end_matches('/');
    if segments.is_empty() {
        Ok(base.to_string())
    } else {
        Ok(format!("{base}/{}", segments.join("/")))
    }
}

/// Writes one deterministic archive from already-ordered members.
///
/// Every entry carries the fixed 1980 date and Unix file attributes, and deflate
/// runs at its highest level, so the same members always produce the same bytes
/// and a repeat build changes nothing. The caller orders the members; the
/// reader-visible order is part of the delivered contract.
pub fn zip_bytes(label: &str, members: &[(&str, &[u8])]) -> Result<Vec<u8>, DeliveryError> {
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(9))
        .last_modified_time(DateTime::default());
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in members {
        writer
            .start_file(*name, options)
            .map_err(|error| archive_error(label, &error))?;
        writer
            .write_all(body)
            .map_err(|error| archive_error(label, &error))?;
    }
    let cursor = writer
        .finish()
        .map_err(|error| archive_error(label, &error))?;
    Ok(cursor.into_inner())
}

/// Renders an archive failure with the archive it belongs to.
fn archive_error(label: &str, detail: impl std::fmt::Display) -> DeliveryError {
    DeliveryError::Archive {
        name: label.to_string(),
        detail: detail.to_string(),
    }
}
