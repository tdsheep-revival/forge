//! Compiling one resource: load, evaluate, deduplicate, pack.
//!
//! The library does the source work; this module decides what the result means
//! for a delivery. Symbols are deduplicated by a content digest of their body
//! and bounds, packed into pages, and the sampled timelines are resolved onto
//! that library so the plan never carries an index the delivery would have to
//! reinterpret.

use std::collections::{BTreeMap, HashMap};

use framewright::core::geometry::{FrameRate, Matrix};
use framewright::core::ids::CharacterId;
use framewright::source::{Compression, Definition, Document};
use framewright::timeline::{self, Animation, Bake, Export, Symbol};
use sha2::{Digest, Sha256};

use super::{
    AnimationEntry, AnimationReport, Checks, ConversionReport, DEATH_POLICY, Diagnostics,
    DirectionEntry, DirectionReport, DisplayList, MonsterPlan, NESTED_MOVIECLIP_TIMING,
    NESTED_TIMELINE_TIMING, OutputReport, PlacedDrawing, PlanStep, SourceBytes, SourceMetadata,
    SymbolEntry, SymbolReport, WALK_LOOP_POLICY, WALK_LOOP_WRAP_INTERPOLATION, override_names,
};
use crate::atlas::{AtlasAsset, RASTER_SCALE, pack};
use crate::delivery::names::{ANIMATION_ARCHIVE_NAME, RUNTIME_SCHEMA_VERSION};
use crate::manifest::ResourceEntry;
use crate::wire;

