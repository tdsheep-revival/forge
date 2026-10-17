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
//! The analysis is structural and reads only the documents this pipeline writes:
//! an `<svg>` header, an optional `<defs>` of gradient definitions, and a flat
//! list of `<path>` elements, in paint order. A group, a filter, a clip path, a
//! mask, an inline style, a group opacity, a `transform` or a drawing primitive
//! that is not a `path` makes a document unanalyzable, and a document this pass
//! cannot prove safe is refused rather than guessed at — it is never rewritten.
//! A symbol a color filter reaches is refused for the same reason: its artwork
//! travels through the filter path, and a group of several leaves would introduce
//! a compositing target that path measured without.
//!
//! # What a part is
//!
//! A path becomes a *geometry* part when it draws one closed contour of move,
//! line and quadratic commands with a solid fill and no stroke, with at most
//! [`MAXIMUM_POLYGON_COMMANDS`] commands, at least [`MINIMUM_POLYGON_AREA`] — and
//! at least [`MINIMUM_POLYGON_SHARE`] of the document's own view box — of filled
//! area, and between [`MINIMUM_POLYGON_POINTS`] and [`MAXIMUM_POLYGON_POINTS`]
//! points after its quadratics are flattened, with no self-intersection. A
//! contour with more than one `M`, an unsupported command or a hole is not a
//! polygon candidate: this pass never invents hole topology. Every other path
//! stays *raster*, and a run of consecutive raster paths becomes one raster part,
//! so the paint order of the source survives the split unchanged.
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
//! symbol drawn in another layer, a symbol an authored timeline plays, a document
//! whose markup the analysis cannot prove safe — is left alone, and only the
//! refusals a recorded policy made are written to the journal, so a reader can
//! tell "not this kind of artwork" from "this kind of artwork, refused for this
//! reason".

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use image::RgbaImage;

use super::measure::{self, ImageError, MeasuredAsset};
use super::pipeline::{AssetFacts, BarrierEntry, Change, Outcome, State, Step, remap_definitions};
use super::{
    CURVE_TOLERANCE, MAXIMUM_CURVE_SEGMENTS, MAXIMUM_DETAIL_AREA, MAXIMUM_GEOMETRY_PARTS,
    MAXIMUM_POLYGON_COMMANDS, MAXIMUM_POLYGON_POINTS, MINIMUM_POLYGON_AREA, MINIMUM_POLYGON_POINTS,
    MINIMUM_POLYGON_SHARE, OptimizeError, REDUCED_LAYERS, svg_header,
};
use crate::compile::map::{MapAsset, MapAssetFormat, PlanPart, digest};
use crate::export::run_supervised;

/// The prefix of the documents this pass stages for its own measurements.
const CANDIDATE_PREFIX: &str = "candidate";

/// The transparent margin the detail rule keeps around covered pixels.
const DETAIL_PADDING: u32 = 2;

/// The deadline one part is rasterized within.
const RASTERISE_DEADLINE: Duration = Duration::from_secs(120);

/// The attributes a generated `<path>` element may carry.
///
/// Anything else is refused, because an attribute this pass does not know could
/// be a filter, a clip path, a mask or an inline style under another name, and
/// those are exactly the markup it must not analyze.
const PATH_ATTRIBUTES: [&str; 11] = [
    "d",
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "vector-effect",
];

