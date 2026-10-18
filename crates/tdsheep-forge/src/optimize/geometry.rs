//! `03-geometry`: draw simple outlines as native geometry and split the rest.
//!
//! A background symbol is delivered as one texture, and for a broad wall, roof
//! or road that texture is mostly wasted: a few hundred texels draw an outline
//! that a handful of points would draw exactly, and the engine keeps the rest of
//! the canvas in memory. This pass looks for that. It takes a document apart into
//! ordered parts, offers every part that is one closed solid contour as a native
//! polygon, keeps the rest as its own texture, and applies the result only when
//! it passes every recorded rule and every recorded gate. A rejected candidate
//! leaves the plan exactly as it was, because all that was ever built for it is a
//! stand-in document inside the measurement project.
//!
//! # What is analyzed
//!
//! The analysis reads the shape's own drawing paths, which the compiler retains
//! beside every document it writes from them: the ordered [`DrawPath`]s of an
//! asset's [`AssetGeometry`] and the markup each of them became, in paint order.
//! Nothing is parsed back out of a document, so there is no markup this pass can
//! misread — what it proves safe is proved about the paths themselves. A
//! document the compiler did not build from one shape's paths carries no
//! geometry and is left alone, which is also what keeps a baked effect opaque: a
//! bake's body is exactly the markup whose features — clip paths, filters, blend
//! groups — this pass must never take apart. A symbol a color filter reaches is
//! refused for the same reason: its artwork travels through the filter path, and
//! a group of several leaves would introduce a compositing target that path
//! measured without.
//!
//! # What a part is
//!
//! A path becomes a *geometry* part when it draws one closed contour of move,
//! line and quadratic commands with a solid fill and no stroke, with at most
//! [`MAXIMUM_POLYGON_COMMANDS`] commands, at least [`MINIMUM_POLYGON_AREA`] — and
//! at least [`MINIMUM_POLYGON_SHARE`] of the document's own view box — of filled
//! area, and between [`MINIMUM_POLYGON_POINTS`] and [`MAXIMUM_POLYGON_POINTS`]
//! points after its quadratics are flattened, with no self-intersection. A
//! contour that moves twice, carries a cubic, or draws a hole is not a polygon
//! candidate: this pass never invents hole topology. Every other path stays
//! *raster*, and a run of consecutive raster paths becomes one raster part, so
//! the paint order of the source survives the split unchanged.
//!
//! A geometry part's quadratics are flattened with a deviation of
//! [`CURVE_TOLERANCE`] plan units and at most [`MAXIMUM_CURVE_SEGMENTS`] segments
//! per curve, which is what bounds the difference between the polygon and the
//! outline it replaces.
//!
//! # What decides a candidate
//!
//! A document is offered at all only when it is a scalable asset drawn in the
//! `bg` or `mg` layer, by no timeline and through no filter, when the analysis
//! finds at least one geometry part and no more than [`MAXIMUM_GEOMETRY_PARTS`]
//! parts in total.
//!
//! A document with raster parts is offered only when `resvg` is available and the
//! raster parts' covered area, padded the way the crop pass pads a texture box,
//! stays below [`MAXIMUM_DETAIL_AREA`] of the asset's own texel area. That is the
//! recorded rule that keeps a split from duplicating a canvas twice over: every
//! part declares the whole view box of the document it came from, so a split is
//! only worth publishing when a later crop will remove most of what it declares.
//!
//! An offered candidate is then measured. Its parts are assembled into one
//! document — the same header, the same definitions, the geometry parts written
//! as their flattened outlines and the raster parts verbatim, in paint order —
//! and the engine imports that assembly exactly as it imports the document the
//! candidate replaces. Assembling is what makes the measurement the right
//! question: the raster paths are byte-identical to the ones the asset already
//! draws, so the only difference the comparison can see is the shape the geometry
//! parts draw, at the same pixel size, through the same rasterizer, on the same
//! pixels. The comparison is the recorded one — the global gates and the
//! magnified detail patches — and a candidate that fails either is rejected with
//! its measurement.
//!
//! The delivered raster parts are staged and measured as well, because their
//! imported texture size is what the delivery actually costs: a split that
//! doubles the delivered texels is a measured fact here, not an assumption.
//!
//! # What is applied
//!
//! Accepting a candidate replaces the node that drew the asset with the ordered
//! parts of the candidate: a polygon part becomes a filled polygon in the node's
//! own space, a raster part becomes its own content-addressed asset drawn at the
//! node's own origin. The replaced asset leaves the plan, its texture is not
//! delivered, and the definition that named it now names the first raster part —
//! or nothing at all when every part became a polygon.
//!
//! # What is reported
//!
//! A document the analysis takes apart is an *offered* candidate. It is reported
//! as accepted when its assembly passed every gate, and as rejected when a
//! recorded rule or a gate refused it — including the rules that stop it before
//! anything is staged, like a missing rasteriser or raster parts over
//! [`MAXIMUM_DETAIL_AREA`], which are reported as refusals with the numbers and
//! the reason they were refused for. A document that was never a candidate — a
//! symbol drawn in another layer, a symbol an authored timeline plays, artwork
//! that retains no geometry — is left alone, and only the refusals a recorded
//! policy made are written to the journal, so a reader can tell "not this kind
//! of artwork" from "this kind of artwork, refused for this reason".

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use framewright::core::color::Color;
use framewright::core::geometry::Rect;
use framewright::render::svg::number;
use framewright::shape::{Command, DrawPath, FillStyle};
use image::RgbaImage;

