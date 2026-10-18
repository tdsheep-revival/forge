//! Maps: compiled display lists delivered as Godot scene packages.
//!
//! One map resource becomes a scene the engine built, the vector symbols it
//! draws, and a readable manifest of what the conversion decided. The scene is
//! the only thing a downstream project loads; the symbols are its textures and
//! the manifest is the audit trail.
//!
//! Delivered per resource: `maps/<id>/map.scn` and `maps/<id>/symbols/*`.
//! A texture the compression pass accepted is delivered with the engine's own
//! `.import` sidecar beside it — `maps/<id>/symbols/<key>.png.import` — because a
//! downstream project needs those settings to import the texture compressed;
//! a texture no trial accepted has no sidecar and imports losslessly.
//! Readable, and never delivered: `maps/<id>/map.json` (the manifest) and
//! `maps/<id>/map.tscn` (the same scene in text form). All maps of a build
//! share one catalog at `maps/catalog.json`, and they share one host session as
//! well: the whole corpus is imported once and every scene is built in one
//! engine run, so a map failing never costs the others their run either.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use super::{DeliveredFile, DeliveryError, namespace_path};
use crate::build::staging::StagingDirectory;
use crate::compile::map::{MapAssetFormat, MapPlan, PlanNode, PlanPart, readable_manifest};
use crate::delivery::catalog::{CatalogRow, keeps_previous_entry};
use crate::export::{
    AssetFormat, AssetSpec, Color, ExportBatch, ExportError, ExportJob, GodotTools, NodeSpec,
    Scalar, Transform, host,
};
use crate::manifest::Projection;
use crate::wire;

/// Delivered name of the compressed scene.
pub const COMPRESSED_SCENE_NAME: &str = "map.scn";
/// Readable name of the same scene.
pub const READABLE_SCENE_NAME: &str = "map.tscn";
/// Readable name of the conversion manifest.
pub const READABLE_MANIFEST_NAME: &str = "map.json";
/// Delivered subdirectory holding the symbols.
pub const SYMBOLS_DIRECTORY: &str = "symbols";
/// Directory holding artwork that every map drawing it shares.
pub const SHARED_DIRECTORY: &str = "shared";
/// Delivered name of the map catalog.
pub const CATALOG_PATH: &str = "maps/catalog.json";
/// Schema version of the delivered catalog.
pub const CATALOG_SCHEMA_VERSION: u32 = 1;
/// Resource path of the delivered scene runtime, relative to the namespace.
pub const RUNTIME_SCRIPT: &str = "scripts/map_scene_2d.gd";
/// Name of the generated scene root.
pub const ROOT_NAME: &str = "Map";
/// Name of the compositing node all authored layers live under.
pub const COMPOSITE_NAME: &str = "ColorComposite";
/// Name of the sprite leaf that draws one asset.
pub const SPRITE_NAME: &str = "Art";
/// Name prefix of the native polygon a split node draws one part with.
pub const FILL_NAME: &str = "Fill";
/// Name prefix of the sprite a split node draws one texture part with.
pub const DETAIL_NAME: &str = "Detail";