/// The elements a generated `<defs>` element may hold.
const DEFINITION_ELEMENTS: [&str; 3] = ["linearGradient", "radialGradient", "stop"];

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
    let Some(header) = svg_header(&asset.svg) else {
        return Ok(Offer::Skip);
    };
    let Some(parts) = document_parts(&asset.svg) else {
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
            let Part::Raster { body } = part else {
                continue;
            };
            let markup = parts.document(body);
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
            f64::from(asset.bounds.x_min) - f64::from(header.view[0]),
            f64::from(asset.bounds.y_min) - f64::from(header.view[1]),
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
            let Part::Raster { body } = value else {
                continue;
            };
            entries.push(BarrierEntry::of(
                state,
                &candidate.raster_asset(source, body),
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
                let Part::Raster { body } = &candidates[candidate].parts.parts[part] else {
                    continue;
                };
                let asset = candidates[candidate].raster_asset(source, body);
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
    fn raster_asset(&self, source: &MapAsset, body: &str) -> MapAsset {
        let markup = self.parts.document(body);
        let mut asset = source.clone();
        asset.key = digest(&markup);
        asset.svg = markup;
        // A part is delivered as markup the rasteriser reads, not as stored
        // pixels: the part's own document is what the engine measures.
        asset.raster = None;
        asset
    }

    /// Returns the assembled document the parts draw together.
    ///
    /// The assembly is a document in the same form as the one it replaces: the
    /// same header, the same definitions, and one path element per part in paint
    /// order, with the raster parts written verbatim. Importing it is what
    /// measures the candidate.
    fn assembly(&self) -> String {
        let mut body = String::new();
        for part in &self.parts.parts {
            match part {
                Part::Polygon { points, color } => body.push_str(&polygon_element(points, *color)),
                Part::Raster { body: paths } => body.push_str(paths),
            }
        }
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
    /// The `<svg>` header element, with its brackets.
    pub header: String,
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
    /// The header and the definitions are the document's own, so a body written
    /// here draws at exactly the place and pixel size its paths describe.
    pub fn document(&self, body: &str) -> String {
        format!("{}{}{}</svg>\n", self.header, self.defs, body)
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
        /// The `<path>` elements of the run, verbatim, in paint order.
        body: String,
    },
}

/// Splits one generated document into the ordered parts a scene can draw.
///
/// Only the documents this pipeline writes are understood, and only a document
/// with at least one geometry part and no more than [`MAXIMUM_GEOMETRY_PARTS`]
/// parts is returned at all. Everything else — a group, a filter, a clip path, a
/// mask, an inline style, an opacity, a transform, an unsupported primitive, a
/// document whose outline cannot be proven to be one closed simple contour — is
/// refused by returning nothing, so a caller never rewrites markup this function
/// did not prove safe.
pub fn document_parts(svg: &str) -> Option<Parts> {
    let view = svg_header(svg)?;
    let (header, defs, paths) = analyze(svg)?;
    let area = f64::from(view.view[2]) * f64::from(view.view[3]);
    let mut parts: Vec<Part> = Vec::new();
    let mut raster = String::new();
    let mut polygons = 0_usize;
    for path in &paths {
        match polygon_part(path, area) {
            Some((points, color)) => {
                if !raster.is_empty() {
                    parts.push(Part::Raster {
                        body: std::mem::take(&mut raster),
                    });
                }
                parts.push(Part::Polygon { points, color });
                polygons += 1;
            }
            None => raster.push_str(path.element),
        }
    }
    if !raster.is_empty() {
        parts.push(Part::Raster { body: raster });
    }
    if polygons == 0 || parts.len() > MAXIMUM_GEOMETRY_PARTS {
        return None;
    }
    Some(Parts {
        header,
        defs,
        parts,
    })
}

/// Takes one generated document apart, refusing anything it cannot prove safe.
///
/// The header, the definitions and every `<path>` are returned verbatim, so a
/// part can be rebuilt as its own document exactly as the source wrote it.
fn analyze(svg: &str) -> Option<(String, String, Vec<PathElement<'_>>)> {
    let header = super::header_element(svg)?;
    let body = super::body_of(svg)?;
    let mut defs = String::new();
    let mut seen_defs = false;
    let mut paths: Vec<PathElement<'_>> = Vec::new();
    let mut closed = false;
    let mut rest = body;
    while !closed {
        let trimmed = rest.trim_start();
        if trimmed.is_empty() {
            return None;
        }
        let element = element_at(trimmed)?;
        rest = &trimmed[element.text.len()..];
        match (element.tag, element.closing, element.empty) {
            ("defs", false, false) => {
                if seen_defs {
                    return None;
                }
                seen_defs = true;
                let end = rest.find("</defs>")?;
                let inner = &rest[..end];
                check_definitions(inner)?;
                defs = format!("<defs>{inner}</defs>");
                rest = &rest[end + "</defs>".len()..];
            }
            ("path", false, true) => paths.push(path_element(element)?),
            ("svg", true, _) => closed = true,
            _ => return None,
        }
    }
    if !rest.trim().is_empty() {
        return None;
    }
    Some((header.to_string(), defs, paths))
}

/// One element of a document body.
#[derive(Clone, Copy, Debug)]
struct Element<'a> {
    /// The element's own text, with its brackets.
    text: &'a str,
    /// The tag name, without a namespace prefix or a closing slash.
    tag: &'a str,
    /// The attributes, verbatim, without the tag name.
    attributes: &'a str,
    /// Whether the element closes itself.
    empty: bool,
    /// Whether the element is a closing tag.
    closing: bool,
}

/// Reads the element that starts one piece of text.
fn element_at(text: &str) -> Option<Element<'_>> {
    let inner_start = text.strip_prefix('<')?;
    let end = inner_start.find('>')?;
    let whole = &text[..end + 2];
    let mut inner = &inner_start[..end];
    let closing = inner.starts_with('/');
    if closing {
        inner = &inner[1..];
    }
    let empty = inner.ends_with('/');
    if empty {
        inner = &inner[..inner.len() - 1];
    }
    let inner = inner.trim();
    let name_end = inner.find(char::is_whitespace).unwrap_or(inner.len());
    let tag = &inner[..name_end];
    let name_is_a_tag = tag
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '-');
    if tag.is_empty() || !name_is_a_tag {
        return None;
    }
    Some(Element {
        text: whole,
        tag,
        attributes: inner[name_end..].trim_start(),
        empty,
        closing,
    })
}