use super::measure::{self, ImageError, MeasuredAsset};
use super::pipeline::{AssetFacts, BarrierEntry, Change, Outcome, State, Step, remap_definitions};
use super::{
    CURVE_TOLERANCE, MAXIMUM_CURVE_SEGMENTS, MAXIMUM_DETAIL_AREA, MAXIMUM_GEOMETRY_PARTS,
    MAXIMUM_POLYGON_COMMANDS, MAXIMUM_POLYGON_POINTS, MINIMUM_POLYGON_AREA, MINIMUM_POLYGON_POINTS,
    MINIMUM_POLYGON_SHARE, OptimizeError, REDUCED_LAYERS,
};
use crate::compile::map::{
    AssetGeometry, MapAsset, MapAssetFormat, PlanPart, declared_view, digest, shape_header,
};
use crate::export::run_supervised;

/// The prefix of the documents this pass stages for its own measurements.
const CANDIDATE_PREFIX: &str = "candidate";

/// The transparent margin the detail rule keeps around covered pixels.
const DETAIL_PADDING: u32 = 2;

/// The deadline one part is rasterized within.
const RASTERISE_DEADLINE: Duration = Duration::from_secs(120);

/// Splits the artwork of every eligible background symbol into its parts.
pub(super) fn split<'s>(state: &mut State<'s>) -> Result<Step<'s>, OptimizeError> {
    let mut outcome = Outcome::default();
    let mut candidates: Vec<Candidate> = Vec::new();
    for index in 0..state.plan.assets.len() {
        let path = state.path_of(&state.plan.assets[index]);
        let Some(facts) = state.facts_of(&path).cloned() else {
            continue;
        };
        if !eligible(&facts) {
            continue;
        }
        if facts.filtered {
            state.changes.push(Change::Refused {
                asset: path,
                reason: String::from("its artwork travels through a color filter"),
            });
            continue;
        }
        match candidate(state, index)? {
            Offer::Candidate(found) => candidates.push(found),
            Offer::Skip => {}
            Offer::Refused(reason) => {
                outcome.rejected += 1;
                state.changes.push(Change::Refused {
                    asset: path,
                    reason,
                });
            }
        }
    }
    if candidates.is_empty() {
        return Ok(Step::Done(outcome));
    }
    let (entries, slots) = candidate_entries(state, &candidates);
    Ok(state.barrier(
        entries,
        Box::new(move |state, measured| {
            let measured = candidate_measurements(state, &candidates, slots, measured);
            let mut accepted: Vec<Candidate> = Vec::new();
            let mut accepted_measurements: Vec<CandidateMeasurement> = Vec::new();
            for (candidate, measurement) in candidates.into_iter().zip(measured) {
                let delivered = state.path_of(&state.plan.assets[candidate.index]);
                let Some(assembly) = measurement.assembly.as_ref() else {
                    outcome.rejected += 1;
                    state.changes.push(Change::Refused {
                        asset: delivered,
                        reason: String::from("the engine did not measure the assembled candidate"),
                    });
                    continue;
                };
                let (error, patches) = compare(state, &candidate, &delivered, assembly)?;
                if !passes(&error, patches.as_ref(), &state.options.gates) {
                    outcome.rejected += 1;
                    state.changes.push(Change::GeometryRejected {
                        asset: delivered,
                        polygons: candidate.polygons(),
                        details: candidate.details(),
                        error,
                        patches,
                    });
                    continue;
                }
                outcome.accepted += 1;
                outcome.changed_assets += 1;
                state.changes.push(Change::Geometry {
                    asset: delivered,
                    polygons: candidate.polygons(),
                    details: candidate.details(),
                    error,
                    patches,
                });
                accepted.push(candidate);
                accepted_measurements.push(measurement);
            }
            if !accepted.is_empty() {
                apply(state, &accepted, &accepted_measurements);
            }
            Ok(outcome)
        }),
    ))
}

