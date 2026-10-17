//! Monsters: compiled symbol timelines delivered as animation archives.
//!
//! One monster resource becomes one self-contained `animation.zip` plus its
//! readable diagnostics. The symbol library, the packed atlas pages and the
//! sampled action timelines all live inside that archive, so a deployment
//! copies a single file per resource and no page is shared with anybody.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde_json::Value;

use super::{Converted, RecipePlan, Tools, file_name};
use crate::build::BuildError;
use crate::build::context::{BuildContext, Recipe};
use crate::build::provenance::{self, Options};
use crate::delivery::catalog::CatalogRow;
use crate::delivery::{self, DeliveryError};
use crate::manifest::{self, ManifestError, ResourceEntry};
use crate::{compile, wire};

/// The monster pipeline.
pub struct Monsters;

impl RecipePlan for Monsters {
    fn name(&self) -> &'static str {
        Recipe::Monsters.name()
    }

    fn catalog_path(&self) -> &'static str {
        Recipe::Monsters.catalog_path()
    }

    fn entries(&self, manifest: &Value) -> Result<Vec<ResourceEntry>, ManifestError> {
        manifest::monster_entries(manifest)
    }

    fn preflight(&self) -> Result<Tools, BuildError> {
        // A monster converts from its own bytes alone: no engine, no
        // rasteriser, and nothing to resolve before the build starts.
        Ok(Tools::none())
    }

    fn options(&self, context: &BuildContext<'_>) -> Options {
        Options::new(context.options.profile.name(), BTreeMap::new())
    }

    fn resource_options(&self, context: &BuildContext<'_>, entry: &ResourceEntry) -> Options {
        Options::new(
            context.options.profile.name(),
            compile::override_names(&context.options.overrides(&entry.resource_id)),
        )
    }

    fn convert(
        &self,
        context: &BuildContext<'_>,
        _tools: &Tools,
        entry: &ResourceEntry,
    ) -> Result<Converted, String> {
        let paths = context.paths;
        let source = paths.source_path(&entry.resource_id);
        if !source.is_file() {
            return Err(format!(
                "Source SWF is missing: {}",
                provenance::relative_display(&source, &paths.assets)
            ));
        }
        let bytes = fs::read(&source).map_err(|error| error.to_string())?;
        let file = file_name(&source);
        let overrides = context.options.overrides(&entry.resource_id);
        let mut plan = compile::monster::compile_resource(entry, &file, &bytes, &overrides)
            .map_err(|error| error.to_string())?;
        let artifacts = delivery::build_resource(&mut plan, context.options.debug_json)
            .map_err(|error| error.to_string())?;
        let diagnostics = wire::to_value(&plan.diagnostics).map_err(|error| error.to_string())?;
        Ok(Converted {
            files: vec![artifacts.animation],
            intermediates: artifacts.intermediates,
            diagnostics,
        })
    }

    fn catalog(
        &self,
        context: &BuildContext<'_>,
        rows: &[CatalogRow],
        previous: Option<&[u8]>,
        keep: Option<&BTreeSet<String>>,
    ) -> Result<Vec<u8>, DeliveryError> {
        delivery::catalog::render(context.namespace, rows, previous, keep)
    }
}