/// Why a map package could not be assembled.
#[derive(Debug, thiserror::Error)]
pub enum MapError {
    /// The delivered package could not be assembled.
    #[error("{0}")]
    Delivery(#[from] DeliveryError),
    /// The scene could not be exported through the engine.
    #[error("{0}")]
    Export(#[from] ExportError),
    /// A catalog entry does not describe a map.
    #[error("{0}")]
    Catalog(String),
    /// The engine did not import a texture the way the size chain accepted.
    #[error("{0}")]
    Import(String),
    /// A payload could not be serialized.
    #[error("{0}")]
    Json(#[from] serde_json::Error),
}

impl MapError {
    /// The process exit code this failure deserves.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Delivery(_) | Self::Catalog(_) | Self::Import(_) | Self::Json(_) => 1,
            Self::Export(error) => error.exit_code(),
        }
    }
}

/// Everything one converted map delivers.
pub struct MapArtifacts {
    /// Delivered files, with their delivery-relative paths.
    pub files: Vec<DeliveredFile>,
    /// Readable files published under the intermediate tree.
    pub intermediates: Vec<DeliveredFile>,
}

/// One map's staged scene export, before the engine built it.
struct PreparedScene {
    /// The job the engine builds.
    job: ExportJob,
    /// The assets the plan delivers, with their bytes and their job specs.
    assets: Vec<MaterializedAsset>,
    /// The directory the map's own assets live in, as a `res://` path.
    asset_dir: String,
}

/// Materializes every plan's assets, exports every scene and assembles the packages.
///
/// The whole corpus shares one host session: every rebuilt map's assets are
/// staged into one throwaway project, the engine imports it once and builds,
/// saves, reloads and inspects every scene in one script run. A map whose assets
/// cannot be produced fails on its own and is left out of the batch, and a map
/// whose scene the engine could not build fails with its own diagnosis while the
/// rest keep their results.
///
/// The results are aligned with `plans`; the outer error is the one failure no
/// plan owns, namely that the staging area could not be created.
pub fn convert_scenes(
    tools: &GodotTools,
    plans: &mut [&mut MapPlan],
    namespace: &str,
    staging_root: &Path,
) -> Result<Vec<Result<MapArtifacts, MapError>>, MapError> {
    let mut results: Vec<Option<Result<MapArtifacts, MapError>>> =
        (0..plans.len()).map(|_| None).collect();
    let staging = StagingDirectory::create(staging_root, "godot-corpus").map_err(|error| {
        MapError::Export(ExportError::Io {
            path: staging_root.display().to_string(),
            source: error,
        })
    })?;
    let project = staging.path().join("project");
    host::create_export_project(&project, namespace)?;
    let shared_dir = namespace_path(namespace, &["maps", SHARED_DIRECTORY])?;
    let mut prepared: Vec<(usize, PreparedScene)> = Vec::with_capacity(plans.len());
    for (index, plan) in plans.iter_mut().enumerate() {
        match prepare_scene(tools, &project, plan, namespace, &shared_dir) {
            Ok(scene) => prepared.push((index, scene)),
            Err(error) => results[index] = Some(Err(error)),
        }
    }
    if !prepared.is_empty() {
        let batch = ExportBatch {
            contract: crate::export::CONTRACT_VERSION,
            jobs: prepared
                .iter()
                .map(|(_, scene)| scene.job.clone())
                .collect(),
        };
        let reports = host::export_batch(tools, &project, &batch)?;
        for ((index, scene), report) in prepared.into_iter().zip(reports) {
            let outcome = report
                .map_err(MapError::Export)
                .and_then(|report| assemble_scene(&*plans[index], &scene, &report));
            results[index] = Some(outcome);
        }
    }
    Ok(results
        .into_iter()
        .map(|result| {
            result.unwrap_or_else(|| {
                Err(MapError::Catalog(String::from("the map was not converted")))
            })
        })
        .collect())
}

/// Materializes one plan's assets into the shared project and builds its job.
///
/// The bytes are produced here and written into the project the batch is
/// exported in, so a plan whose artwork cannot be produced is the plan's own
/// failure and never the batch's: it is left out of the batch and every other
/// plan still runs.
fn prepare_scene(
    tools: &GodotTools,
    project: &Path,
    plan: &mut MapPlan,
    namespace: &str,
    shared_dir: &str,
) -> Result<PreparedScene, MapError> {
    let resource_dir = namespace_path(namespace, &["maps", &plan.resource])?;
    let asset_dir = format!("{resource_dir}/{SYMBOLS_DIRECTORY}");
    let assets = materialize(plan, &asset_dir, shared_dir, tools)?;
    for asset in &assets {
        host::materialize_asset(tools, project, &asset.spec)?;
    }
    let job = build_job(plan, namespace, &resource_dir, &assets, project)?;
    Ok(PreparedScene {
        job,
        assets,
        asset_dir,
    })
}

/// Reads back what one prepared scene delivered and assembles its package.
///
/// The readable manifest is completed here as well: writing the rasterised
/// assets is the only stage that knows how large they became, and the manifest
/// records exactly what the delivery measured.
fn assemble_scene(
    plan: &MapPlan,
    scene: &PreparedScene,
    report: &crate::export::ExportReport,
) -> Result<MapArtifacts, MapError> {
    let job = &scene.job;
    let mut files = Vec::with_capacity(scene.assets.len() + 1);
    files.push(DeliveredFile {
        relative: format!("maps/{}/{COMPRESSED_SCENE_NAME}", plan.resource),
        bytes: read_produced(job, report, &job.scene_path)?,
    });
    for asset in &scene.assets {
        // A shared asset's path is corpus-relative: the same file is delivered
        // once and listed by every map that draws it.
        let relative = if asset.shared {
            format!(
                "maps/{SHARED_DIRECTORY}/{}.{}",
                asset.spec.key,
                asset.spec.format.extension()
            )
        } else {
            format!(
                "maps/{}/{SYMBOLS_DIRECTORY}/{}.{}",
                plan.resource,
                asset.spec.key,
                asset.spec.format.extension()
            )
        };
        files.push(DeliveredFile {
            relative: relative.clone(),
            bytes: asset.bytes.clone(),
        });
        // A texture the compression pass accepted is imported compressed by the
        // engine, and the sidecar it wrote is published beside the texture so a
        // downstream project imports it the same way. The sidecar is read back
        // from the export project — it is the engine's own output for these
        // bytes — and checked against the setting the pass accepted before it is
        // delivered.
        if let Some(settings) = asset.spec.compression {
            let import = host::read_import(&job.project_dir, &asset.spec.path)?;
            let declared = declared_compression(&String::from_utf8_lossy(&import));
            if declared != Some(settings.compress_mode) {
                return Err(MapError::Import(format!(
                    "the engine imported '{}' with compress/mode={declared:?} where the \
                     compression pass accepted {}",
                    asset.spec.path, settings.compress_mode
                )));
            }
            files.push(DeliveredFile {
                relative: format!("{relative}.import"),
                bytes: import,
            });
        }
    }

    let manifest = readable_manifest(plan, &scene.asset_dir);
    let readable = job.readable_scene_path.clone().ok_or_else(|| {
        MapError::Catalog("a map export always saves a readable scene".to_string())
    })?;
    let intermediates = vec![
        DeliveredFile {
            relative: READABLE_MANIFEST_NAME.to_string(),
            bytes: wire::stable_json(&manifest)?,
        },
        DeliveredFile {
            relative: READABLE_SCENE_NAME.to_string(),
            bytes: read_produced(job, report, &readable)?,
        },
    ];
    Ok(MapArtifacts {
        files,
        intermediates,
    })
}

/// One asset after it was materialized.
struct MaterializedAsset {
    /// The specification the job carries.
    spec: AssetSpec,
    /// The bytes the delivery publishes.
    bytes: Vec<u8>,
    /// Whether the corpus publishes this file once for every map drawing it.
    shared: bool,
}

/// Builds the job asset one plan asset is delivered as.
///
/// The view rect is the asset's own bounds and the raster scale the density it
/// was generated at, so a pass that rewrites either one moves the artwork with
/// it: the sprite that draws the asset takes its scale from the raster scale and
/// its position from the view rect's origin. A stored raster travels with the
/// specification, so the host materializes the very bytes the delivery
/// publishes.
pub fn asset_spec(asset: &crate::compile::map::MapAsset, path: &str) -> AssetSpec {
    AssetSpec {
        key: asset.key.clone(),
        path: path.to_string(),
        format: match asset.format {
            MapAssetFormat::Svg => AssetFormat::Svg,
            MapAssetFormat::Png => AssetFormat::Png,
            MapAssetFormat::Webp => AssetFormat::Webp,
        },
        svg: asset.svg.clone(),
        raster: asset.raster.as_deref().map(wire::base64_encode),
        bounds: [
            wire::round6(asset.bounds.x_min),
            wire::round6(asset.bounds.y_min),
            wire::round6(asset.bounds.width()),
            wire::round6(asset.bounds.height()),
        ],
        raster_scale: asset.raster_scale,
        coverage_color: asset.coverage_color,
        compression: asset.compression,
    }
}

/// Writes every asset of a plan and reports what was measured.
///
/// A baked asset is rasterised here because the engine's SVG importer does not
/// implement the filters, clip paths and blend modes those assets carry; a
/// scalable asset is the generated markup itself; and an asset a size pass
/// stored pixels for is those bytes, which are published exactly as they were
/// measured.
fn materialize(
    plan: &mut MapPlan,
    asset_dir: &str,
    shared_dir: &str,
    tools: &GodotTools,
) -> Result<Vec<MaterializedAsset>, MapError> {
    let mut assets = Vec::with_capacity(plan.assets.len());
    let mut rasteriser: Option<String> = None;
    let mut png_bytes = 0_u64;
    for asset in &plan.assets {
        let directory = if asset.shared { shared_dir } else { asset_dir };
        let path = format!("{directory}/{}.{}", asset.key, asset.format.extension());
        let spec = asset_spec(asset, &path);
        // A baked asset is rendered with `resvg` whichever stage resolved its
        // bytes: the delivery itself publishes the bytes the size pass chain stored.
        if asset.effect_kind.is_some() && asset.format.is_raster() {
            rasteriser = Some(String::from("resvg"));
        }
        let bytes = match &asset.raster {
            Some(raster) => {
                png_bytes += raster.len() as u64;
                raster.clone()
            }
            None => match spec.format {
                AssetFormat::Svg => spec.svg.clone().into_bytes(),
                AssetFormat::Png => {
                    let resvg = tools.resvg.as_deref().ok_or_else(|| {
                        MapError::Export(ExportError::ToolMissing {
                            tool: "resvg".to_string(),
                            hint: "baked map effects require it; install resvg and put it on PATH"
                                .to_string(),
                        })
                    })?;
                    rasteriser = Some("resvg".to_string());
                    let rendered = rasterise(resvg, &spec)?;
                    png_bytes += rendered.len() as u64;
                    rendered
                }
                AssetFormat::Webp => {
                    return Err(MapError::Export(ExportError::Asset {
                        key: asset.key.clone(),
                        detail: String::from("a WebP asset carries no stored pixels"),
                    }));
                }
            },
        };
        assets.push(MaterializedAsset {
            spec,
            bytes,
            shared: asset.shared,
        });
    }
    plan.diagnostics.rasterizer = rasteriser;
    plan.diagnostics.png_bytes = png_bytes;
    Ok(assets)
}

/// Rasterises one asset with the resolved rasteriser.
fn rasterise(resvg: &Path, spec: &AssetSpec) -> Result<Vec<u8>, MapError> {
    let directory = std::env::temp_dir().join(format!("forge-map-{}", spec.key));
    std::fs::create_dir_all(&directory).map_err(|error| {
        MapError::Export(ExportError::Io {
            path: directory.display().to_string(),
            source: error,
        })
    })?;
    let source = directory.join("asset.svg");
    let target = directory.join("asset.png");
    std::fs::write(&source, spec.svg.as_bytes()).map_err(|error| {
        MapError::Export(ExportError::Io {
            path: source.display().to_string(),
            source: error,
        })
    })?;
    let run = crate::export::run_supervised(
        resvg,
        &[
            source.clone().into_os_string(),
            target.clone().into_os_string(),
        ],
        std::time::Duration::from_secs(120),
    );
    let result = run.map_err(|error| {
        MapError::Export(ExportError::Asset {
            key: spec.key.clone(),
            detail: error.to_string(),
        })
    });
    let bytes = result.and_then(|run| {
        std::fs::read(&target).map_err(|error| {
            MapError::Export(ExportError::Asset {
                key: spec.key.clone(),
                detail: format!("{error} ({})", run.output.trim()),
            })
        })
    });
    let _ = std::fs::remove_dir_all(&directory);
    bytes
}

/// Builds the export job of one plan.
fn build_job(
    plan: &MapPlan,
    namespace: &str,
    resource_dir: &str,
    assets: &[MaterializedAsset],
    project_dir: &Path,
) -> Result<ExportJob, MapError> {
    let runtime_script = namespace_path(namespace, &[RUNTIME_SCRIPT])?;
    let scene_path = format!("{resource_dir}/{COMPRESSED_SCENE_NAME}");
    let readable_scene_path = Some(format!("{resource_dir}/{READABLE_SCENE_NAME}"));
    let node_list = build_nodes(plan, assets, &runtime_script)?;
    Ok(ExportJob {
        contract: crate::export::CONTRACT_VERSION,
        namespace: namespace.to_string(),
        project_dir: project_dir.to_path_buf(),
        scene_path,
        readable_scene_path,
        runtime_script,
        nodes: node_list,
        assets: assets.iter().map(|asset| asset.spec.clone()).collect(),
        diagnostics: plan.diagnostics.clone(),
    })
}

/// Builds the scene tree of one plan: the root, the composite, and the layers.
///
/// Every node of the plan becomes one scene node, and every node that draws an
/// asset gains one sprite leaf beneath it, exactly as the recorded scene shape
/// does. The returned list is ordered so a parent always precedes its children.
fn build_nodes(
    plan: &MapPlan,
    assets: &[MaterializedAsset],
    runtime_script: &str,
) -> Result<Vec<NodeSpec>, MapError> {
    let mut nodes: Vec<NodeSpec> = Vec::with_capacity(plan.nodes.len() + 2);
    let mut properties = IndexMap::new();
    properties.insert(
        "artwork_bounds".to_string(),
        Scalar::Rect(rect_values(plan.bounds)),
    );
    properties.insert(
        "clip_rect".to_string(),
        Scalar::Rect(rect_values(plan.clip_rect)),
    );
    let root = nodes.len();
    nodes.push(NodeSpec::Node2D {
        name: ROOT_NAME.to_string(),
        parent: None,
        transform: Transform::identity(),
        z: 0,
        script: Some(runtime_script.to_string()),
        properties,
    });
    let composite = nodes.len();
    nodes.push(NodeSpec::Node2D {
        name: COMPOSITE_NAME.to_string(),
        parent: Some(root),
        transform: Transform::identity(),
        z: 0,
        script: None,
        properties: IndexMap::new(),
    });

    let mut index_of: Vec<usize> = vec![0; plan.nodes.len()];
    for (index, node) in plan.nodes.iter().enumerate() {
        let parent = match node.parent {
            // A plan is ordered so a parent always precedes its children; a
            // forward reference would build a different tree than the plan
            // describes, so it is refused instead of guessed at.
            Some(parent) if parent < index => index_of[parent],
            Some(parent) => {
                return Err(MapError::Catalog(format!(
                    "plan node {} names parent {parent}, which is not an earlier node",
                    node.id
                )));
            }
            None => composite,
        };
        let own = nodes.len();
        index_of[index] = own;
        nodes.push(node_spec(node, Some(parent)));
        if !node.parts.is_empty() {
            for (position, part) in node.parts.iter().enumerate() {
                nodes.push(part_spec(node, own, position, part, assets)?);
            }
        } else if let Some(asset) = node.asset {
            let spec = &assets[asset].spec;
            nodes.push(sprite_spec(node, own, spec));
        }
    }
    Ok(nodes)
}

/// Builds the scene node that draws one part of a split node.
///
/// A polygon part becomes a native polygon in the node's own space, which is the
/// space the sprite that drew the whole asset used as well. A texture part
/// becomes a sprite drawn exactly like the sprite it replaced, so the parts
/// together put the artwork where the one texture did: every part is placed from
/// its own view rect and drawn at its own raster scale. A solid part becomes one
/// polygon node of several rectangles, each with its own per-vertex fill, and a
/// tile part becomes a sprite that draws the cell inside the guard border its
/// tile keeps.
fn part_spec(
    node: &PlanNode,
    parent: usize,
    position: usize,
    part: &PlanPart,
    assets: &[MaterializedAsset],
) -> Result<NodeSpec, MapError> {
    match part {
        PlanPart::Polygon { points, color } => Ok(NodeSpec::Polygon2D {
            name: format!("{FILL_NAME}{position}"),
            parent,
            points: points.clone(),
            color: *color,
            vertex_colors: Vec::new(),
            polygons: Vec::new(),
            transform: Transform::identity(),
            properties: native_properties(node),
        }),
        PlanPart::Solid { regions } => Ok(NodeSpec::Polygon2D {
            name: format!("{FILL_NAME}{position}"),
            parent,
            points: regions
                .iter()
                .flat_map(|region| region.points)
                .collect::<Vec<[f64; 2]>>(),
            // One node draws every rectangle, so the fill travels per vertex and
            // the node's own fill stays neutral: a color here would tint every
            // rectangle it does not belong to.
            color: [1.0, 1.0, 1.0, 1.0],
            vertex_colors: regions
                .iter()
                .flat_map(|region| std::iter::repeat_n(region.color, 4))
                .collect::<Vec<[f64; 4]>>(),
            polygons: (0..regions.len())
                .map(|index| {
                    let start = (index * 4) as i32;
                    vec![start, start + 1, start + 2, start + 3]
                })
                .collect::<Vec<Vec<i32>>>(),
            transform: Transform::identity(),
            properties: native_properties(node),
        }),
        PlanPart::Asset { asset } => {
            let spec = asset_of(node, *asset, assets)?;
            Ok(NodeSpec::Sprite2D {
                name: format!("{DETAIL_NAME}{position}"),
                parent,
                texture: spec.path.clone(),
                transform: sprite_transform(spec),
                color: Color(authored_color(node.color)),
                material: None,
                properties: sprite_properties(node, spec),
            })
        }
        PlanPart::Tile { asset, region } => {
            let spec = asset_of(node, *asset, assets)?;
            let mut properties = sprite_properties(node, spec);
            // The tile stores a guard border of the artwork around its own cell,
            // so the scene draws the cell: a sprite that drew the whole file
            // would draw that border over its neighbor and leave a seam.
            properties.insert("region_enabled".to_string(), Scalar::Bool(true));
            properties.insert(
                "region_rect".to_string(),
                Scalar::Rect([
                    f64::from(region[0]),
                    f64::from(region[1]),
                    f64::from(region[2]),
                    f64::from(region[3]),
                ]),
            );
            Ok(NodeSpec::Sprite2D {
                name: format!("{DETAIL_NAME}{position}"),
                parent,
                texture: spec.path.clone(),
                transform: sprite_transform(spec),
                color: Color(authored_color(node.color)),
                material: None,
                properties,
            })
        }
    }
}

/// Returns the asset one part draws, or the failure that names the reference.
fn asset_of<'a>(
    node: &PlanNode,
    asset: usize,
    assets: &'a [MaterializedAsset],
) -> Result<&'a AssetSpec, MapError> {
    assets
        .get(asset)
        .map(|materialized| &materialized.spec)
        .ok_or_else(|| {
            MapError::Catalog(format!(
                "plan node {} draws asset {asset}, which the plan does not hold",
                node.id
            ))
        })
}