/// Whether one candidate passes every recorded gate.
///
/// The global comparison and the worst magnified patch are folded into one
/// measurement, so a patch that lost detail where the artwork is magnified
/// rejects the candidate exactly as a global error would.
pub fn passes(error: &ImageError, patches: Option<&ImageError>, gates: &measure::Gates) -> bool {
    let measured = match patches {
        Some(patches) => error.worst(*patches),
        None => *error,
    };
    measure::acceptable(&measured, gates, false)
}

/// Whether an asset is one this pass may convert.
///
/// Only the `bg` and `mg` layers are eligible. The `world` layer holds what a
/// runtime addresses and the `fg` layer is drawn over it, so both are left
/// alone; a timeline is left alone as well, because the gates measure one
/// rendering of one document and not every pose a timeline steps through it.
fn eligible(facts: &AssetFacts) -> bool {
    !facts.layers.is_empty()
        && facts
            .layers
            .iter()
            .all(|layer| REDUCED_LAYERS.contains(&layer.as_str()))
        && !facts.animated
}

/// What the pass decided about one eligible asset.
enum Offer {
    /// The asset is a candidate.
    Candidate(Candidate),
    /// The asset is not a shape this pass can take apart, and is left alone.
    Skip,
    /// The asset was a candidate the recorded rules refused.
    Refused(String),
}

/// Builds one candidate, or refuses the asset with the recorded reason.
fn candidate(state: &State<'_>, index: usize) -> Result<Offer, OptimizeError> {
    let asset = &state.plan.assets[index];
    let path = state.path_of(asset);
    if asset.format != MapAssetFormat::Svg {
        return Ok(Offer::Skip);
    }
    // Only a document the compiler built from one shape's own paths has geometry
    // to take apart; a bake, a tile, a coverage plane and stored pixels do not.
    let Some(geometry) = &asset.geometry else {
        return Ok(Offer::Skip);
    };
    let Some(parts) = geometry_parts(geometry, asset.raster_scale) else {
        return Ok(Offer::Skip);
    };
    if parts.details() > 0 {
        let Some(resvg) = state.resvg().map(Path::to_path_buf) else {
            return Ok(Offer::Refused(String::from(
                "splitting the raster parts needs resvg, which is not installed",
            )));
        };
        let Some(measured) = state.measurement_of(&path) else {
            return Ok(Offer::Skip);
        };
        let original = u64::from(measured.width) * u64::from(measured.height);
        let mut area = 0_u64;
        for (position, part) in parts.parts.iter().enumerate() {
            if !matches!(part, Part::Raster { .. }) {
                continue;
            }
            let markup = parts.document(&part.body());
            let name = format!("{}-{position}", asset.key);
            area += covered_area(&rasterize(&resvg, &markup, &name)?, DETAIL_PADDING);
        }
        if !within_detail_budget(area, original) {
            return Ok(Offer::Refused(format!(
                "the raster parts cover {area} of the {original} texels the asset declares"
            )));
        }
    }
    Ok(Offer::Candidate(Candidate {
        index,
        key: asset.key.clone(),
        max_scale: state.facts_of(&path).map_or(0.0, |facts| facts.max_scale),
        shift: [
            f64::from(asset.bounds.x_min) - f64::from(geometry.view.x_min),
            f64::from(asset.bounds.y_min) - f64::from(geometry.view.y_min),
        ],
        parts,
    }))
}

/// Returns the assets one candidate batch measures, with their slots.
///
/// Every candidate is measured twice over: its assembled document, and every
/// raster part it delivers. The slots record which measurement belongs to which
/// candidate, so a barrier's answers can be distributed back without a second
/// look at the engine.
fn candidate_entries(
    state: &State<'_>,
    candidates: &[Candidate],
) -> (Vec<BarrierEntry>, Vec<Slot>) {
    let mut entries: Vec<BarrierEntry> = Vec::new();
    let mut slots: Vec<Slot> = Vec::new();
    for (position, candidate) in candidates.iter().enumerate() {
        let source = &state.plan.assets[candidate.index];
        let markup = candidate.assembly();
        let mut assembly = source.clone();
        assembly.key = digest(&markup);
        assembly.svg = markup;
        // The assembly is a document this pass synthesized out of several parts,
        // not one shape's own document, so it carries no retained geometry.
        assembly.geometry = None;
        assembly.raster = None;
        entries.push(BarrierEntry::at(
            &assembly,
            format!(
                "{}/{CANDIDATE_PREFIX}-{}.svg",
                state.asset_dir, assembly.key
            ),
            None,
        ));
        slots.push(Slot::Assembly(position));
        for (part, value) in candidate.parts.parts.iter().enumerate() {
            if !matches!(value, Part::Raster { .. }) {
                continue;
            }
            entries.push(BarrierEntry::of(
                state,
                &candidate.raster_asset(source, part),
            ));
            slots.push(Slot::Raster {
                candidate: position,
                part,
            });
        }
    }
    (entries, slots)
}

