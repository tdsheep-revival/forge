//! `03-tiles`: draw a large backdrop as the regions it really occupies.
//!
//! The refinement chain follows the size chain, and it is where a pass that
//! replaces artwork with *structure* belongs. A backdrop texture is a canvas
//! that holds a wall, a roof, a road or a sky band: most of it is empty or one
//! flat color, and the scene pays for every texel of it. This pass cuts the
//! texture into the recorded tile sizes, keeps the cells that really draw
//! something, shares the cells that are equal, and draws the cells that are one
//! flat color as native rectangles. What is left is a handful of small textures
//! and a few polygons instead of one large canvas.
//!
//! # What the recorded rule offers
//!
//! Only the `bg` and `mg` layers, like every other reducing pass; no color
//! filter, no authored timeline and no coverage plane, because all three describe
//! artwork whose texels are not what this pass would cut; and at least
//! [`MINIMUM_TILE_AREA`] texels, because below that a texture is small enough
//! that its tiles cost more draw calls than the texels they save.
//!
//! An asset another pass split into parts is left alone as well: the node that
//! draws it draws its ordered parts, so replacing one of them would have to
//! rebuild a list this pass does not own.
//!
//! # What a tiling is
//!
//! Every recorded size in [`TILE_SIZES`] is tried. The texture is cut into cells
//! of that size, clipped at its edges, and every cell is classified from the
//! engine's own pixels, with [`TILE_PADDING`] texels of its neighbors kept as a
//! guard border:
//!
//! - a cell whose tile covers nothing draws no part at all,
//! - a cell whose tile is one color becomes a rectangle of that color, drawn as
//!   native solid geometry,
//! - every other cell becomes a tile of its own, shared with any cell whose
//!   pixels are equal.
//!
//! The recorded rule accepts a size when the cells stay within the profile's
//! region budget and the distinct tiles cover less than [`MAXIMUM_TILED_SHARE`]
//! of the texture, and it prefers the cheapest accepted size — fewest texels
//! first, fewest parts second. Nothing is applied before the gate below passes,
//! so a tiling that is not worth it leaves the plan exactly as it was.
//!
//! # Guard borders and placement
//!
//! Each tile is stored with a [`TILE_PADDING`] texel border of the artwork around
//! its own cell, and the scene draws only the cell inside it. A magnified edge
//! therefore samples the texels that bordered it in the source instead of empty
//! space, which is the difference between a tiled backdrop and one with a visible
//! grid of seams. The placement is expressed entirely through each tile asset's
//! own view rect and raster scale, exactly like `05-crop`: the sprite that draws a
//! region lands it where the texture it replaced drew it, at the density the
//! source had.
//!
//! # What decides
//!
//! The tiles are staged and measured through the build's barrier like every other
//! candidate. A tiling is applied only when the engine imported each tile at the
//! size the pass cut and when the regions and rectangles reassemble into an image
//! that passes the recorded gates against the texture they replace. That
//! comparison is what keeps a tiling from being a guess: the guard borders, the
//! regions and the solid fills are measured, not assumed.

use std::collections::{BTreeMap, BTreeSet};

use framewright::core::geometry::Rect;
use image::imageops::crop_imm;
use image::{Rgba, RgbaImage};

use super::crop::padded;
use super::measure::{ImageError, MeasuredAsset};
use super::palette::encode_png;
use super::pipeline::{AssetFacts, BarrierEntry, Change, Outcome, State, Step, remap_definitions};
use super::{
    MAXIMUM_TILED_SHARE, MINIMUM_TILE_AREA, OptimizeError, REDUCED_LAYERS, TILE_PADDING, TILE_SIZES,
};
use crate::compile::map::{MapAsset, MapAssetFormat, PlanPart, SolidRegion, digest_bytes};

