//! Schema-4 runtime packaging of a compiled resource.
//!
//! The delivered payload is the whole runtime contract: everything the Godot
//! side needs to draw one monster, with every repeated transform, color
//! transform and symbol region stored once. Symbols are referenced by their
//! index into the region table, matrices are per animation, and colors are
//! shared across all of them, so a resource's cost grows with its distinct
//! artwork rather than with its frame count.
//!
//! The atlas pages live inside the archive and are referenced as
//! `zip://<member>`, which is what makes a deployment one self-contained file
//! per resource.

use std::collections::HashMap;

use framewright::core::color::ColorTransform;
use framewright::core::geometry::Matrix;
use serde_json::{Map, Value};

use super::names::{
    ANIMATION_ARCHIVE_NAME, ANIMATION_MEMBER_NAME, ARCHIVE_PATH_PREFIX, RUNTIME_SCHEMA_VERSION,
    atlas_name,
};
use super::{DeliveryError, zip_bytes};
use crate::atlas::{RASTER_SCALE, svg};
use crate::compile::MonsterPlan;
use crate::wire;

/// One built animation archive.
pub struct AnimationArchive {
    /// The archive's bytes, with its atlas pages inside it.
    pub bytes: Vec<u8>,
    /// Uncompressed bytes of the JSON payload.
    pub payload_bytes: u64,
    /// Compressed bytes of the archive before the pages are folded in.
    ///
    /// This is the size the recorded diagnostics report, and it deliberately
    /// excludes the pages: it measures the conversion, not the deployment.
    pub animation_bytes: u64,
    /// How many atlas pages the archive carries.
    pub pages: usize,
}

/// Builds the delivered archive of one resource.
pub fn build_archive(plan: &MonsterPlan) -> Result<AnimationArchive, DeliveryError> {
    let payload = wire::compact_json(&runtime_data(plan))?;
    let animation_bytes =
        zip_bytes(ANIMATION_ARCHIVE_NAME, &[(ANIMATION_MEMBER_NAME, &payload)])?.len() as u64;

    let mut pages: Vec<(String, String)> = plan
        .atlas_pages
        .iter()
        .map(|page| {
            let body = svg::render_page(page, &plan.assets);
            (atlas_name(page.index), svg::share_svg_paths(&body))
        })
        .collect();
    pages.sort_by(|left, right| left.0.cmp(&right.0));

    let mut members: Vec<(&str, &[u8])> = Vec::with_capacity(pages.len() + 1);
    members.push((ANIMATION_MEMBER_NAME, &payload));
    for (name, body) in &pages {
        members.push((name.as_str(), body.as_bytes()));
    }
    Ok(AnimationArchive {
        bytes: zip_bytes(ANIMATION_ARCHIVE_NAME, &members)?,
        payload_bytes: payload.len() as u64,
        animation_bytes,
        pages: pages.len(),
    })
}