/// Checks that one `<defs>` element holds only definitions this pass carries.
///
/// A definition is only ever copied into a part, never read, so what matters is
/// that nothing in it is a drawing rule the analysis would have to understand: a
/// filter, a clip path or a mask hidden inside `<defs>` is exactly that, and it
/// is refused here as well as in the body.
fn check_definitions(inner: &str) -> Option<()> {
    let mut open = 0_usize;
    let mut rest = inner;
    while !rest.trim().is_empty() {
        let trimmed = rest.trim_start();
        let element = element_at(trimmed)?;
        rest = &trimmed[element.text.len()..];
        if !DEFINITION_ELEMENTS.contains(&element.tag) {
            return None;
        }
        match (element.tag, element.closing, element.empty) {
            ("stop", false, true) => {}
            (_, false, false) => open += 1,
            (_, true, false) => open = open.checked_sub(1)?,
            _ => return None,
        }
    }
    match open {
        0 => Some(()),
        _ => None,
    }
}

/// One `<path>` element of one document, with the attributes this pass reads.
struct PathElement<'a> {
    /// The element's own text, with its brackets, kept verbatim.
    element: &'a str,
    /// The `d` attribute.
    data: &'a str,
    /// The `fill` attribute, empty when it is absent.
    fill: &'a str,
    /// The `fill-opacity` attribute.
    fill_opacity: Option<f64>,
    /// The `stroke` attribute, `none` when it is absent.
    stroke: &'a str,
}