/// Replaces every large backdrop texture with the regions it occupies.
pub(super) fn tile<'s>(state: &mut State<'s>) -> Result<Step<'s>, OptimizeError> {
    let mut candidates: Vec<Candidate> = Vec::new();
    // A tile whose pixels equal a tile an earlier candidate cut is shared with
    // it rather than stored again, and the recorded rule counts it that way when
    // it measures what a tiling costs.
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let split = split_assets(state);
    for index in 0..state.plan.assets.len() {
        let path = state.path_of(&state.plan.assets[index]);
        let Some(facts) = state.facts_of(&path).cloned() else {
            continue;
        };
        if !eligible(state, index, &facts) || split.contains(&index) {
            continue;
        }
        if let Some(candidate) = candidate(state, index, &path, &seen)? {
            seen.extend(candidate.identities.iter().cloned());
            candidates.push(candidate);
        }
    }
    if candidates.is_empty() {
        return Ok(Step::Done(Outcome::default()));
    }
    let (entries, slots) = entries(state, &candidates);
    Ok(state.barrier(
        entries,
        Box::new(move |state, measured| {
            let measured = distribute(&candidates, slots, measured);
            let mut outcome = Outcome::default();
            let mut accepted: Vec<(Candidate, Vec<MeasuredAsset>)> = Vec::new();
            for (candidate, measured) in candidates.into_iter().zip(measured) {
                let (error, patches) = match reassemble(state, &candidate, &measured)? {
                    Measured::Refused(reason) => {
                        outcome.rejected += 1;
                        state.changes.push(Change::Refused {
                            asset: candidate.path_before,
                            reason,
                        });
                        continue;
                    }
                    Measured::Reassembled { error, patches } => (error, patches),
                };
                if !super::resolution::passes(&error, patches.as_ref(), &state.options.gates) {
                    outcome.rejected += 1;
                    state.changes.push(Change::TilesRejected {
                        asset: candidate.path_before,
                        regions: candidate.tiles.len() as u64,
                        solids: candidate.solids.len() as u64,
                        error,
                        patches,
                    });
                    continue;
                }
                // Every tile was read to reassemble the candidate, so the
                // barrier answered all of them.
                let Some(measurements) = measured.into_iter().collect::<Option<Vec<_>>>() else {
                    continue;
                };
                outcome.accepted += 1;
                outcome.changed_assets += 1;
                let previous_bytes = stored_bytes(&state.plan.assets[candidate.index]);
                state.changes.push(Change::Tiled {
                    asset: candidate.path_before.clone(),
                    regions: candidate.tiles.len() as u64,
                    shared: candidate.shared,
                    solids: candidate.solids.len() as u64,
                    tiled_pixels: candidate.tiled_pixels,
                    error,
                    patches,
                    bytes: candidate.bytes,
                    previous_bytes,
                });
                accepted.push((candidate, measurements));
            }
            if !accepted.is_empty() {
                apply(state, &accepted);
            }
            Ok(outcome)
        }),
    ))
}

/// Whether one asset is one the recorded rule may tile.
fn eligible(state: &State<'_>, index: usize, facts: &AssetFacts) -> bool {
    let asset = &state.plan.assets[index];
    if asset.coverage_color.is_some()
        || facts.layers.is_empty()
        || facts.animated
        || facts.filtered
        || !facts
            .layers
            .iter()
            .all(|layer| REDUCED_LAYERS.contains(&layer.as_str()))
    {
        return false;
    }
    match state.measurement_of(&state.path_of(asset)) {
        Some(measured) => {
            u64::from(measured.width) * u64::from(measured.height) >= MINIMUM_TILE_AREA
        }
        None => false,
    }
}

/// Returns the assets some node draws as one of its ordered parts.
///
/// A node a size pass split draws its parts, so a tiling that replaced one of
/// them would have to rebuild the list it belongs to; those assets are left
/// alone instead.
fn split_assets(state: &State<'_>) -> BTreeSet<usize> {
    let mut split = BTreeSet::new();
    for node in &state.plan.nodes {
        for part in &node.parts {
            match part {
                PlanPart::Asset { asset } | PlanPart::Tile { asset, .. } => {
                    split.insert(*asset);
                }
                PlanPart::Polygon { .. } | PlanPart::Solid { .. } => {}
            }
        }
    }
    split
}