/// The schema-4 runtime payload of one resource.
pub fn runtime_data(plan: &MonsterPlan) -> Value {
    let mut symbol_specs: Vec<Value> = Vec::new();
    let mut symbol_indices: HashMap<[u64; 7], usize> = HashMap::new();
    let mut logical_symbols: Vec<usize> = Vec::with_capacity(plan.symbols.len());
    for symbol in &plan.symbols {
        let key = [
            symbol.page as u64,
            u64::from(symbol.region[0]),
            u64::from(symbol.region[1]),
            u64::from(symbol.region[2]),
            u64::from(symbol.region[3]),
            symbol.origin[0].to_bits(),
            symbol.origin[1].to_bits(),
        ];
        let index = *symbol_indices.entry(key).or_insert_with(|| {
            let index = symbol_specs.len();
            symbol_specs.push(Value::Array(vec![
                Value::from(symbol.page),
                Value::from(symbol.region[0]),
                Value::from(symbol.region[1]),
                Value::from(symbol.region[2]),
                Value::from(symbol.region[3]),
                wire::number(symbol.origin[0]),
                wire::number(symbol.origin[1]),
            ]));
            index
        });
        logical_symbols.push(index);
    }

    let mut color_specs: Vec<Value> = Vec::new();
    let mut color_indices: HashMap<[u64; 8], usize> = HashMap::new();
    let mut animations: Vec<Value> = Vec::new();
    let mut maximum_visible_slots = 0;
    for entry in &plan.animations {
        let mut matrix_specs: Vec<Value> = Vec::new();
        let mut matrix_indices: HashMap<[u64; 6], usize> = HashMap::new();
        let mut frames: Vec<Value> = Vec::new();
        for step in &entry.steps {
            let mut frame: Vec<Value> = Vec::new();
            for drawing in &step.placements {
                let matrix_index = *matrix_indices
                    .entry(matrix_key(drawing.matrix))
                    .or_insert_with(|| {
                        let index = matrix_specs.len();
                        matrix_specs.push(wire::matrix_json(drawing.matrix));
                        index
                    });
                let mut item = vec![
                    Value::from(logical_symbols[drawing.symbol]),
                    Value::from(matrix_index),
                ];
                if let Some(color) = drawing.color {
                    let index = *color_indices.entry(color_key(color)).or_insert_with(|| {
                        let index = color_specs.len();
                        color_specs.push(color_json(color));
                        index
                    });
                    item.push(Value::from(index));
                }
                frame.push(Value::Array(item));
            }
            maximum_visible_slots = maximum_visible_slots.max(frame.len());
            frames.push(Value::Array(frame));
        }
        animations.push(Value::Array(vec![
            Value::Bool(entry.looping),
            Value::Array(matrix_specs),
            Value::Array(frames),
        ]));
    }

    let atlas_pages: Vec<Value> = plan
        .atlas_pages
        .iter()
        .map(|page| {
            Value::Array(vec![
                Value::from(format!("{ARCHIVE_PATH_PREFIX}{}", atlas_name(page.index))),
                Value::from(page.width * RASTER_SCALE),
                Value::from(page.height * RASTER_SCALE),
                Value::from(RASTER_SCALE),
            ])
        })
        .collect();

    let directions: Vec<Value> = plan
        .directions
        .iter()
        .map(|direction| {
            Value::Array(vec![
                Value::from(direction.name.clone()),
                wire::matrix_json(direction.matrix),
                Value::Array(
                    direction
                        .actions
                        .iter()
                        .map(|(name, index)| {
                            Value::Array(vec![Value::from(name.clone()), Value::from(*index)])
                        })
                        .collect(),
                ),
            ])
        })
        .collect();

    let mut data = Map::new();
    data.insert(
        "schema_version".to_string(),
        Value::from(RUNTIME_SCHEMA_VERSION),
    );
    data.insert("fps".to_string(), wire::number(plan.fps.as_f64()));
    data.insert("atlas_pages".to_string(), Value::Array(atlas_pages));
    data.insert("symbols".to_string(), Value::Array(symbol_specs));
    data.insert("colors".to_string(), Value::Array(color_specs));
    data.insert(
        "root_transform".to_string(),
        Value::Array(vec![
            wire::matrix_json(plan.root.authored),
            wire::matrix_json(plan.root.unit_scale),
        ]),
    );
    data.insert("directions".to_string(), Value::Array(directions));
    data.insert("animations".to_string(), Value::Array(animations));
    data.insert(
        "max_visible_slots".to_string(),
        Value::from(maximum_visible_slots),
    );
    data.insert(
        "content_bounds".to_string(),
        wire::rect_json(plan.content_bounds),
    );
    data.insert(
        "content_bounds_without_root_scale".to_string(),
        wire::rect_json(plan.content_bounds_without_root_scale),
    );
    Value::Object(data)
}