/// Reads one `<path>` element, refusing an attribute this pass does not know.
fn path_element(element: Element<'_>) -> Option<PathElement<'_>> {
    let mut data: Option<&str> = None;
    let mut fill: Option<&str> = None;
    let mut fill_opacity: Option<f64> = None;
    let mut stroke: Option<&str> = None;
    let mut rest = element.attributes;
    while !rest.is_empty() {
        let equal = rest.find('=')?;
        let name = rest[..equal].trim_end();
        if name.is_empty() || name.contains(char::is_whitespace) || !PATH_ATTRIBUTES.contains(&name)
        {
            return None;
        }
        let after = &rest[equal + 1..];
        let quote = after.chars().next()?;
        if quote != '"' {
            return None;
        }
        let close = after[1..].find('"')? + 1;
        let value = &after[1..close];
        rest = after[close + 1..].trim_start();
        match name {
            "d" => data = Some(value),
            "fill" => fill = Some(value),
            "fill-opacity" => {
                let opacity: f64 = value.parse().ok()?;
                if !opacity.is_finite() {
                    return None;
                }
                fill_opacity = Some(opacity);
            }
            "stroke" => stroke = Some(value),
            _ => {}
        }
    }
    Some(PathElement {
        element: element.text,
        data: data?,
        fill: fill.unwrap_or_default(),
        fill_opacity,
        stroke: stroke.unwrap_or("none"),
    })
}

/// Returns the polygon one path draws, when it draws one.
///
/// The outline must be exactly one closed contour — a single `M`, nothing after
/// the closing `Z` — of moves, lines and quadratics. A cubic, an arc, a
/// shorthand, a second subpath or a hole is refused: the scene triangulates a
/// simple closed contour, and this pass never invents hole topology out of two
/// subpaths.
pub fn polygon(path: &str) -> Option<Vec<[f64; 2]>> {
    let tokens = tokens(path)?;
    match tokens.first() {
        Some(Token::Command('M')) => {}
        _ => return None,
    }
    let mut points: Vec<[f64; 2]> = Vec::new();
    let mut closed = false;
    let mut cursor = 0;
    while cursor < tokens.len() {
        let Token::Command(command) = tokens[cursor] else {
            return None;
        };
        cursor += 1;
        if closed {
            return None;
        }
        match command {
            'M' | 'L' => {
                if command == 'M' && !points.is_empty() {
                    return None;
                }
                let x = number(*tokens.get(cursor)?)?;
                let y = number(*tokens.get(cursor + 1)?)?;
                cursor += 2;
                points.push([x, y]);
            }
            'Q' => {
                let [x0, y0] = *points.last()?;
                let control_x = number(*tokens.get(cursor)?)?;
                let control_y = number(*tokens.get(cursor + 1)?)?;
                let x = number(*tokens.get(cursor + 2)?)?;
                let y = number(*tokens.get(cursor + 3)?)?;
                cursor += 4;
                flatten_quadratic([x0, y0], [control_x, control_y], [x, y], &mut points)?;
            }
            'Z' => closed = true,
            _ => return None,
        }
    }
    if !closed || points.len() < MINIMUM_POLYGON_POINTS {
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

/// Returns the paths of one document that are one polygon, with its color.
fn polygon_part(path: &PathElement<'_>, view_area: f64) -> Option<(Vec<[f64; 2]>, [f64; 4])> {
    if path.stroke != "none" {
        return None;
    }
    let color = solid_color(path.fill, path.fill_opacity.unwrap_or(1.0))?;
    let commands = path
        .data
        .chars()
        .filter(|character| matches!(character, 'M' | 'L' | 'Q' | 'Z'))
        .count();
    if commands > MAXIMUM_POLYGON_COMMANDS {
        return None;
    }
    let points = polygon(path.data)?;
    let filled = polygon_area(&points);
    if filled < MINIMUM_POLYGON_AREA.max(view_area * MINIMUM_POLYGON_SHARE) {
        return None;
    }
    Some((points, color))
}

/// Returns the one color a document draws, when every path of it declares the
/// same solid fill.
///
/// This is the recorded rule behind `06-coverage`'s offer, and it is a rule about
/// the document rather than about a rendering of it: every path has to declare a
/// six-digit hex fill and no stroke, and all of them have to declare the same
/// one. A document that paints with a gradient, names a color or references a
/// definition is not drawn in one color, whatever one rendering of it looks like.
///
/// The alpha is always one, because a path's own `fill-opacity` is part of the
/// coverage a texture has rather than part of the color it is drawn in: a
/// document of one color at several opacities is still one color.
pub fn solid_fill(svg: &str) -> Option<[f64; 4]> {
    let (_, _, paths) = analyze(svg)?;
    if paths.is_empty() {
        return None;
    }
    let mut found: Option<[f64; 4]> = None;
    for path in &paths {
        if path.stroke != "none" {
            return None;
        }
        let fill = solid_color(path.fill, 1.0)?;
        match found {
            Some(current) if current != fill => return None,
            Some(_) => {}
            None => found = Some(fill),
        }
    }
    found
}

/// Reads one solid fill color, refusing anything but a six-digit hex color.
///
/// A gradient, a named color or a reference to a definition is not a solid color
/// and cannot become a polygon fill, so it is refused here and the path stays
/// rasterized.
pub fn solid_color(fill: &str, alpha: f64) -> Option<[f64; 4]> {
    let digits = fill.strip_prefix('#')?;
    if digits.len() != 6
        || !digits
            .chars()
            .all(|character| character.is_ascii_hexdigit())
    {
        return None;
    }
    let channel = |index: usize| {
        u8::from_str_radix(&digits[index..index + 2], 16)
            .ok()
            .map(|value| f64::from(value) / 255.0)
    };
    Some([channel(0)?, channel(2)?, channel(4)?, alpha.clamp(0.0, 1.0)])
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

/// One token of a path outline.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Token {
    /// A command letter.
    Command(char),
    /// A number.
    Number(f64),
}

/// Splits an outline into its commands and numbers.
///
/// Anything that is neither a command letter, a number, a separator nor
/// whitespace refuses the outline: a path with a token this pass cannot read is
/// a path it can prove nothing about.
fn tokens(path: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut rest = path;
    loop {
        let trimmed = rest
            .trim_start_matches(|character: char| character.is_whitespace() || character == ',');
        if trimmed.is_empty() {
            return Some(tokens);
        }
        let character = trimmed.chars().next()?;
        if character.is_ascii_alphabetic() {
            tokens.push(Token::Command(character));
            rest = &trimmed[character.len_utf8()..];
            continue;
        }
        let (value, length) = number_at(trimmed)?;
        tokens.push(Token::Number(value));
        rest = &trimmed[length..];
    }
}

/// Reads one number at the start of `text`, with how many bytes it took.
fn number_at(text: &str) -> Option<(f64, usize)> {
    let byte = |index: usize| text.as_bytes().get(index).copied();
    let mut end = 0;
    if matches!(byte(0), Some(b'+' | b'-')) {
        end = 1;
    }
    let mut digits = 0;
    while matches!(byte(end), Some(b'0'..=b'9')) {
        end += 1;
        digits += 1;
    }
    if matches!(byte(end), Some(b'.')) {
        end += 1;
        let fraction_start = end;
        while matches!(byte(end), Some(b'0'..=b'9')) {
            end += 1;
        }
        if end > fraction_start {
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if matches!(byte(end), Some(b'e' | b'E')) {
        let mut cursor = end + 1;
        if matches!(byte(cursor), Some(b'+' | b'-')) {
            cursor += 1;
        }
        let exponent_start = cursor;
        while matches!(byte(cursor), Some(b'0'..=b'9')) {
            cursor += 1;
        }
        if cursor > exponent_start {
            end = cursor;
        }
    }
    let value: f64 = text[..end].parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    Some((value, end))
}

/// Returns the number one token holds, when it is a number.
fn number(token: Token) -> Option<f64> {
    match token {
        Token::Number(value) => Some(value),
        Token::Command(_) => None,
    }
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
