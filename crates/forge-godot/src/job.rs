//! Reading the batch and writing the report.
//!
//! The batch is the only input this extension accepts and the report is the
//! only thing the host reads back, so both are handled where the contract types
//! live. The batch is read strictly: unknown fields are rejected, and the
//! revision it declares is checked *before* its body is interpreted, so a
//! library that is older than the batch it was handed fails with a message that
//! names the recipe which rebuilds it instead of reading the scenes wrongly.

use std::fs;
use std::path::Path;

use godot::prelude::godot_error;
use serde_json::Value;
use tdsheep_forge::export::{CONTRACT_VERSION, ExportBatch, ExportBatchReport};

/// The recipe that rebuilds this extension.
///
/// Every failure that a stale library causes names it, because that is the
/// command the reader has to run.
pub const BUILD_RECIPE: &str = "just build-godot";

/// A batch that could not be used.
pub struct JobFailure {
    /// The process exit code the failure deserves.
    pub code: i32,
    /// What went wrong, for the engine log.
    pub message: String,
}

impl JobFailure {
    /// Builds the failure of a batch file that could not be read.
    fn unreadable(path: &Path, detail: &dyn std::fmt::Display) -> Self {
        Self {
            code: crate::scene::FAILURE,
            message: format!(
                "could not read the export batch {}: {detail}",
                path.display()
            ),
        }
    }

    /// Builds the failure of a batch this library was not built for.
    fn stale(contract: Option<u64>) -> Self {
        Self {
            code: crate::scene::CONTRACT_MISMATCH,
            message: stale_message(contract),
        }
    }

    /// Prints the failure and returns its exit code.
    ///
    /// A batch that cannot be read produces no report: there is no job the host
    /// could attribute it to, so the run itself is the failure.
    pub fn finish(self) -> i32 {
        godot_error!("{}", self.message);
        self.code
    }
}

/// Reads the batch at `path`, rejecting a revision this library cannot speak.
pub fn read_batch(path: &Path) -> Result<ExportBatch, JobFailure> {
    let bytes = fs::read(path).map_err(|error| JobFailure::unreadable(path, &error))?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|error| JobFailure::unreadable(path, &error))?;
    let contract = value.get("contract").and_then(Value::as_u64);
    if contract != Some(u64::from(CONTRACT_VERSION)) {
        return Err(JobFailure::stale(contract));
    }
    serde_json::from_value(value).map_err(|error| JobFailure::unreadable(path, &error))
}

/// Writes the report at `path`, creating its directory.
pub fn write_report(path: &Path, report: &ExportBatchReport) -> Result<(), String> {
    let target = path.display();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {target}: {error}"))?;
    }
    let json = serde_json::to_vec_pretty(report)
        .map_err(|error| format!("could not render the export report: {error}"))?;
    fs::write(path, json)
        .map_err(|error| format!("could not write the export report to {target}: {error}"))
}

/// What a reader has to do about the revision the batch declares.
fn stale_message(contract: Option<u64>) -> String {
    match contract {
        Some(found) => format!(
            "the export batch speaks contract {found} but this extension speaks contract \
             {CONTRACT_VERSION}; rebuild it with `{BUILD_RECIPE}`"
        ),
        None => format!(
            "the export batch declares no `contract` revision; rebuild this extension with \
             `{BUILD_RECIPE}`"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contract_that_differs_names_the_recipe() {
        let message = stale_message(Some(u64::from(CONTRACT_VERSION) + 1));
        assert!(message.contains("just build-godot"), "{message}");
        assert!(
            message.contains(&(CONTRACT_VERSION + 1).to_string()),
            "{message}"
        );
    }

    #[test]
    fn a_missing_contract_names_the_recipe() {
        let message = stale_message(None);
        assert!(message.contains("just build-godot"), "{message}");
    }
}