/// Builds one tiling, or returns nothing when none of the recorded sizes is
/// worth applying.
fn candidate(
    state: &State<'_>,
    index: usize,
    path: &str,
    seen: &BTreeSet<String>,
) -> Result<Option<Candidate>, OptimizeError> {
    let asset = &state.plan.assets[index];
    let Some(measured) = state.measurement_of(path) else {
        return Ok(None);
    };
    let size = (measured.width, measured.height);
    let pixels = state.pixels_of(measured)?;
    let Some(choice) = tiling(&pixels, state.options.tile_limit, seen) else {
        return Ok(None);
    };
    let mut solids: Vec<Solid> = Vec::new();
    let mut tiles: Vec<TileCell> = Vec::new();
    let mut assets: Vec<MapAsset> = Vec::new();
    let mut by_key: BTreeMap<String, usize> = BTreeMap::new();
    let mut identities: Vec<String> = Vec::new();
    let mut shared = 0_u64;
    let mut bytes = 0_u64;
    for cell in &choice.cells {
        let (cell, box_px, pixels) = match cell {
            Cell::Solid { cell, color } => {
                solids.push(Solid {
                    cell: *cell,
                    points: plan_points(asset, *cell),
                    color: *color,
                });
                continue;
            }
            Cell::Region {
                cell,
                box_px,
                pixels,
                ..
            } => (cell, box_px, pixels),
        };
        let png = encode_png(pixels, &asset.key)?;
        let key = digest_bytes(&png);
        let slot = match by_key.get(&key) {
            Some(slot) => {
                shared += 1;
                *slot
            }
            None => {
                let slot = assets.len();
                by_key.insert(key.clone(), slot);
                bytes += u64::try_from(png.len()).unwrap_or(u64::MAX);
                assets.push(MapAsset {
                    shared: false,
                    key,
                    // A tile was never drawn from markup: it is a region of a
                    // texture another pass published.
                    svg: String::new(),
                    geometry: None,
                    raster: Some(png),
                    bounds: plan_rect(asset, *cell),
                    raster_scale: asset.raster_scale,
                    format: MapAssetFormat::Png,
                    effect_kind: None,
                    coverage_color: None,
                    compression: None,
                });
                slot
            }
        };
        let identity = digest_bytes(pixels.as_raw());
        if !identities.contains(&identity) {
            if seen.contains(&identity) {
                shared += 1;
            }
            identities.push(identity);
        }
        tiles.push(TileCell {
            cell: *cell,
            box_px: *box_px,
            asset: slot,
        });
    }
    Ok(Some(Candidate {
        index,
        path_before: path.to_string(),
        key: asset.key.clone(),
        size,
        solids,
        tiles,
        assets,
        identities,
        tiled_pixels: choice.tiled_pixels,
        shared,
        bytes,
    }))
}

/// Returns the tiling the recorded rule chooses for one texture.
///
/// Every recorded size is tried and the cheapest accepted one wins, where
/// cheapness is the area of the distinct tiles first and the number of parts
/// second — the recorded preference, which spends as few texels as possible and
/// breaks a tie with the fewer draw calls. A size is accepted when its parts stay
/// within `limit` and its distinct tiles cover less than
/// [`MAXIMUM_TILED_SHARE`] of the texture. `shared` holds the tiles earlier
/// candidates already cut, which cost nothing again.
///
/// The rule is pure: it reads the pixels the engine imported and returns what
/// the scene should draw, so what a tiling is can be read off directly instead
/// of only through a whole build.
pub fn tiling(pixels: &RgbaImage, limit: i64, shared: &BTreeSet<String>) -> Option<Tiling> {
    let size = pixels.dimensions();
    let total = u64::from(size.0) * u64::from(size.1);
    let mut best: Option<Tiling> = None;
    for tile_size in TILE_SIZES {
        let mut choice = Tiling {
            size: tile_size,
            cells: Vec::new(),
            tiled_pixels: 0,
            parts: 0,
            regions: 0,
        };
        let mut local: BTreeSet<String> = BTreeSet::new();
        let mut y = 0;
        while y < size.1 {
            let mut x = 0;
            while x < size.0 {
                let cell = [x, y, tile_size.min(size.0 - x), tile_size.min(size.1 - y)];
                x += tile_size;
                let box_px = padded(cell, size, TILE_PADDING);
                if box_px[2] == 0 || box_px[3] == 0 {
                    continue;
                }
                let tile = crop_imm(pixels, box_px[0], box_px[1], box_px[2], box_px[3]).to_image();
                if !tile.pixels().any(|pixel| pixel.0[3] > 0) {
                    continue;
                }
                choice.parts += 1;
                if let Some(color) = solid(&tile) {
                    choice.cells.push(Cell::Solid { cell, color });
                    continue;
                }
                let identity = digest_bytes(tile.as_raw());
                let distinct = !shared.contains(&identity) && local.insert(identity.clone());
                if distinct {
                    choice.tiled_pixels += u64::from(box_px[2]) * u64::from(box_px[3]);
                }
                choice.regions += 1;
                choice.cells.push(Cell::Region {
                    cell,
                    box_px,
                    region: [cell[0] - box_px[0], cell[1] - box_px[1], cell[2], cell[3]],
                    pixels: tile,
                });
            }
            y += tile_size;
        }
        if i64::try_from(choice.parts).unwrap_or(i64::MAX) > limit {
            continue;
        }
        if choice.tiled_pixels as f64 >= total as f64 * MAXIMUM_TILED_SHARE {
            continue;
        }
        let better = match &best {
            None => true,
            Some(current) => {
                (choice.tiled_pixels, choice.parts) < (current.tiled_pixels, current.parts)
            }
        };
        if better {
            best = Some(choice);
        }
    }
    best
}