/// Returns the metadata of one node's native geometry.
fn native_properties(node: &PlanNode) -> IndexMap<String, Scalar> {
    let mut properties = IndexMap::new();
    properties.insert(
        "metadata/entity".to_string(),
        Scalar::Text(node.entity.clone()),
    );
    properties.insert(
        "metadata/authored_color".to_string(),
        Scalar::NumberList(authored_color(node.color).to_vec()),
    );
    properties
}

/// Builds the scene node of one planned node.
fn node_spec(node: &PlanNode, parent: Option<usize>) -> NodeSpec {
    let mut properties = properties_of(node);
    if let Some(z) = node.z {
        properties.insert("z_index".to_string(), Scalar::Integer(i64::from(z)));
    }
    if node.y_sort {
        properties.insert("y_sort_enabled".to_string(), Scalar::Bool(true));
    }
    if !node.visible {
        properties.insert("visible".to_string(), Scalar::Bool(false));
    }
    if node.color_filter.is_some() {
        // A filtered group must not crop its own filter result.
        properties.insert("clear_margin".to_string(), Scalar::Number(0.0));
        properties.insert("fit_margin".to_string(), Scalar::Number(0.0));
    }
    let transform = transform_of(node);
    if node.color_filter.is_some() || node.entity_anchor.is_some() || is_layer(node) {
        NodeSpec::CanvasGroup {
            name: node.id.clone(),
            parent: parent.expect("a compositing node has a parent"),
            transform,
            properties,
        }
    } else {
        NodeSpec::Node2D {
            name: node.id.clone(),
            parent,
            transform,
            z: 0,
            script: None,
            properties,
        }
    }
}