/// Distributes one barrier's answers over the candidates they belong to.
fn candidate_measurements(
    state: &State<'_>,
    candidates: &[Candidate],
    slots: Vec<Slot>,
    measured: Vec<MeasuredAsset>,
) -> Vec<CandidateMeasurement> {
    let mut result: Vec<CandidateMeasurement> = (0..candidates.len())
        .map(|_| CandidateMeasurement::default())
        .collect();
    for (slot, measurement) in slots.into_iter().zip(measured) {
        match slot {
            Slot::Assembly(position) => result[position].assembly = Some(measurement),
            Slot::Raster { candidate, part } => {
                let source = &state.plan.assets[candidates[candidate].index];
                let asset = candidates[candidate].raster_asset(source, part);
                result[candidate].rasters.push((part, asset, measurement));
            }
        }
    }
    result
}

/// Compares one assembled candidate against the texture it would replace.
fn compare(
    state: &State<'_>,
    candidate: &Candidate,
    delivered: &str,
    assembly: &MeasuredAsset,
) -> Result<(ImageError, Option<ImageError>), OptimizeError> {
    let reference = state.reference(delivered)?;
    let pixels = state.pixels_of(assembly)?;
    let pixels = match pixels.dimensions() == reference.dimensions() {
        true => pixels,
        false => measure::restore(&pixels, reference.dimensions()),
    };
    let error = reference.compare(&pixels, None)?;
    let scale = state.plan.assets[candidate.index].raster_scale;
    let zoom = match scale > 0.0 {
        true => candidate.max_scale * state.options.max_zoom / scale,
        false => 0.0,
    };
    let patches = reference.patches(zoom);
    let patches = match patches.is_empty() {
        true => None,
        false => Some(patches.compare(&pixels)?),
    };
    Ok((error, patches))
}

/// Applies every accepted candidate to the plan.
///
/// The plan is rebuilt once, so the renumbering a removal causes happens in one
/// place: the assets the candidates replaced leave the list, the raster parts
/// they deliver join it, and every reference — the nodes that drew a replaced
/// asset, the parts those nodes now draw, and the definitions that named the
/// asset — is rewritten from the same mapping.
fn apply(state: &mut State<'_>, accepted: &[Candidate], measurements: &[CandidateMeasurement]) {
    let replaced: BTreeSet<usize> = accepted.iter().map(|candidate| candidate.index).collect();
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
    let mut delivered: Vec<BTreeMap<usize, usize>> = Vec::with_capacity(accepted.len());
    let mut measured: Vec<MeasuredAsset> = Vec::new();
    for (_, measurement) in accepted.iter().zip(measurements) {
        let mut parts: BTreeMap<usize, usize> = BTreeMap::new();
        for (part, asset, measurement) in &measurement.rasters {
            let index = match by_key.get(&asset.key) {
                Some(index) => *index,
                None => {
                    let index = assets.len();
                    by_key.insert(asset.key.clone(), index);
                    assets.push(asset.clone());
                    let mut measurement = measurement.clone();
                    measurement.path = state.path_of(asset);
                    measured.push(measurement);
                    index
                }
            };
            parts.insert(*part, index);
        }
        delivered.push(parts);
    }
    let mut definitions: BTreeMap<String, Option<String>> = BTreeMap::new();
    for (position, candidate) in accepted.iter().enumerate() {
        definitions.insert(
            candidate.key.clone(),
            candidate.first_raster(&delivered[position], &assets),
        );
    }
    state.plan.assets = assets;
    for node in &mut state.plan.nodes {
        let Some(old) = node.asset else {
            continue;
        };
        let Some(position) = accepted.iter().position(|candidate| candidate.index == old) else {
            node.asset = slot[old];
            continue;
        };
        let candidate = &accepted[position];
        node.parts = candidate
            .parts
            .parts
            .iter()
            .enumerate()
            .map(|(part, value)| match value {
                Part::Polygon { points, color } => PlanPart::Polygon {
                    points: candidate.local(points),
                    color: *color,
                },
                Part::Raster { .. } => PlanPart::Asset {
                    asset: delivered[position][&part],
                },
            })
            .collect();
        node.asset = None;
    }
    remap_definitions(state.plan, &definitions);
    for measurement in measured {
        state.store(measurement);
    }
    state.retain_plan_assets();
    state.refresh_facts();
}

/// One candidate the pass found, before it is measured.
struct Candidate {
    /// Index of the plan asset the candidate replaces.
    index: usize,
    /// The key of the asset the candidate replaces.
    key: String,
    /// The greatest placement scale the asset is drawn at.
    max_scale: f64,
    /// The offset from the document's markup space to the node's own space.
    ///
    /// A sprite draws an asset's view box at the asset's bounds origin, so a
    /// point of the markup lands at `point + shift` in the node's own space,
    /// which is also where the polygon the candidate draws is placed.
    shift: [f64; 2],
    /// The document, taken apart.
    parts: Parts,
}