/// One tiling of one texture, as the recorded rule chose it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tiling {
    /// The cell size the rule chose, in texels.
    pub size: u32,
    /// The cells that draw something, in cell order.
    pub cells: Vec<Cell>,
    /// How many texels the distinct tiles hold.
    pub tiled_pixels: u64,
    /// How many drawing parts the tiling produces.
    pub parts: usize,
    /// How many of the cells keep their own texture.
    pub regions: usize,
}

/// One cell of a tiling.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    /// A cell every texel of which carries the same color.
    Solid {
        /// The cell's rect in the texture's own pixels, as `[x, y, width, height]`.
        cell: [u32; 4],
        /// The fill color, straight RGBA in `0..=1`.
        color: [f64; 4],
    },
    /// A cell that keeps its own texture, guard border included.
    Region {
        /// The cell's rect in the texture's own pixels, as `[x, y, width, height]`.
        cell: [u32; 4],
        /// The tile's own rect in those pixels, guard border included.
        box_px: [u32; 4],
        /// The part of the tile the scene draws, in the tile's own pixels.
        region: [u32; 4],
        /// The tile's pixels, guard border included.
        pixels: RgbaImage,
    },
}

impl Cell {
    /// Returns the cell's rect in the texture's own pixels.
    pub fn cell(&self) -> [u32; 4] {
        match self {
            Self::Solid { cell, .. } | Self::Region { cell, .. } => *cell,
        }
    }
}

/// Returns the one color a tile is made of, when every texel of it is that color.
///
/// The guard border is part of the comparison, so a cell whose own texels are
/// equal becomes a rectangle only when the artwork around it is equal too: an
/// edge that would keep a neighbor's color would not survive being drawn as a
/// rectangle.
fn solid(tile: &RgbaImage) -> Option<[f64; 4]> {
    let first = *tile.pixels().next()?;
    if !tile.pixels().all(|pixel| *pixel == first) {
        return None;
    }
    Some([
        f64::from(first.0[0]) / 255.0,
        f64::from(first.0[1]) / 255.0,
        f64::from(first.0[2]) / 255.0,
        f64::from(first.0[3]) / 255.0,
    ])
}

/// Returns one cell's rectangle in the plan's own space.
///
/// A texture pixel is `1 / raster_scale` plan units, and the asset's view rect
/// origin is where its own first texel is drawn, so a cell of the texture lands
/// exactly where the sprite that drew the whole texture drew it.
fn plan_rect(asset: &MapAsset, cell: [u32; 4]) -> Rect {
    let scale = asset.raster_scale;
    let x_min = f64::from(asset.bounds.x_min) + f64::from(cell[0]) / scale;
    let y_min = f64::from(asset.bounds.y_min) + f64::from(cell[1]) / scale;
    Rect::new(
        x_min as f32,
        y_min as f32,
        (x_min + f64::from(cell[2]) / scale) as f32,
        (y_min + f64::from(cell[3]) / scale) as f32,
    )
}