/// Builds the sprite leaf that draws one planned asset.
fn sprite_spec(node: &PlanNode, parent: usize, spec: &AssetSpec) -> NodeSpec {
    NodeSpec::Sprite2D {
        name: SPRITE_NAME.to_string(),
        parent,
        texture: spec.path.clone(),
        transform: sprite_transform(spec),
        color: Color(authored_color(node.color)),
        material: None,
        properties: sprite_properties(node, spec),
    }
}

/// Returns the properties and metadata of one sprite that draws one asset.
///
/// The texture is drawn from its top-left corner, which is where the asset's own
/// origin sits; a centered sprite would shift the artwork by half its size. A
/// coverage plane adds the one color it is drawn in, because its pixels are
/// coverage: the delivered runtime reads that color back and multiplies its own
/// channel by it.
fn sprite_properties(node: &PlanNode, spec: &AssetSpec) -> IndexMap<String, Scalar> {
    let mut properties = IndexMap::new();
    properties.insert("centered".to_string(), Scalar::Bool(false));
    properties.insert(
        "metadata/entity".to_string(),
        Scalar::Text(node.entity.clone()),
    );
    properties.insert(
        "metadata/authored_color".to_string(),
        Scalar::NumberList(authored_color(node.color).to_vec()),
    );
    if let Some(color) = spec.coverage_color {
        properties.insert(
            "metadata/coverage_color".to_string(),
            Scalar::NumberList(color.to_vec()),
        );
    }
    properties
}