impl Candidate {
    /// Returns how many of the candidate's parts are native polygons.
    fn polygons(&self) -> u64 {
        self.parts
            .parts
            .iter()
            .filter(|part| matches!(part, Part::Polygon { .. }))
            .count() as u64
    }

    /// Returns how many of the candidate's parts are textures.
    fn details(&self) -> u64 {
        self.parts.details() as u64
    }

    /// Returns one geometry part's points in the node's own space.
    fn local(&self, points: &[[f64; 2]]) -> Vec<[f64; 2]> {
        points
            .iter()
            .map(|[x, y]| [x + self.shift[0], y + self.shift[1]])
            .collect()
    }

    /// Returns the asset one raster part is delivered as.
    ///
    /// The part's own elements are its document, and the geometry they were cut
    /// from travels with it, so a pass that runs after this one reads the same
    /// typed paths instead of parsing the staged markup back.
    fn raster_asset(&self, source: &MapAsset, part: usize) -> MapAsset {
        let markup = self.parts.document(&self.parts.parts[part].body());
        let mut asset = source.clone();
        asset.key = digest(&markup);
        asset.svg = markup;
        // A part is delivered as markup the rasteriser reads, not as stored
        // pixels: the part's own document is what the engine measures.
        asset.raster = None;
        asset.geometry = self.parts.parts[part].geometry(self.parts.view, &self.parts.defs);
        asset
    }

    /// Returns the assembled document the parts draw together.
    ///
    /// The assembly is a document in the same form as the one it replaces: the
    /// same header, the same definitions, and one path element per part in paint
    /// order, with the raster parts written verbatim. Importing it is what
    /// measures the candidate.
    fn assembly(&self) -> String {
        let body: String = self.parts.parts.iter().map(Part::body).collect();
        self.parts.document(&body)
    }

    /// Returns the key of the first raster part, in paint order.
    fn first_raster(
        &self,
        delivered: &BTreeMap<usize, usize>,
        assets: &[MapAsset],
    ) -> Option<String> {
        self.parts
            .parts
            .iter()
            .enumerate()
            .find_map(|(part, value)| {
                let Part::Raster { .. } = value else {
                    return None;
                };
                delivered
                    .get(&part)
                    .and_then(|index| assets.get(*index))
                    .map(|asset| asset.key.clone())
            })
    }
}

/// One candidate's measurements, which is what applying it needs.
#[derive(Clone, Debug, Default)]
struct CandidateMeasurement {
    /// The engine's measurement of the assembled document.
    assembly: Option<MeasuredAsset>,
    /// The delivered raster parts, with the engine's measurement of each.
    rasters: Vec<(usize, MapAsset, MeasuredAsset)>,
}

/// One staged document of a candidate.
enum Slot {
    /// A candidate's assembled document.
    Assembly(usize),
    /// A candidate's raster part.
    Raster {
        /// Index of the candidate.
        candidate: usize,
        /// Index of the part within that candidate.
        part: usize,
    },
}

/// One generated document, split into the ordered parts a scene can draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Parts {
    /// The rectangle the document's view box declares.
    view: Rect,
    /// The scale the document declares, in pixels per unit.
    scale: f64,
    /// The `<defs>` element, empty when the document has none.
    pub defs: String,
    /// The parts, in paint order.
    pub parts: Vec<Part>,
}

impl Parts {
    /// Returns how many of the parts are textures.
    pub fn details(&self) -> usize {
        self.parts
            .iter()
            .filter(|part| matches!(part, Part::Raster { .. }))
            .count()
    }

    /// Returns a document in the same form as the one these parts came from.
    ///
    /// The header and the definitions are the document's own — the header is
    /// rebuilt from the same view box and scale the shape's own document was
    /// written with — so a body written here draws at exactly the place and
    /// pixel size its paths describe.
    pub fn document(&self, body: &str) -> String {
        format!(
            "{}{}{}</svg>\n",
            shape_header(self.view, self.scale),
            self.defs,
            body
        )
    }
}

/// One part of one generated document.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// A closed solid outline the scene can draw as native geometry.
    Polygon {
        /// The outline's points, in the document's own markup space.
        points: Vec<[f64; 2]>,
        /// The fill color, straight RGBA in `0..=1`.
        color: [f64; 4],
    },
    /// A run of paths that keeps its own texture.
    Raster {
        /// The run's `<path>` elements, verbatim, in paint order.
        elements: Vec<String>,
        /// The run's drawing paths, in the same order.
        paths: Vec<DrawPath>,
    },
}

