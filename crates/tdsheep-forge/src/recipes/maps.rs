//! Maps: compiled display lists delivered as Godot scene packages.
//!
//! One map resource becomes a scene the engine built, the vector symbols it
//! draws and a readable manifest. The scene is the only thing the engine can
//! write, so the compiler produces a typed plan first and the engine is left
//! with construction, packing, saving and inspection; everything else — the
//! symbols, the readable manifest, the catalog — is written from the plan.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde_json::Value;

use super::{Converted, RecipePlan, Tools, file_name};
use crate::build::BuildError;
use crate::build::context::{BuildContext, Profile, Recipe};
use crate::build::provenance::{self, Options};
use crate::delivery::catalog::CatalogRow;
use crate::delivery::{DeliveredFile, DeliveryError, map};
use crate::manifest::{self, ManifestError, ResourceEntry};
use crate::{compile, export, optimize, wire};

/// Maximum intended camera zoom the size passes preserve fidelity for.
pub const MAX_ZOOM: f64 = 3.0;
/// Occupied tile regions allowed per source texture.
pub const TILE_LIMIT: i64 = 16;
/// Occupied tile regions allowed per source texture in the size profile.
pub const TILE_LIMIT_SIZE: i64 = 64;
/// Readable name of the size pass chain's journal.
pub const OPTIMIZATION_JOURNAL: &str = "optimization.json";

/// The map pipeline.
pub struct Maps;

impl RecipePlan for Maps {
    fn name(&self) -> &'static str {
        Recipe::Maps.name()
    }

    fn catalog_path(&self) -> &'static str {
        Recipe::Maps.catalog_path()
    }

    fn entries(&self, manifest: &Value) -> Result<Vec<ResourceEntry>, ManifestError> {
        manifest::map_entries(manifest)
    }

    fn preflight(&self) -> Result<Tools, BuildError> {
        // The engine has to be there before anything is converted, so a build
        // never publishes half of the corpus and then discovers it cannot make
        // a scene.
        Ok(Tools {
            godot: Some(export::preflight()?),
        })
    }

    fn options(&self, context: &BuildContext<'_>) -> Options {
        let tile_limit = match context.options.profile {
            Profile::Rendering => TILE_LIMIT,
            Profile::Size => TILE_LIMIT_SIZE,
        };
        // The size pass chain is part of the conversion, so its revision, its
        // gates and the rules of every pass it runs are recorded with the
        // options: a build that changes one of them recompiles the artwork
        // instead of reusing a delivery made under other rules.
        let optimization = optimize::OptimizeOptions::new(MAX_ZOOM);
        Options::new(context.options.profile.name(), BTreeMap::new())
            .with(
                "raster_scale",
                wire::number(compile::map::BAKED_RASTER_SCALE),
            )
            .with("scene_format", Value::from("scn"))
            .with("max_zoom", wire::number(MAX_ZOOM))
            .with("tile_limit", Value::from(tile_limit))
            .with("optimization", optimization.options_json())
    }

    fn resource_options(&self, context: &BuildContext<'_>, _entry: &ResourceEntry) -> Options {
        // A map converts with the build's options alone: it has no nested-clip
        // rate overrides.
        self.options(context)
    }

    fn convert(
        &self,
        context: &BuildContext<'_>,
        tools: &Tools,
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
        let document =
            framewright::source::Document::load(&bytes).map_err(|error| error.to_string())?;
        let file = file_name(&source);
        let mut plan =
            compile::map::compile_map(&document, &entry.resource_id, &entry.keys, &file, &bytes)
                .map_err(|error| error.to_string())?;
        // The size passes run before the scene is built, because they decide what
        // the scene draws: a pruned asset has no node, a shared one is drawn by
        // more of them, and a reduced or cropped texture is drawn at the scale and
        // position its own view rect now describes.
        let optimization = optimize::OptimizeOptions::new(MAX_ZOOM);
        let report = optimize::pipeline::run(
            &mut plan,
            tools.godot().map_err(|error| error.to_string())?,
            context.namespace,
            &optimization,
            &context.paths.staging_root(),
        )
        .map_err(|error| error.to_string())?;
        for row in &report.passes {
            println!("        {}", row.line(&entry.resource_id));
        }
        println!("        {}", report.line(&entry.resource_id));
        let artifacts = map::convert_scene(
            tools.godot().map_err(|error| error.to_string())?,
            &mut plan,
            context.namespace,
            &context.paths.staging_root(),
        )
        .map_err(|error| error.to_string())?;
        let diagnostics = wire::to_value(&plan.diagnostics).map_err(|error| error.to_string())?;
        let mut intermediates = artifacts.intermediates;
        intermediates.push(DeliveredFile {
            relative: OPTIMIZATION_JOURNAL.to_string(),
            bytes: wire::stable_json(&report).map_err(|error| error.to_string())?,
        });
        Ok(Converted {
            files: artifacts.files,
            intermediates,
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
        map::render_catalog(context.namespace, rows, previous, keep)
    }
}