/// Returns one cell's corners in the plan's own space, in winding order.
fn plan_points(asset: &MapAsset, cell: [u32; 4]) -> [[f64; 2]; 4] {
    let rect = plan_rect(asset, cell);
    let (x_min, y_min) = (f64::from(rect.x_min), f64::from(rect.y_min));
    let (x_max, y_max) = (f64::from(rect.x_max), f64::from(rect.y_max));
    [
        [x_min, y_min],
        [x_max, y_min],
        [x_max, y_max],
        [x_min, y_max],
    ]
}

/// Returns the bytes the delivery publishes for one asset today.
fn stored_bytes(asset: &MapAsset) -> u64 {
    match &asset.raster {
        Some(raster) => u64::try_from(raster.len()).unwrap_or(u64::MAX),
        None => u64::try_from(asset.svg.len()).unwrap_or(u64::MAX),
    }
}

/// Returns the tiles one barrier measures, with their slots.
///
/// Every candidate's distinct tiles are measured once; the slots record which
/// measurement belongs to which candidate's tile, so the barrier's answers can be
/// distributed back without a second look at the engine.
fn entries(state: &State<'_>, candidates: &[Candidate]) -> (Vec<BarrierEntry>, Vec<Slot>) {
    let mut entries: Vec<BarrierEntry> = Vec::new();
    let mut slots: Vec<Slot> = Vec::new();
    for (position, candidate) in candidates.iter().enumerate() {
        for asset in 0..candidate.assets.len() {
            entries.push(BarrierEntry::of(state, &candidate.assets[asset]));
            slots.push(Slot {
                candidate: position,
                asset,
            });
        }
    }
    (entries, slots)
}

/// Distributes one barrier's answers over the tiles they belong to.
fn distribute(
    candidates: &[Candidate],
    slots: Vec<Slot>,
    measured: Vec<MeasuredAsset>,
) -> Vec<Vec<Option<MeasuredAsset>>> {
    let mut result: Vec<Vec<Option<MeasuredAsset>>> = candidates
        .iter()
        .map(|candidate| (0..candidate.assets.len()).map(|_| None).collect())
        .collect();
    for (slot, measurement) in slots.into_iter().zip(measured) {
        result[slot.candidate][slot.asset] = Some(measurement);
    }
    result
}

/// What one candidate's measurements say about it.
enum Measured {
    /// The tiles reassemble into the texture the candidate replaces.
    Reassembled {
        /// The measurement that accepted the candidate.
        error: ImageError,
        /// The worst magnified detail patch, when patches were sampled.
        patches: Option<ImageError>,
    },
    /// The candidate could not be reassembled, and why.
    Refused(String),
}

/// Assembles one candidate's tiles and compares them with the texture they
/// replace.
///
/// The assembly is what the delivered scene draws, one region at a time and one
/// rectangle at a time, so the comparison measures the tiling itself rather than
/// the arithmetic that produced it. A tile the engine imported at another size
/// than the one that was cut cannot be placed at all, and is refused.
fn reassemble(
    state: &State<'_>,
    candidate: &Candidate,
    measured: &[Option<MeasuredAsset>],
) -> Result<Measured, OptimizeError> {
    let (width, height) = candidate.size;
    let mut canvas = RgbaImage::new(width, height);
    for cell in &candidate.tiles {
        let asset = &candidate.assets[cell.asset];
        let Some(measurement) = measured.get(cell.asset).and_then(Option::as_ref) else {
            return Ok(Measured::Refused(format!(
                "the barrier measured no tile for the region `{}`",
                asset.key
            )));
        };
        let declared = (cell.box_px[2], cell.box_px[3]);
        if (measurement.width, measurement.height) != declared {
            return Ok(Measured::Refused(format!(
                "the engine imported the tile `{}` as {}x{} instead of {}x{}",
                asset.key, measurement.width, measurement.height, declared.0, declared.1
            )));
        }
        let pixels = state.pixels_of(measurement)?;
        let region = cell.region();
        if region[2] == 0 || region[3] == 0 {
            continue;
        }
        let part = crop_imm(&pixels, region[0], region[1], region[2], region[3]).to_image();
        blit(&mut canvas, &part, cell.cell[0], cell.cell[1]);
    }
    for solid in &candidate.solids {
        fill(&mut canvas, solid.cell, solid.color);
    }
    let reference = state.reference(&candidate.path_before)?;
    let error = reference.compare(&canvas, None)?;
    let scale = state.plan.assets[candidate.index].raster_scale;
    let zoom = match state.facts_of(&candidate.path_before) {
        Some(facts) if scale > 0.0 => facts.max_scale * state.options.max_zoom / scale,
        _ => 0.0,
    };
    let patches = reference.patches(zoom);
    let patches = match patches.is_empty() {
        true => None,
        false => Some(patches.compare(&canvas)?),
    };
    Ok(Measured::Reassembled { error, patches })
}