impl Part {
    /// Returns the markup body of one part.
    ///
    /// A polygon is measured as the outline it draws; a raster run is exactly the
    /// elements the source wrote, verbatim.
    fn body(&self) -> String {
        match self {
            Self::Polygon { points, color } => polygon_element(points, *color),
            Self::Raster { elements, .. } => elements.concat(),
        }
    }

    /// Returns the geometry one raster part holds, when it is a raster part.
    ///
    /// The run's own paths travel with the run, so a later pass reads the same
    /// geometry this one did rather than parsing the staged markup back.
    fn geometry(&self, view: Rect, defs: &str) -> Option<AssetGeometry> {
        match self {
            Self::Polygon { .. } => None,
            Self::Raster { elements, paths } => Some(AssetGeometry {
                view,
                defs: defs.to_string(),
                elements: elements.clone(),
                paths: paths.clone(),
            }),
        }
    }
}

/// Splits one asset's retained geometry into the ordered parts a scene can draw.
///
/// The rules are read off the typed model, so nothing is parsed and nothing is
/// guessed: every path is either one closed solid contour this pass can prove is
/// a simple polygon, or it stays raster and joins the run around it, which keeps
/// the paint order of the source. A geometry that draws no polygon at all, or
/// that would become more than [`MAXIMUM_GEOMETRY_PARTS`] parts, is refused by
/// returning nothing, so a caller never rewrites artwork this function did not
/// prove safe.
pub fn geometry_parts(geometry: &AssetGeometry, scale: f64) -> Option<Parts> {
    let [_, _, width, height] = declared_view(geometry.view);
    let area = f64::from(width) * f64::from(height);
    let mut parts: Vec<Part> = Vec::new();
    let mut run: Vec<usize> = Vec::new();
    let mut polygons = 0_usize;
    for (index, path) in geometry.paths.iter().enumerate() {
        match polygon_part(path, area) {
            Some((points, color)) => {
                if !run.is_empty() {
                    parts.push(raster_part(geometry, &mut run));
                }
                parts.push(Part::Polygon { points, color });
                polygons += 1;
            }
            // A path that draws nothing holds no markup and joins no run.
            None if path.commands().is_empty() => {}
            None => run.push(index),
        }
    }
    if !run.is_empty() {
        parts.push(raster_part(geometry, &mut run));
    }
    if polygons == 0 || parts.len() > MAXIMUM_GEOMETRY_PARTS {
        return None;
    }
    Some(Parts {
        view: geometry.view,
        scale,
        defs: geometry.defs.clone(),
        parts,
    })
}

/// Takes the paths of one run as one raster part.
///
/// The run is delivered as the elements the source wrote for it and keeps its
/// paths beside them, so a delivered part is its own document exactly as the
/// source wrote it and a later pass still reads typed geometry.
fn raster_part(geometry: &AssetGeometry, run: &mut Vec<usize>) -> Part {
    let indices = std::mem::take(run);
    Part::Raster {
        elements: indices
            .iter()
            .map(|index| geometry.elements[*index].clone())
            .collect(),
        paths: indices
            .iter()
            .map(|index| geometry.paths[*index].clone())
            .collect(),
    }
}

/// Returns the polygon one filled contour draws, when it draws one.
///
/// The outline must be exactly one contour — a single `MoveTo`, nothing before
/// it — of moves, lines and quadratics. A fill contour is closed by definition,
/// so the closing point the source wrote is one of the points. A cubic is
/// refused rather than approximated, because the recorded rule flattens
/// quadratics and nothing else, and a second `MoveTo` is a hole: the scene
/// triangulates a simple closed contour, and this pass never invents hole
/// topology out of two subpaths.
pub fn polygon(commands: &[Command]) -> Option<Vec<[f64; 2]>> {
    let mut points: Vec<[f64; 2]> = Vec::new();
    let mut moved = false;
    for command in commands {
        match *command {
            Command::MoveTo(point) => {
                if moved {
                    return None;
                }
                moved = true;
                points.push([f64::from(point.x), f64::from(point.y)]);
            }
            Command::LineTo(point) => {
                if !moved {
                    return None;
                }
                points.push([f64::from(point.x), f64::from(point.y)]);
            }
            Command::Quadratic { control, to } => {
                if !moved {
                    return None;
                }
                let [x0, y0] = *points.last()?;
                flatten_quadratic(
                    [x0, y0],
                    [f64::from(control.x), f64::from(control.y)],
                    [f64::from(to.x), f64::from(to.y)],
                    &mut points,
                )?;
            }
            Command::Cubic { .. } => return None,
        }
    }
    if points.len() < MINIMUM_POLYGON_POINTS {
        return None;
    }
    points.dedup();
    if points.len() >= 2 && points.last() == points.first() {
        points.pop();
    }
    if points.len() < MINIMUM_POLYGON_POINTS || points.len() > MAXIMUM_POLYGON_POINTS {
        return None;
    }
    if self_intersects(&points) {
        return None;
    }
    Some(points)
}

