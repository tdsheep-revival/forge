//! The registered conversion pipelines.
//!
//! Every recipe converts one kind of resource and decides everything that is
//! specific to it: how the manifest selects its resources, which external tools
//! it needs, which options participate in its fingerprints, what one converted
//! resource delivers, and how its catalog is rendered. The build layer
//! orchestrates those recipes without knowing any of it — it selects, converts
//! through staging, records provenance and reuses unchanged work the same way
//! for every recipe.
//!
//! A recipe also decides how its resources are converted: one at a time, or as
//! one batch through [`RecipePlan::convert_all`]. The maps recipe converts its
//! maps together, because the size passes share one engine measurement project
//! and the final scenes share one export project for a whole build; a recipe
//! whose conversions are independent keeps the default and converts one at a
//! time.
//!
//! A recipe is a stateless value looked up by name, so the orchestrator can
//! treat a build of one recipe and a build of `all` identically.

pub mod maps;
pub mod monsters;

use std::collections::BTreeSet;

use serde_json::Value;

use crate::build::context::{BuildContext, Recipe};
use crate::build::provenance::Options;
use crate::build::{BuildError, fingerprint};
use crate::delivery::catalog::CatalogRow;
use crate::delivery::{DeliveredFile, DeliveryError};
use crate::export::GodotTools;
use crate::manifest::{ManifestError, ResourceEntry};

/// The external tools one recipe resolved for a build.
///
/// A recipe that needs no external tool records nothing, so a monster build
/// never depends on an engine being installed.
#[derive(Clone, Debug, Default)]
pub struct Tools {
    /// The engine and rasteriser a scene recipe needs, when it needs them.
    pub godot: Option<GodotTools>,
}

impl Tools {
    /// Returns the tools a recipe that needs no external process uses.
    pub fn none() -> Self {
        Self::default()
    }

    /// Returns the engine tools, or a build error naming the missing recipe.
    pub fn godot(&self) -> Result<&GodotTools, BuildError> {
        self.godot.as_ref().ok_or_else(|| {
            BuildError::Usage(
                "this recipe needs the Godot export tools, which were not resolved".to_string(),
            )
        })
    }
}

/// Everything one converted resource delivers.
pub struct Converted {
    /// Delivered files, with their delivery-relative paths.
    pub files: Vec<DeliveredFile>,
    /// Readable files published under the intermediate tree.
    pub intermediates: Vec<DeliveredFile>,
    /// What the conversion measured, recorded verbatim.
    pub diagnostics: Value,
}

/// One conversion pipeline.
pub trait RecipePlan: Sync {
    /// Returns the recipe's recorded name.
    fn name(&self) -> &'static str;

    /// Returns the delivered catalog path of this recipe.
    fn catalog_path(&self) -> &'static str;

    /// Resolves the manifest to the resources this recipe converts.
    fn entries(&self, manifest: &Value) -> Result<Vec<ResourceEntry>, ManifestError>;

    /// Resolves the external tools this recipe needs, once per build.
    ///
    /// A tool that is missing or unusable fails here, before anything is
    /// converted, so a build never publishes half of what it was asked for.
    fn preflight(&self) -> Result<Tools, BuildError>;

    /// Returns the options every resource of this recipe converts with.
    fn options(&self, context: &BuildContext<'_>) -> Options;

    /// Returns the options one resource converts with.
    fn resource_options(&self, context: &BuildContext<'_>, entry: &ResourceEntry) -> Options;

    /// Converts one resource into everything it delivers.
    ///
    /// A failure here is a failure of that resource alone: the message is
    /// recorded, the previously delivered files stay in place, and the build
    /// continues with the other resources.
    fn convert(
        &self,
        context: &BuildContext<'_>,
        tools: &Tools,
        entry: &ResourceEntry,
    ) -> Result<Converted, String>;

    /// Converts every resource of one recipe that needs converting.
    ///
    /// The results are aligned with `entries`, and the build publishes each one
    /// exactly as it would publish a single conversion. The default converts one
    /// resource at a time; a recipe whose conversions share an expensive boundary
    /// overrides this to convert the whole batch at once. The maps recipe shares
    /// one engine session for a whole build — one measurement project for the
    /// barriers and one export project for the final scenes — so it converts its
    /// maps together, running the engine once per barrier and once for the whole
    /// export instead of once per map.
    fn convert_all(
        &self,
        context: &BuildContext<'_>,
        tools: &Tools,
        entries: &[ResourceEntry],
    ) -> Vec<Result<Converted, String>> {
        entries
            .iter()
            .map(|entry| self.convert(context, tools, entry))
            .collect()
    }

    /// Renders this recipe's delivered catalog.
    fn catalog(
        &self,
        context: &BuildContext<'_>,
        rows: &[CatalogRow],
        previous: Option<&[u8]>,
        keep: Option<&BTreeSet<String>>,
    ) -> Result<Vec<u8>, DeliveryError>;
}

/// Returns the registered pipeline of one recipe.
pub fn plan(recipe: Recipe) -> &'static dyn RecipePlan {
    match recipe {
        Recipe::Monsters => &monsters::Monsters,
        Recipe::Maps => &maps::Maps,
    }
}

/// Returns a path's file name, for the readable report.
pub(crate) fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Fingerprints the runtime layer this build delivers.
///
/// The runtime layer is part of every delivery, so a change to it invalidates
/// every resource a build would otherwise reuse.
pub fn runtime_fingerprint() -> Result<String, BuildError> {
    let hashes: std::collections::BTreeMap<String, String> =
        crate::delivery::runtime::RUNTIME_FILES
            .iter()
            .map(|(relative, bytes)| ((*relative).to_string(), fingerprint::sha256_bytes(bytes)))
            .collect();
    Ok(fingerprint::fingerprint(&hashes)?)
}