/// Copies one image into another at an offset.
///
/// Straight alpha is copied verbatim: the tiles were cut from one texture, so
/// every texel of the assembly is the texel the texture held there.
fn blit(canvas: &mut RgbaImage, part: &RgbaImage, x: u32, y: u32) {
    let (width, height) = canvas.dimensions();
    for (px, py, pixel) in part.enumerate_pixels() {
        let (target_x, target_y) = (x + px, y + py);
        if target_x >= width || target_y >= height {
            continue;
        }
        canvas.put_pixel(target_x, target_y, *pixel);
    }
}

/// Fills one rectangle of a canvas with one color.
fn fill(canvas: &mut RgbaImage, cell: [u32; 4], color: [f64; 4]) {
    let pixel = Rgba(color.map(|channel| (channel * 255.0).round().clamp(0.0, 255.0) as u8));
    let (width, height) = canvas.dimensions();
    for y in cell[1]..(cell[1] + cell[3]).min(height) {
        for x in cell[0]..(cell[0] + cell[2]).min(width) {
            canvas.put_pixel(x, y, pixel);
        }
    }
}

/// Applies every accepted tiling to the plan.
///
/// The plan is rebuilt once, so the renumbering a removal causes happens in one
/// place: the assets the tilings replaced leave the list, the tiles they deliver
/// join it, and every reference — the nodes that drew a replaced asset, the parts
/// those nodes now draw, and the definitions that named the asset — is rewritten
/// from the same mapping. A tile two candidates cut is stored once and shared.
fn apply(state: &mut State<'_>, accepted: &[(Candidate, Vec<MeasuredAsset>)]) {
    let replaced: BTreeSet<usize> = accepted
        .iter()
        .map(|(candidate, _)| candidate.index)
        .collect();
    let mut assets: Vec<MapAsset> = Vec::new();
    let mut slot: Vec<Option<usize>> = vec![None; state.plan.assets.len()];
    for (old, asset) in state.plan.assets.iter().enumerate() {
        if replaced.contains(&old) {
            continue;
        }
        slot[old] = Some(assets.len());
        assets.push(asset.clone());
    }
    let mut by_key: BTreeMap<String, usize> = assets
        .iter()
        .enumerate()
        .map(|(index, asset)| (asset.key.clone(), index))
        .collect();
    let mut delivered: Vec<Vec<usize>> = Vec::with_capacity(accepted.len());
    let mut measured: Vec<MeasuredAsset> = Vec::new();
    for (candidate, tiles) in accepted {
        let mut slots = Vec::with_capacity(candidate.tiles.len());
        for cell in &candidate.tiles {
            let asset = &candidate.assets[cell.asset];
            let index = match by_key.get(&asset.key) {
                Some(index) => *index,
                None => {
                    let index = assets.len();
                    by_key.insert(asset.key.clone(), index);
                    assets.push(asset.clone());
                    let mut measurement = tiles[cell.asset].clone();
                    measurement.path = state.path_of(asset);
                    measured.push(measurement);
                    index
                }
            };
            slots.push(index);
        }
        delivered.push(slots);
    }
    let mut definitions: BTreeMap<String, Option<String>> = BTreeMap::new();
    for (position, (candidate, _)) in accepted.iter().enumerate() {
        definitions.insert(
            candidate.key.clone(),
            candidate.first_tile(&delivered[position], &assets),
        );
    }
    state.plan.assets = assets;
    for node in &mut state.plan.nodes {
        let Some(old) = node.asset else {
            continue;
        };
        let Some(position) = accepted
            .iter()
            .position(|(candidate, _)| candidate.index == old)
        else {
            node.asset = slot[old];
            continue;
        };
        let (candidate, _) = &accepted[position];
        node.parts = candidate.parts(&delivered[position]);
        node.asset = None;
    }
    remap_definitions(state.plan, &definitions);
    for measurement in measured {
        state.store(measurement);
    }
    state.retain_plan_assets();
    state.refresh_facts();
}