/// Returns the polygon one drawing path draws, with its fill color.
///
/// A stroke is never native geometry, a gradient is not a solid color, and an
/// outline has to cover enough of the document to be worth drawing as one.
/// Everything else stays raster.
fn polygon_part(path: &DrawPath, view_area: f64) -> Option<(Vec<[f64; 2]>, [f64; 4])> {
    let DrawPath::Fill {
        style: FillStyle::Solid(color),
        commands,
        ..
    } = path
    else {
        return None;
    };
    // The recorded limit counts the command letters the markup carries, and a
    // fill contour is implicitly closed, so the closing `Z` the writer adds is
    // counted with the typed commands.
    if commands.len() + 1 > MAXIMUM_POLYGON_COMMANDS {
        return None;
    }
    let points = polygon(commands)?;
    let filled = polygon_area(&points);
    if filled < MINIMUM_POLYGON_AREA.max(view_area * MINIMUM_POLYGON_SHARE) {
        return None;
    }
    Some((points, solid_color(*color)))
}

/// Returns the one color a document draws, when every path of it declares the
/// same solid fill.
///
/// This is the recorded rule behind `06-coverage`'s offer, and it is a rule about
/// the document rather than about a rendering of it: every path has to paint a
/// solid fill and no stroke, and every one of them has to name the same color. A
/// document that paints with a gradient is not drawn in one color, whatever one
/// rendering of it looks like.
///
/// The alpha is always one, because a path's own opacity is part of the coverage
/// a texture has rather than part of the color it is drawn in: a document of one
/// color at several opacities is still one color.
pub fn solid_fill(geometry: &AssetGeometry) -> Option<[f64; 4]> {
    let mut found: Option<[f64; 3]> = None;
    for path in &geometry.paths {
        // A path that draws nothing paints nothing and declares no color.
        if path.commands().is_empty() {
            continue;
        }
        let DrawPath::Fill {
            style: FillStyle::Solid(color),
            ..
        } = path
        else {
            return None;
        };
        let fill = channels(*color);
        match found {
            Some(current) if current != fill => return None,
            Some(_) => {}
            None => found = Some(fill),
        }
    }
    found.map(|[r, g, b]| [r, g, b, 1.0])
}

/// Returns the channels of one solid fill, as the markup's hex color writes them.
fn channels(color: Color) -> [f64; 3] {
    [
        f64::from(color.r) / 255.0,
        f64::from(color.g) / 255.0,
        f64::from(color.b) / 255.0,
    ]
}

/// Returns one solid fill color the way the markup carries it.
///
/// The channels are exactly the two hex digits each channel is written as. The
/// alpha is the `fill-opacity` the markup writes for a fill that is not opaque:
/// this pass has always read that decimal back, and the polygon it draws is
/// delivered with the number it read, so the round trip is kept here rather than
/// recomputed from the color.
fn solid_color(color: Color) -> [f64; 4] {
    let [r, g, b] = channels(color);
    let alpha = match color.a {
        255 => 1.0,
        alpha => number(f32::from(alpha) / 255.0)
            .parse()
            .expect("a formatted number reads back"),
    };
    [r, g, b, alpha]
}

/// Returns the area one closed outline covers, in square plan units.
pub fn polygon_area(points: &[[f64; 2]]) -> f64 {
    if points.len() < MINIMUM_POLYGON_POINTS {
        return 0.0;
    }
    let mut sum = 0.0;
    for (index, [x0, y0]) in points.iter().enumerate() {
        let [x1, y1] = points[(index + 1) % points.len()];
        sum += x0 * y1 - x1 * y0;
    }
    (sum / 2.0).abs()
}

/// Whether one simple-closed contour crosses itself.
///
/// A contour that crosses itself is not a simple polygon: the engine's
/// triangulation would fill it one region at a time and the result would not be
/// the shape the outline draws. Every pair of non-adjacent edges is tested.
fn self_intersects(points: &[[f64; 2]]) -> bool {
    let count = points.len();
    let cross = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    for index in 0..count {
        let a = points[index];
        let b = points[(index + 1) % count];
        for other in index + 2..count {
            if index == 0 && other == count - 1 {
                continue;
            }
            let c = points[other];
            let d = points[(other + 1) % count];
            if cross(a, b, c) * cross(a, b, d) < -1e-8 && cross(c, d, a) * cross(c, d, b) < -1e-8 {
                return true;
            }
        }
    }
    false
}