/// Why one resource could not be compiled.
#[derive(Debug, thiserror::Error)]
pub enum CompileError {
    /// The source could not be decoded, or reaches a feature the converter
    /// cannot represent; the library's message names the character, timeline,
    /// frame and feature.
    #[error("{0}")]
    Source(#[from] framewright::source::Error),
    /// The export the resource names does not exist in the source.
    #[error("{0}")]
    Export(String),
    /// A frame-rate override names a character the source does not have.
    #[error("{0}")]
    Override(String),
    /// The symbol library cannot be packed within the physical page limit.
    #[error("{0}")]
    Pack(#[from] crate::atlas::PackError),
}

/// Compiles one resource from the bytes of its SWF.
///
/// `file` only names the input in the diagnostics; nothing here reads a path.
pub fn compile_resource(
    entry: &ResourceEntry,
    file: &str,
    bytes: &[u8],
    overrides: &BTreeMap<CharacterId, FrameRate>,
) -> Result<MonsterPlan, CompileError> {
    let document = Document::load(bytes)?;
    let (export, root) = select_export(&document, Some(&entry.resource_id))?;
    validate_overrides(&document, overrides)?;
    let animation = timeline::compile(
        &document,
        &Export {
            root,
            sprite_fps: overrides.clone(),
        },
    )?;
    build(
        entry, file, bytes, &document, export, root, overrides, animation,
    )
}

/// Selects the export to compile, following the recorded policy.
///
/// A requested name must exist, because a caller that names a resource means
/// that resource. Without one, a single export is used as it stands, otherwise
/// the alphabetically first; a source without any export falls back to its
/// highest-numbered sprite.
pub fn select_export(
    document: &Document,
    requested: Option<&str>,
) -> Result<(String, CharacterId), CompileError> {
    if let Some(requested) = requested {
        return match document.exports.get(requested) {
            Some(character) => Ok((requested.to_string(), *character)),
            None => Err(CompileError::Export(format!(
                "no exported SWF symbol named '{requested}'; exports: {:?}",
                document.exports.keys().collect::<Vec<_>>()
            ))),
        };
    }
    if document.exports.len() == 1 {
        let (name, character) = document.exports.first().expect("one export");
        return Ok((name.clone(), *character));
    }
    if let Some((name, character)) = document
        .exports
        .iter()
        .min_by(|left, right| left.0.cmp(right.0))
    {
        return Ok((name.clone(), *character));
    }
    let sprites = document
        .timelines
        .keys()
        .copied()
        .filter(|character| *character != CharacterId::ROOT)
        .filter(|character| matches!(document.definition(*character), Some(Definition::Sprite(_))));
    let character = sprites.max().ok_or_else(|| {
        CompileError::Export("the source does not contain a sprite export".to_string())
    })?;
    Ok((format!("character_{character}"), character))
}

/// Rejects a frame-rate override the source cannot honor.
fn validate_overrides(
    document: &Document,
    overrides: &BTreeMap<CharacterId, FrameRate>,
) -> Result<(), CompileError> {
    for (character, rate) in overrides {
        if !matches!(document.definition(*character), Some(Definition::Sprite(_))) {
            return Err(CompileError::Override(format!(
                "nested sprite rate references unknown character {character}"
            )));
        }
        if rate.numerator == 0 {
            return Err(CompileError::Override(format!(
                "nested sprite {character} has invalid frame rate {}",
                rate.as_f64()
            )));
        }
    }
    Ok(())
}

/// Turns a compiled animation into a delivery plan.
#[allow(clippy::too_many_arguments)]
fn build(
    entry: &ResourceEntry,
    file: &str,
    bytes: &[u8],
    document: &Document,
    export: String,
    root_character: CharacterId,
    overrides: &BTreeMap<CharacterId, FrameRate>,
    animation: Animation,
) -> Result<MonsterPlan, CompileError> {
    let Animation {
        fps,
        root,
        directions: raw_directions,
        actions: raw_actions,
        symbols: library,
        bounds,
        bounds_without_root_scale,
    } = animation;

    // A character symbol is the source's own artwork; every other symbol is a
    // bake the delivered schema cannot place. The report splits the library on
    // the structured kind rather than a key convention.
    let referenced_static_characters = library
        .iter()
        .filter(|symbol| symbol.kind == Bake::Character)
        .count();
    let localized_baked_groups = library.len() - referenced_static_characters;
    let (assets, symbols, plan_of_library) = library_assets(library);
    let mut assets = assets;
    let pages = pack::pack_assets(&mut assets)?;
    let symbols = symbols
        .into_iter()
        .map(|mut symbol| {
            let asset = &assets[symbol.asset];
            symbol.page = asset.page;
            symbol.region = [
                asset.x * RASTER_SCALE,
                asset.y * RASTER_SCALE,
                asset.width * RASTER_SCALE,
                asset.height * RASTER_SCALE,
            ];
            symbol
        })
        .collect::<Vec<_>>();

    let animations = raw_actions
        .into_iter()
        .map(|action| AnimationEntry {
            action: action.name,
            looping: action.looping,
            frame_rate: action.frame_rate,
            // The authored span and the presented span differ exactly when the
            // span ended in Animate's generated terminal control frame.
            source_frames: action.range.len(),
            presentable_frames: action.presentable.len(),
            terminal_control_omitted: action.terminal_control_omitted,
            steps: action
                .steps
                .into_iter()
                .map(|step| PlanStep {
                    frame: step.frame,
                    placements: step
                        .placements
                        .into_iter()
                        .map(|placement| PlacedDrawing {
                            symbol: plan_of_library[placement.symbol],
                            matrix: placement.matrix,
                            color: placement.color,
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect::<Vec<_>>();
    let directions = raw_directions
        .into_iter()
        .map(|direction| DirectionEntry {
            name: direction.name,
            matrix: direction.matrix,
            actions: direction.actions,
        })
        .collect::<Vec<_>>();

    let report = ConversionReport {
        source: SourceMetadata {
            file: file.to_string(),
            export: export.clone(),
            character_id: root_character.get(),
            swf_version: document.header.version,
            compression: compression_name(document.header.compression).to_string(),
            frame_count: document.header.frame_count,
            fps: document.header.frame_rate.as_f64(),
            stage: wire::rect_json(document.header.stage),
            nested_timeline_timing: NESTED_TIMELINE_TIMING.to_string(),
            nested_sprite_frame_rates: override_names(overrides),
        },
        display_list: DisplayList {
            root_wrapper_matrix: wire::matrix_json(root.authored),
            root_wrapper_unit_scale_matrix: wire::matrix_json(root.unit_scale),
            root_wrapper_scale: scale_components(root.authored),
            root_wrapper_has_non_unit_scale: has_non_unit_scale(root.authored),
            directions: direction_reports(&directions),
            animations: animation_reports(&animations),
        },
        symbols: SymbolReport {
            referenced_static_characters,
            localized_baked_groups,
            deduplicated_static_symbols: assets.len(),
            atlas_pages: pages.len(),
            atlas_raster_scale: RASTER_SCALE,
            atlas_logical_pixels: pages
                .iter()
                .map(crate::atlas::AtlasPage::logical_pixels)
                .sum(),
            atlas_pixels: pages
                .iter()
                .map(crate::atlas::AtlasPage::raster_pixels)
                .sum(),
        },
        checks: Checks {
            full_character_frame_images: 0,
            source_frame_rate_preserved: document.header.frame_rate.as_f64(),
            drawing_changes_stepped: true,
            pure_keyframe_poses_stepped_at_runtime: true,
            nested_movieclip_timing: NESTED_MOVIECLIP_TIMING.to_string(),
            walk_loop_policy: WALK_LOOP_POLICY.to_string(),
            walk_loop_wrap_interpolation: WALK_LOOP_WRAP_INTERPOLATION.to_string(),
            death_policy: DEATH_POLICY.to_string(),
            left_and_right_share_direction_sprite: mirrored_sides_share_clip(&directions),
            terminal_walk_control_frames_omitted: animations
                .iter()
                .filter(|entry| entry.terminal_control_omitted)
                .count() as u32,
        },
        output: OutputReport {
            animation: ANIMATION_ARCHIVE_NAME.to_string(),
            runtime_schema_version: RUNTIME_SCHEMA_VERSION,
            animation_uncompressed_bytes: 0,
            animation_compressed_bytes: 0,
        },
        source_bytes: SourceBytes {
            file: bytes.len() as u64,
        },
    };

    let diagnostics = Diagnostics {
        export,
        fps: document.header.frame_rate.as_f64(),
        atlas_pages: pages.len(),
        deduplicated_static_symbols: assets.len(),
        animation_bytes: 0,
        embedded_atlas_pages: 0,
        catalog_keys: entry.keys.clone(),
    };

    Ok(MonsterPlan {
        resource: entry.resource_id.clone(),
        keys: entry.keys.clone(),
        fps,
        root,
        assets,
        atlas_pages: pages,
        symbols,
        directions,
        animations,
        content_bounds: bounds,
        content_bounds_without_root_scale: bounds_without_root_scale,
        diagnostics,
        report,
    })
}

/// Deduplicates the library's symbols into assets, keeping the key order.
///
/// Equal bodies with equal bounds are one region, so the library can reference
/// the same artwork from several symbols without the atlas repeating it. The
/// returned map resolves a library symbol index onto the plan's symbol list.
#[allow(clippy::type_complexity)]
fn library_assets(library: Vec<Symbol>) -> (Vec<AtlasAsset>, Vec<SymbolEntry>, Vec<usize>) {
    let mut ordered: Vec<(usize, Symbol)> = library.into_iter().enumerate().collect();
    ordered.sort_by(|(_, left), (_, right)| left.key.cmp(&right.key));

    let mut assets: Vec<AtlasAsset> = Vec::new();
    let mut by_digest: HashMap<String, usize> = HashMap::new();
    let mut symbols: Vec<SymbolEntry> = Vec::with_capacity(ordered.len());
    let mut plan_of_library: Vec<usize> = vec![0; ordered.len()];
    for (index, symbol) in ordered {
        let digest = digest(&symbol);
        let bounds = symbol.bounds;
        let key = symbol.key;
        let body = symbol.body;
        let asset = match by_digest.get(&digest) {
            Some(asset) => *asset,
            None => {
                let asset = assets.len();
                assets.push(AtlasAsset::new(key.clone(), digest.clone(), body, bounds));
                by_digest.insert(digest.clone(), asset);
                asset
            }
        };
        plan_of_library[index] = symbols.len();
        symbols.push(SymbolEntry {
            key,
            digest,
            asset,
            page: 0,
            region: [0; 4],
            origin: [wire::round6(bounds.x_min), wire::round6(bounds.y_min)],
        });
    }
    (assets, symbols, plan_of_library)
}

/// Content digest of one symbol body and its bounds.
fn digest(symbol: &Symbol) -> String {
    let bounds = symbol.bounds;
    let signature = format!(
        "{}|{},{},{},{}",
        symbol.body,
        fmt5(bounds.x_min),
        fmt5(bounds.y_min),
        fmt5(bounds.x_max),
        fmt5(bounds.y_max)
    );
    let mut hasher = Sha256::new();
    hasher.update(signature.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Formats a bound the way the digest signature expects.
///
/// The digest covers the numbers the delivery writes, so the bound is reduced to
/// its shortest round-tripping decimal before it is formatted.
fn fmt5(value: f32) -> String {
    let decimal: f64 = value.to_string().parse().unwrap_or(f64::from(value));
    let value = if decimal.abs() < 1e-7 { 0.0 } else { decimal };
    let text = format!("{value:.5}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// The scale components of a transform, with Y carrying any reflection.
fn scale_components(matrix: Matrix) -> [f64; 2] {
    let scale_x = f64::from(matrix.a.hypot(matrix.b));
    if scale_x < 1e-7 {
        return [0.0, f64::from(matrix.c.hypot(matrix.d))];
    }
    let determinant = f64::from(matrix.a * matrix.d - matrix.b * matrix.c);
    [scale_x, determinant / scale_x]
}

/// Whether a transform carries a scale other than one.
fn has_non_unit_scale(matrix: Matrix) -> bool {
    let [scale_x, scale_y] = scale_components(matrix);
    (scale_x - 1.0).abs() > 0.001 || (scale_y.abs() - 1.0).abs() > 0.001
}

/// Whether the mirrored sides play the same directional clip.
fn mirrored_sides_share_clip(directions: &[DirectionEntry]) -> bool {
    let find = |name: &str| {
        directions
            .iter()
            .find(|direction| direction.name == name)
            .map(|direction| &direction.actions)
    };
    match (find("left"), find("right")) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Builds the readable report of each direction.
fn direction_reports(directions: &[DirectionEntry]) -> BTreeMap<String, DirectionReport> {
    directions
        .iter()
        .map(|direction| {
            (
                direction.name.clone(),
                DirectionReport {
                    matrix: wire::matrix_json(direction.matrix),
                    actions: direction
                        .actions
                        .iter()
                        .map(|(name, index)| (name.clone(), MonsterPlan::animation_key(*index)))
                        .collect(),
                },
            )
        })
        .collect()
}

/// Builds the readable report of each action timeline.
fn animation_reports(animations: &[AnimationEntry]) -> BTreeMap<String, AnimationReport> {
    animations
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            (
                MonsterPlan::animation_key(index),
                AnimationReport::of(entry),
            )
        })
        .collect()
}

/// Returns the report name of a compression mode.
fn compression_name(compression: Compression) -> &'static str {
    match compression {
        Compression::None => "none",
        Compression::Zlib => "zlib",
    }
}
