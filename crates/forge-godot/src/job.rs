//! Reading the job and writing the report.
//!
//! The job is the only input this extension accepts and the report is the only
//! thing the host reads back, so both are handled where the contract types
//! live. The job is read strictly: unknown fields are rejected, and the
//! revision it declares is checked *before* its body is interpreted, so a
//! library that is older than the job it was handed fails with a message that
//! names the recipe which rebuilds it instead of reading the scene wrongly.

use std::fs;
use std::path::Path;

use godot::prelude::godot_error;
use serde_json::Value;
use tdsheep_forge::compile::map::MapDiagnostics;
use tdsheep_forge::export::{CONTRACT_VERSION, ExportJob, ExportReport};

/// The recipe that rebuilds this extension.
///
/// Every failure that a stale library causes names it, because that is the
/// command the reader has to run.
pub const BUILD_RECIPE: &str = "just build-godot";

/// A job that could not be used.
pub struct JobFailure {
    /// The process exit code the failure deserves.
    pub code: i32,
    /// What went wrong, for the engine log.
    pub message: String,
    /// The report to write when enough of the job could still be read.
    ///
    /// It is boxed because a failure that carries no report is the common case
    /// and a report is a large value to move through every `Result`.
    pub report: Option<Box<ExportReport>>,
}

impl JobFailure {
    /// Builds the failure of a job file that could not be read.
    fn unreadable(path: &Path, detail: &dyn std::fmt::Display) -> Self {
        Self {
            code: crate::scene::FAILURE,
            message: format!("could not read the export job {}: {detail}", path.display()),
            report: None,
        }
    }

    /// Builds the failure of a job this library was not built for.
    fn stale(contract: Option<u64>, report: Option<Box<ExportReport>>) -> Self {
        Self {
            code: crate::scene::CONTRACT_MISMATCH,
            message: stale_message(contract),
            report,
        }
    }

    /// Prints the failure and writes its report when it has one.
    pub fn finish(self, report_path: &Path) -> i32 {
        godot_error!("{}", self.message);
        if let Some(report) = &self.report
            && let Err(detail) = write_report(report_path, report)
        {
            godot_error!("{detail}");
        }
        self.code
    }
}

/// Reads the job at `path`, rejecting a revision this library cannot speak.
pub fn read_job(path: &Path) -> Result<ExportJob, JobFailure> {
    let bytes = fs::read(path).map_err(|error| JobFailure::unreadable(path, &error))?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|error| JobFailure::unreadable(path, &error))?;
    let contract = value.get("contract").and_then(Value::as_u64);
    if contract != Some(u64::from(CONTRACT_VERSION)) {
        let report = stale_report(&value, contract);
        return Err(JobFailure::stale(contract, report));
    }
    serde_json::from_value(value).map_err(|error| JobFailure::unreadable(path, &error))
}

/// Writes the report at `path`, creating its directory.
pub fn write_report(path: &Path, report: &ExportReport) -> Result<(), String> {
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

/// What a reader has to do about the revision the job declares.
fn stale_message(contract: Option<u64>) -> String {
    match contract {
        Some(found) => format!(
            "the export job speaks contract {found} but this extension speaks contract \
             {CONTRACT_VERSION}; rebuild it with `{BUILD_RECIPE}`"
        ),
        None => format!(
            "the export job declares no `contract` revision; rebuild this extension with \
             `{BUILD_RECIPE}`"
        ),
    }
}

/// Reports a stale job with the diagnostics it still carries.
///
/// The host reads a report for every failed run, so a job that is stale but
/// otherwise well-formed still gets one; a job whose diagnostics cannot be read
/// at all cannot be reported and is only printed.
fn stale_report(value: &Value, contract: Option<u64>) -> Option<Box<ExportReport>> {
    let diagnostics: MapDiagnostics =
        serde_json::from_value(value.get("diagnostics")?.clone()).ok()?;
    Some(Box::new(ExportReport {
        contract: contract
            .and_then(|found| u32::try_from(found).ok())
            .unwrap_or(CONTRACT_VERSION),
        ok: false,
        files: Vec::new(),
        nodes: 0,
        diagnostics,
        errors: vec![stale_message(contract)],
    }))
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