/// Returns the transform the sprite that draws one asset carries.
///
/// The rule is what makes a rewritten asset land where the one it replaced did:
/// the sprite draws the texture's own pixels at `1 / raster_scale`, and it starts
/// at the asset's view rect origin. A texture whose density was reduced declares
/// fewer pixels for the same view rect, so its smaller raster scale draws it just
/// as large; a cropped texture declares a view rect that starts where its
/// artwork starts, so its position moves with the crop. Both are expressed in the
/// asset alone, which is why a pass never has to touch a node.
pub fn sprite_transform(spec: &AssetSpec) -> Transform {
    let scale = 1.0 / spec.raster_scale;
    Transform([scale, 0.0, 0.0, scale, spec.bounds[0], spec.bounds[1]])
}

/// Returns the metadata of one planned node, by engine property name.
fn properties_of(node: &PlanNode) -> IndexMap<String, Scalar> {
    let mut properties = IndexMap::new();
    properties.insert(
        "metadata/label".to_string(),
        Scalar::Text(node.label.clone()),
    );
    if !node.source_path.is_empty() {
        properties.insert(
            "metadata/source_path".to_string(),
            Scalar::Text(node.source_path.clone()),
        );
    }
    if let Some(anchor) = &node.entity_anchor {
        properties.insert(
            "metadata/entity_anchor".to_string(),
            Scalar::Text(anchor.clone()),
        );
    }
    if let Some(variant) = node.frame_variant {
        properties.insert(
            "metadata/frame_variant".to_string(),
            Scalar::Integer(variant as i64),
        );
    }
    if let Some(timeline) = &node.timeline {
        let mut data = BTreeMap::new();
        data.insert(
            "sequence".to_string(),
            Scalar::IntegerList(
                timeline
                    .sequence
                    .iter()
                    .map(|index| *index as i64)
                    .collect(),
            ),
        );
        data.insert("fps".to_string(), Scalar::Number(timeline.fps));
        data.insert(
            "instance_key".to_string(),
            Scalar::Text(timeline.instance_key.clone()),
        );
        properties.insert("metadata/timeline".to_string(), Scalar::Map(data));
    }
    if let Some(filter) = node.color_filter {
        properties.insert(
            "metadata/color_filter".to_string(),
            Scalar::NumberList(filter.iter().map(|value| f64::from(*value)).collect()),
        );
    }
    if let Some(color) = node.filter_color {
        properties.insert(
            "metadata/filter_color".to_string(),
            Scalar::NumberList(color_values(Some(color))),
        );
    }
    if let Some(entity) = &node.filter_entity {
        properties.insert(
            "metadata/filter_entity".to_string(),
            Scalar::Text(entity.clone()),
        );
    }
    properties
}