/// The readable animation data of one resource.
///
/// This is the plan's own shape, not a schema: the delivered payload is
/// `animation.json`, and this file exists so a reader can see which symbol key
/// each region came from and how a frame count was sampled. The authored
/// directional clip id is not part of the library's public model, so each action
/// carries an index-derived key and its action name.
pub fn debug_data(plan: &MonsterPlan, resource_dir: &str) -> Result<Vec<u8>, DeliveryError> {
    let atlas_pages: Vec<Value> = plan
        .atlas_pages
        .iter()
        .map(|page| {
            let mut entry = Map::new();
            entry.insert(
                "path".to_string(),
                Value::from(format!("{resource_dir}/{}", atlas_name(page.index))),
            );
            entry.insert("width".to_string(), Value::from(page.width * RASTER_SCALE));
            entry.insert(
                "height".to_string(),
                Value::from(page.height * RASTER_SCALE),
            );
            entry.insert("raster_scale".to_string(), Value::from(RASTER_SCALE));
            Value::Object(entry)
        })
        .collect();

    let mut symbols = Map::new();
    for symbol in &plan.symbols {
        let mut entry = Map::new();
        entry.insert("page".to_string(), Value::from(symbol.page));
        entry.insert(
            "region".to_string(),
            Value::Array(
                symbol
                    .region
                    .into_iter()
                    .map(Value::from)
                    .collect::<Vec<_>>(),
            ),
        );
        entry.insert(
            "origin".to_string(),
            Value::Array(vec![
                wire::number(symbol.origin[0]),
                wire::number(symbol.origin[1]),
            ]),
        );
        entry.insert(
            "hash".to_string(),
            Value::from(symbol.digest.chars().take(12).collect::<String>()),
        );
        symbols.insert(symbol.key.clone(), Value::Object(entry));
    }

    let mut directions = Map::new();
    for direction in &plan.directions {
        let mut entry = Map::new();
        entry.insert("matrix".to_string(), wire::matrix_json(direction.matrix));
        entry.insert(
            "actions".to_string(),
            Value::Object(
                direction
                    .actions
                    .iter()
                    .map(|(name, index)| {
                        (
                            name.clone(),
                            Value::from(MonsterPlan::animation_key(*index)),
                        )
                    })
                    .collect(),
            ),
        );
        directions.insert(direction.name.clone(), Value::Object(entry));
    }

    let mut animations = Map::new();
    for (index, entry) in plan.animations.iter().enumerate() {
        let mut frames: Vec<Value> = Vec::with_capacity(entry.steps.len());
        for step in &entry.steps {
            frames.push(Value::Array(
                step.placements
                    .iter()
                    .map(|drawing| {
                        let mut item = Map::new();
                        item.insert(
                            "symbol".to_string(),
                            Value::from(plan.symbols[drawing.symbol].key.clone()),
                        );
                        item.insert("matrix".to_string(), wire::matrix_json(drawing.matrix));
                        if let Some(color) = drawing.color {
                            item.insert("color".to_string(), color_json(color));
                        }
                        Value::Object(item)
                    })
                    .collect(),
            ));
        }
        let mut report = Map::new();
        report.insert("action".to_string(), Value::from(entry.action.clone()));
        report.insert("looping".to_string(), Value::Bool(entry.looping));
        report.insert(
            "frame_rate".to_string(),
            wire::number(entry.frame_rate.as_f64()),
        );
        report.insert(
            "source_frames".to_string(),
            Value::from(entry.source_frames),
        );
        report.insert(
            "presentable_frames".to_string(),
            Value::from(entry.presentable_frames),
        );
        report.insert(
            "terminal_control_omitted".to_string(),
            Value::Bool(entry.terminal_control_omitted),
        );
        report.insert("sampled_frames".to_string(), Value::from(entry.steps.len()));
        report.insert("duration".to_string(), wire::number(duration(entry)));
        report.insert("frames".to_string(), Value::Array(frames));
        animations.insert(MonsterPlan::animation_key(index), Value::Object(report));
    }

    let mut data = Map::new();
    data.insert("resource".to_string(), Value::from(plan.resource.clone()));
    data.insert("fps".to_string(), wire::number(plan.fps.as_f64()));
    data.insert("atlas_pages".to_string(), Value::Array(atlas_pages));
    data.insert("symbols".to_string(), Value::Object(symbols));
    data.insert("directions".to_string(), Value::Object(directions));
    data.insert("animations".to_string(), Value::Object(animations));
    data.insert(
        "content_bounds".to_string(),
        wire::rect_json(plan.content_bounds),
    );
    data.insert(
        "content_bounds_without_root_scale".to_string(),
        wire::rect_json(plan.content_bounds_without_root_scale),
    );
    Ok(wire::stable_json(&Value::Object(data))?)
}

/// How long one action's presented span lasts, in seconds.
fn duration(entry: &crate::compile::AnimationEntry) -> f64 {
    let rate = entry.frame_rate.as_f64();
    if rate > 0.0 {
        wire::round_decimal(f64::from(entry.presentable_frames) / rate)
    } else {
        0.0
    }
}

/// The deduplication key of one symbol region.
fn matrix_key(matrix: Matrix) -> [u64; 6] {
    [
        wire::round6(matrix.a).to_bits(),
        wire::round6(matrix.b).to_bits(),
        wire::round6(matrix.c).to_bits(),
        wire::round6(matrix.d).to_bits(),
        wire::round6(matrix.tx).to_bits(),
        wire::round6(matrix.ty).to_bits(),
    ]
}

/// The deduplication key of one color transform.
fn color_key(color: ColorTransform) -> [u64; 8] {
    let mut values = [0.0f32; 8];
    values[..4].copy_from_slice(&color.multiply);
    for index in 0..4 {
        values[4 + index] = color.offset[index] / 255.0;
    }
    values.map(|value| wire::round6(value).to_bits())
}

/// The delivered form of one color transform.
fn color_json(color: ColorTransform) -> Value {
    let mut values = [0.0f32; 8];
    values[..4].copy_from_slice(&color.multiply);
    for index in 0..4 {
        values[4 + index] = color.offset[index] / 255.0;
    }
    wire::numbers(values)
}