/// Appends the line segments one quadratic flattens into.
///
/// The number of segments follows the recorded rule: a quadratic deviates from
/// its chord by at most `|from - 2·control + to| / 8`, so a count of
/// `ceil(sqrt(deviation / tolerance))` keeps every piece within
/// [`CURVE_TOLERANCE`] of the curve.
fn flatten_quadratic(
    from: [f64; 2],
    control: [f64; 2],
    to: [f64; 2],
    points: &mut Vec<[f64; 2]>,
) -> Option<()> {
    let deviation = ((from[0] - 2.0 * control[0] + to[0]).powi(2)
        + (from[1] - 2.0 * control[1] + to[1]).powi(2))
    .sqrt();
    let count = (deviation / (8.0 * CURVE_TOLERANCE)).sqrt().ceil().max(1.0);
    if count > MAXIMUM_CURVE_SEGMENTS as f64 {
        return None;
    }
    let count = count as u32;
    for step in 1..=count {
        let t = f64::from(step) / f64::from(count);
        let u = 1.0 - t;
        points.push([
            u * u * from[0] + 2.0 * u * t * control[0] + t * t * to[0],
            u * u * from[1] + 2.0 * u * t * control[1] + t * t * to[1],
        ]);
    }
    Some(())
}

/// Whether the raster parts of a split stay within the recorded share.
///
/// The share is of the texel area the asset already declares, so a split that
/// would duplicate a canvas rather than a corner of it is refused before
/// anything is rasterized.
pub fn within_detail_budget(detail_area: u64, original_area: u64) -> bool {
    (detail_area as f64) < (original_area as f64) * MAXIMUM_DETAIL_AREA
}

/// Returns the area a rasterized part covers, with one margin around it.
///
/// The margin is the one the crop pass keeps, so the area measured here is the
/// area that survives the crop that follows this pass.
pub fn covered_area(pixels: &RgbaImage, padding: u32) -> u64 {
    let mut bounds: Option<[u32; 4]> = None;
    for (x, y, pixel) in pixels.enumerate_pixels() {
        if pixel.0[3] == 0 {
            continue;
        }
        bounds = Some(match bounds {
            Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
            None => [x, y, x, y],
        });
    }
    let Some([x0, y0, x1, y1]) = bounds else {
        return 0;
    };
    let left = x0.saturating_sub(padding);
    let top = y0.saturating_sub(padding);
    let right = (x1 + 1 + padding).min(pixels.width());
    let bottom = (y1 + 1 + padding).min(pixels.height());
    u64::from(right - left) * u64::from(bottom - top)
}

/// Writes one geometry part as the path element that measures it.
///
/// The polygon is measured as the outline it is and not as a third rasterizer's
/// idea of it: the engine imports the assembly the same way either way, so the
/// comparison sees the shape the polygon draws. The fill rule is left out
/// because the point of the polygon rule is that the contour is simple, where
/// both rules fill the same region.
fn polygon_element(points: &[[f64; 2]], color: [f64; 4]) -> String {
    let mut data = String::new();
    for (index, [x, y]) in points.iter().enumerate() {
        if index > 0 {
            data.push(' ');
        }
        data.push_str(&format!("{}{x} {y}", if index == 0 { "M" } else { "L" }));
    }
    data.push_str(" Z");
    let mut element = format!(
        "<path d=\"{data}\" fill=\"#{:02x}{:02x}{:02x}\"",
        (color[0] * 255.0).round() as u8,
        (color[1] * 255.0).round() as u8,
        (color[2] * 255.0).round() as u8,
    );
    if color[3] < 1.0 {
        element.push_str(&format!(" fill-opacity=\"{}\"", color[3]));
    }
    element.push_str(" />");
    element
}

/// Rasterises one document with the resolved rasterizer.
///
/// The document is written under the system temporary directory and removed
/// again, exactly as the delivery bakes a rasterized asset, and the rendered
/// pixels are read back as the image the recorded area rule measures.
fn rasterize(resvg: &Path, markup: &str, name: &str) -> Result<RgbaImage, OptimizeError> {
    let directory = std::env::temp_dir().join(format!("forge-geometry-{name}"));
    std::fs::create_dir_all(&directory).map_err(|error| OptimizeError::io(&directory, error))?;
    let source = directory.join("part.svg");
    let target = directory.join("part.png");
    std::fs::write(&source, markup.as_bytes())
        .map_err(|error| OptimizeError::io(&source, error))?;
    let run = run_supervised(
        resvg,
        &[
            source.clone().into_os_string(),
            target.clone().into_os_string(),
        ],
        RASTERISE_DEADLINE,
    );
    let bytes = run.and_then(|_| {
        std::fs::read(&target).map_err(|error| crate::export::ExportError::Asset {
            key: name.to_string(),
            detail: format!("resvg wrote no readable image: {error}"),
        })
    });
    let _ = std::fs::remove_dir_all(&directory);
    let bytes = bytes?;
    let image =
        image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).map_err(|source| {
            measure::MeasureError::Image {
                path: target.display().to_string(),
                source,
            }
        })?;
    Ok(image.into_rgba8())
}