/// One tiling the recorded rule accepted, before it is measured.
struct Candidate {
    /// Index of the plan asset the tiling replaces.
    index: usize,
    /// The asset's path before the tiling.
    path_before: String,
    /// The key of the asset the tiling replaces.
    key: String,
    /// The texture's size in pixels.
    size: (u32, u32),
    /// The rectangles the node draws as native geometry, in cell order.
    solids: Vec<Solid>,
    /// The tile cells the node draws, in cell order.
    tiles: Vec<TileCell>,
    /// The tile assets the cells draw, in registration order.
    assets: Vec<MapAsset>,
    /// The identities of the tiles this candidate cut, so a later candidate
    /// measures its own cost against the ones that are already stored.
    identities: Vec<String>,
    /// How many texels the distinct tiles hold.
    tiled_pixels: u64,
    /// How many of the cells reuse a tile another cell already stores.
    shared: u64,
    /// The stored bytes all the tiles take.
    bytes: u64,
}

impl Candidate {
    /// Returns the parts the node draws once the tiling is applied.
    ///
    /// The rectangles come first and the tiles follow them, which is the order
    /// the recorded chain writes them in: a rectangle and a tile never overlap,
    /// so what the order decides is only which node carries which fill.
    fn parts(&self, delivered: &[usize]) -> Vec<PlanPart> {
        let mut parts = Vec::new();
        if !self.solids.is_empty() {
            parts.push(PlanPart::Solid {
                regions: self
                    .solids
                    .iter()
                    .map(|solid| SolidRegion {
                        points: solid.points,
                        color: solid.color,
                    })
                    .collect(),
            });
        }
        for (cell, asset) in self.tiles.iter().zip(delivered) {
            parts.push(PlanPart::Tile {
                asset: *asset,
                region: cell.region(),
            });
        }
        parts
    }

    /// Returns the key of the first tile, in paint order.
    fn first_tile(&self, delivered: &[usize], assets: &[MapAsset]) -> Option<String> {
        self.tiles
            .iter()
            .zip(delivered)
            .find_map(|(_, index)| assets.get(*index).map(|asset| asset.key.clone()))
    }
}

/// One rectangle a tiling draws as native solid geometry.
struct Solid {
    /// The cell's rect in the texture's own pixels, as `[x, y, width, height]`.
    cell: [u32; 4],
    /// The rectangle's corners in the node's own space, in winding order.
    points: [[f64; 2]; 4],
    /// The fill color, straight RGBA in `0..=1`.
    color: [f64; 4],
}

/// One cell of a tiling that keeps its own texture.
struct TileCell {
    /// The cell's rect in the texture's own pixels, as `[x, y, width, height]`.
    cell: [u32; 4],
    /// The tile's own rect in those pixels, guard border included.
    box_px: [u32; 4],
    /// Index of the tile asset in the candidate's own list.
    asset: usize,
}

impl TileCell {
    /// Returns the part of the tile the scene draws.
    ///
    /// The guard border is cut away here and nowhere else: the tile is stored
    /// with it and the scene draws the cell inside it.
    fn region(&self) -> [u32; 4] {
        [
            self.cell[0] - self.box_px[0],
            self.cell[1] - self.box_px[1],
            self.cell[2],
            self.cell[3],
        ]
    }
}

/// One tile one barrier measures, and where its measurement belongs.
struct Slot {
    /// Index of the candidate the tile belongs to.
    candidate: usize,
    /// Index of the tile in that candidate's own asset list.
    asset: usize,
}