/// Whether one planned node is an authored layer root.
fn is_layer(node: &PlanNode) -> bool {
    node.parent.is_none()
}

/// Returns a planned node's local transform.
fn transform_of(node: &PlanNode) -> Transform {
    Transform([
        wire::round6(node.matrix.a),
        wire::round6(node.matrix.b),
        wire::round6(node.matrix.c),
        wire::round6(node.matrix.d),
        wire::round6(node.matrix.tx),
        wire::round6(node.matrix.ty),
    ])
}

/// Returns a rectangle as the four delivered numbers.
fn rect_values(rect: framewright::core::geometry::Rect) -> [f64; 4] {
    [
        wire::round6(rect.x_min),
        wire::round6(rect.y_min),
        wire::round6(rect.width()),
        wire::round6(rect.height()),
    ]
}

/// Returns an authored color transform in the runtime's eight-number form.
fn authored_color(color: Option<framewright::core::color::ColorTransform>) -> [f64; 8] {
    let Some(color) = color else {
        return [1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    };
    [
        wire::round6(color.multiply[0]),
        wire::round6(color.multiply[1]),
        wire::round6(color.multiply[2]),
        wire::round6(color.multiply[3]),
        wire::round_decimal(f64::from(color.offset[0]) / 255.0),
        wire::round_decimal(f64::from(color.offset[1]) / 255.0),
        wire::round_decimal(f64::from(color.offset[2]) / 255.0),
        wire::round_decimal(f64::from(color.offset[3]) / 255.0),
    ]
}

/// Returns the delivered list form of an authored color transform.
fn color_values(color: Option<framewright::core::color::ColorTransform>) -> Vec<f64> {
    authored_color(color).to_vec()
}

/// Reads one file the engine reported and verified.
fn read_produced(
    job: &ExportJob,
    report: &crate::export::ExportReport,
    resource_path: &str,
) -> Result<Vec<u8>, MapError> {
    let relative = resource_path.strip_prefix("res://").ok_or_else(|| {
        MapError::Export(ExportError::Report(format!(
            "the scene path {resource_path} is not a resource path"
        )))
    })?;
    if !report.files.iter().any(|file| file.path == relative) {
        return Err(MapError::Export(ExportError::Report(format!(
            "{relative} is missing from the export report"
        ))));
    }
    std::fs::read(job.project_dir.join(relative)).map_err(|error| {
        MapError::Export(ExportError::Io {
            path: relative.to_string(),
            source: error,
        })
    })
}

/// Returns the texture compression one `.import` sidecar declares.
///
/// The sidecar is the engine's own output, so the value is read out of the
/// `[params]` entry the importer wrote rather than assumed from the seed the
/// export applied.
fn declared_compression(text: &str) -> Option<u8> {
    text.lines().find_map(|line| {
        line.trim()
            .strip_prefix("compress/mode=")
            .and_then(|value| value.trim().parse().ok())
    })
}

/// Renders the delivered map catalog, merging the previously delivered one.
///
/// A map that failed keeps its previous entry, a restricted build keeps every
/// entry it did not consider, and the delivered order is the manifest's own
/// index order followed by the map id, so a catalog never depends on the order
/// a build happened to convert in.
pub fn render_catalog(
    namespace: &str,
    rows: &[CatalogRow],
    previous: Option<&[u8]>,
    keep: Option<&BTreeSet<String>>,
) -> Result<Vec<u8>, DeliveryError> {
    let mut entries: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(previous) = previous
        && let Ok(text) = std::str::from_utf8(previous)
        && let Ok(Value::Object(document)) = serde_json::from_str::<Value>(text)
        && let Some(Value::Array(previous_entries)) = document.get("entries")
    {
        for entry in previous_entries {
            let Some(id) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            if keeps_previous_entry(id, rows, keep) {
                entries.insert(id.to_string(), entry.clone());
            }
        }
    }

    for row in rows {
        if row.failed {
            continue;
        }
        let Projection::Map {
            id,
            name,
            index,
            need_lev,
        } = &row.entry.projection
        else {
            return Err(DeliveryError::Catalog(format!(
                "resource {} is not a map",
                row.entry.resource_id
            )));
        };
        let mut entry = Map::new();
        entry.insert("id".to_string(), Value::from(id.clone()));
        entry.insert("name".to_string(), Value::from(name.clone()));
        entry.insert("index".to_string(), Value::from(*index));
        entry.insert(
            "scene".to_string(),
            Value::from(namespace_path(
                namespace,
                &["maps", &row.entry.resource_id, COMPRESSED_SCENE_NAME],
            )?),
        );
        // Consumers filter on this documented value; `ok` and `reused` are both
        // successful conversions.
        entry.insert("status".to_string(), Value::from("success"));
        if let Some(need_lev) = need_lev {
            entry.insert("need_lev".to_string(), Value::from(*need_lev));
        }
        if let Some(clip) = row
            .diagnostics
            .as_ref()
            .and_then(|diagnostics| diagnostics.get("clip_rect"))
            .filter(|clip| clip.is_array())
        {
            entry.insert("clip_rect".to_string(), clip.clone());
        }
        entries.insert(id.clone(), Value::Object(entry));
    }

    let mut sorted: Vec<Value> = entries.into_values().collect();
    sorted.sort_by(|left, right| {
        let order = |entry: &Value| {
            (
                entry.get("index").and_then(Value::as_i64).unwrap_or(0),
                entry
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            )
        };
        order(left).cmp(&order(right))
    });
    let mut document = Map::new();
    document.insert("version".to_string(), Value::from(CATALOG_SCHEMA_VERSION));
    document.insert("entries".to_string(), Value::Array(sorted));
    Ok(wire::compact_json(&Value::Object(document))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ResourceEntry;

    /// Returns one map row, with the clip rectangle its diagnostics carry.
    fn row(id: &str, index: i64, failed: bool) -> CatalogRow {
        CatalogRow {
            entry: ResourceEntry {
                resource_id: id.to_string(),
                keys: vec![id.to_string()],
                projection: Projection::Map {
                    id: id.to_string(),
                    name: format!("map {id}"),
                    index,
                    need_lev: None,
                },
            },
            failed,
            diagnostics: Some(serde_json::json!({"clip_rect": [0.0, 0.0, 10.0, 20.0]})),
        }
    }

    /// Reads a rendered catalog back.
    fn rendered(
        rows: &[CatalogRow],
        previous: Option<&[u8]>,
        keep: Option<&BTreeSet<String>>,
    ) -> Value {
        let bytes =
            render_catalog("res://framewright", rows, previous, keep).expect("the catalog renders");
        serde_json::from_slice(&bytes).expect("the catalog is JSON")
    }

    #[test]
    fn a_catalog_entry_carries_the_scene_the_clip_rectangle_and_the_order() {
        let first = row("m2", 20, false);
        let second = row("m1", 10, false);
        let catalog = rendered(&[first, second], None, None);
        assert_eq!(
            catalog["version"],
            serde_json::json!(CATALOG_SCHEMA_VERSION)
        );
        let entries = catalog["entries"].as_array().expect("entries are an array");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["id"], serde_json::json!("m1"));
        assert_eq!(entries[1]["id"], serde_json::json!("m2"));
        assert_eq!(
            entries[0]["scene"],
            serde_json::json!("res://framewright/maps/m1/map.scn")
        );
        assert_eq!(entries[0]["status"], serde_json::json!("success"));
        assert_eq!(
            entries[0]["clip_rect"],
            serde_json::json!([0.0, 0.0, 10.0, 20.0])
        );
        assert_eq!(entries[0]["name"], serde_json::json!("map m1"));
    }

    #[test]
    fn a_failed_map_keeps_the_entry_while_its_delivered_files_stay_in_place() {
        let previous = rendered(&[row("m1", 10, false)], None, None);
        let bytes = serde_json::to_vec(&previous).expect("the catalog encodes");
        // The build names the resources whose previously delivered files stay
        // in place, which is exactly the set whose entry has to survive.
        let keep: BTreeSet<String> = BTreeSet::from(["m1".to_string()]);
        let catalog = rendered(&[row("m1", 10, true)], Some(&bytes), Some(&keep));
        assert_eq!(
            catalog["entries"].as_array().expect("entries").len(),
            1,
            "a failed resource keeps its previous entry"
        );
        // A resource that failed with nothing left behind contributes nothing.
        let dropped = rendered(&[row("m1", 10, true)], Some(&bytes), Some(&BTreeSet::new()));
        assert_eq!(dropped["entries"].as_array().expect("entries").len(), 0);
    }

    #[test]
    fn a_restricted_build_keeps_every_entry_it_did_not_consider() {
        let previous = rendered(&[row("m1", 10, false), row("m2", 20, false)], None, None);
        let bytes = serde_json::to_vec(&previous).expect("the catalog encodes");
        let mut replacement = row("m3", 30, false);
        replacement.diagnostics = None;
        let catalog = rendered(&[replacement], Some(&bytes), None);
        let entries = catalog["entries"].as_array().expect("entries");
        assert_eq!(entries.len(), 3);
        let ids: Vec<&str> = entries
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .collect();
        assert_eq!(ids, ["m1", "m2", "m3"]);
        let third = entries
            .iter()
            .find(|entry| entry["id"] == "m3")
            .expect("m3");
        assert!(
            third.get("clip_rect").is_none(),
            "diagnostics that carry no clip rectangle add none"
        );
    }

    #[test]
    fn a_row_that_is_not_a_map_is_refused() {
        let row = CatalogRow {
            entry: ResourceEntry {
                resource_id: "bsel".to_string(),
                keys: vec!["bsel".to_string()],
                projection: Projection::Monster {
                    resource: "bsel".to_string(),
                    keys: vec!["bsel".to_string()],
                },
            },
            failed: false,
            diagnostics: None,
        };
        assert!(render_catalog("res://framewright", &[row], None, None).is_err());
    }
}
