//! Recognition of the authored clip-bound guides a map frame draws.
//!
//! A map source draws a rectangular frame around its own `MapMc` bounds so an
//! author can see the playfield. That frame is authored bookkeeping, not
//! artwork: the scene shows no such rectangle, and the clip rectangle travels
//! in the scene's `clip_rect` property instead.
//!
//! Recognition is geometric and structural. A shape qualifies as a guide when
//! its only painted layer is a solid fill, the fill draws a hollow frame —
//! exactly two closed contours, each anchored on a bounding box perimeter and
//! covering its own box's area — and one of the frame's rectangles, transformed
//! by the matrix it is placed under, covers the map's clip rectangle within a
//! tolerance proportional to the shorter clip side. A rotated or skewed
//! placement cannot describe an axis-aligned clip, so the same artwork under a
//! rotated matrix stays artwork.
//!
//! The decision depends on the accumulated matrix and on whether a mask covers
//! the placement, so it is taken per visited placement rather than per
//! character: the same shape that is a guide at the map's root is artwork when
//! it is drawn elsewhere, and a guide inside a clip-depth mask span is never
//! removed.
//!
//! # Per drawing path, not per shape
//!
//! The source paints one fill style's contours per drawing layer, and a frame
//! is one style holding both of its rectangles, so [`Frames`] recognizes each
//! drawing path of a shape on its own: a shape that paints artwork beside its
//! frame drops exactly the frame's path, keeps the artwork, and is then drawn —
//! and charged to the plan's extent — with the bounds of the artwork it has
//! left. A path whose fill is not one solid color, whose outline contains a
//! curve, whose contours are not all closed, or that traces anything but
//! exactly two nested rectangles is never a guide.
//!
//! # Units
//!
//! The recorded recognizer measures in twips, where its minimum perimeter band
//! of two twips is a tenth of a user unit and its clipping tolerance of one
//! unit is one user unit. This crate's model is in user units — the source
//! boundary converts twips once — so both floors are stated in the unit the
//! rest of the plan uses. Every remaining test is a ratio, an exact coordinate
//! comparison or a transformed-coverage comparison, none of which depends on
//! the unit.

use framewright::core::geometry::{Matrix, Point, Rect};
use framewright::shape::{Command, DrawPath, FillStyle, Shape};

/// The floor of the perimeter band a contour may deviate by, in user units.
///
/// The reference floor is two twips.
const MINIMUM_BAND: f32 = 0.1;

/// The perimeter band, as a fraction of a contour's shorter box side.
const BAND_FRACTION: f32 = 0.01;

/// The share of its bounding box a closed contour must at least cover.
///
/// A source rectangle can have tiny stepped edges, so a little less than the
/// whole box is still the authored rectangle.
const MINIMUM_AREA_RATIO: f32 = 0.98;

/// The share of its bounding box a closed contour may at most cover.
const MAXIMUM_AREA_RATIO: f32 = 1.02;

/// How far a guide's rectangle may miss the clip rectangle.
///
/// The allowance is proportional to the shorter clip side, so a larger
/// playfield tolerates proportionally more authoring slack, with a floor of
/// [`MINIMUM_COVERAGE_TOLERANCE`].
const COVERAGE_TOLERANCE: f32 = 0.005;

/// The smallest coverage tolerance, in user units.
const MINIMUM_COVERAGE_TOLERANCE: f32 = 1.0;

/// How far a matrix' rotation terms may differ from zero and still describe an
/// axis-aligned clip.
const ALIGNMENT_EPSILON: f32 = 1e-7;

/// One straight edge of a traced outline, in user units.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Edge {
    /// Point the edge starts at.
    start: Point,
    /// Point the edge ends at.
    end: Point,
}

/// The recognized guide geometry of one shape.
///
/// Recognition depends only on the shape, so a caller that draws the same shape
/// at many placements recognizes it once and asks [`Frames::dropped`] for every
/// placement.
#[derive(Clone, Debug, Default)]
pub(crate) struct Frames {
    /// Inner rectangle of each drawing path; `None` when the path is not a
    /// hollow rectangular frame.
    inner: Vec<Option<Rect>>,
}

impl Frames {
    /// Recognizes every hollow rectangular frame a shape draws.
    pub(crate) fn of(shape: &Shape) -> Self {
        Self {
            inner: shape.paths.iter().map(frame_rectangle).collect(),
        }
    }

    /// Returns the drawing paths this placement drops as a bounds guide.
    ///
    /// A placement drops nothing when a clip-depth mask covers it, because the
    /// covered artwork is clipped by another drawing rather than placed in the
    /// scene, and nothing when its accumulated matrix rotates or skews the
    /// frame, because a rotated frame cannot describe an axis-aligned clip.
    pub(crate) fn dropped(&self, matrix: Matrix, clip: Rect, allowed: bool) -> Vec<usize> {
        if !allowed || !axis_aligned(matrix) {
            return Vec::new();
        }
        let tolerance =
            (clip.width().min(clip.height()) * COVERAGE_TOLERANCE).max(MINIMUM_COVERAGE_TOLERANCE);
        self.inner
            .iter()
            .enumerate()
            .filter_map(|(index, inner)| {
                let inner = (*inner)?;
                let bounds = matrix.transform_rect(inner);
                let covers = bounds.x_min.is_finite()
                    && bounds.y_min.is_finite()
                    && bounds.width().is_finite()
                    && bounds.height().is_finite()
                    && bounds.width() > 0.0
                    && bounds.height() > 0.0
                    && bounds.x_min <= clip.x_min + tolerance
                    && bounds.y_min <= clip.y_min + tolerance
                    && bounds.x_max >= clip.x_max - tolerance
                    && bounds.y_max >= clip.y_max - tolerance;
                covers.then_some(index)
            })
            .collect()
    }
}

/// Returns the shape as it is drawn when `dropped` drawing paths are omitted.
///
/// The result carries the bounds of the artwork that is left, which is what the
/// plan charges to its extent and what the generated asset's view box uses.
/// `None` means the shape draws nothing at all once the guides are gone, so the
/// placement contributes no node.
pub(crate) fn without(shape: &Shape, dropped: &[usize]) -> Option<Shape> {
    let paths: Vec<DrawPath> = shape
        .paths
        .iter()
        .enumerate()
        .filter(|(index, _)| !dropped.contains(index))
        .map(|(_, path)| path.clone())
        .collect();
    if !paths.iter().any(|path| !path.commands().is_empty()) {
        return None;
    }
    let stroked = paths
        .iter()
        .any(|path| matches!(path, DrawPath::Stroke { commands, .. } if !commands.is_empty()));
    let bounds = if stroked {
        // A stroke is drawn with the shape's authored bounds, exactly as the
        // source declares them.
        shape.bounds
    } else {
        filled_bounds(&paths)
    };
    Some(Shape {
        id: shape.id,
        paths,
        bounds,
    })
}

/// Returns the bounds of every point the filled paths reference.
///
/// Control points count: the reference takes the extent of the traced outline,
/// and a curve's control point is part of the outline it describes.
fn filled_bounds(paths: &[DrawPath]) -> Rect {
    let mut bounds: Option<Rect> = None;
    for point in paths
        .iter()
        .filter(|path| matches!(path, DrawPath::Fill { .. }))
        .flat_map(|path| path.commands())
        .flat_map(|command| command.points())
    {
        bounds = Some(match bounds {
            Some(current) => Rect::new(
                current.x_min.min(point.x),
                current.y_min.min(point.y),
                current.x_max.max(point.x),
                current.y_max.max(point.y),
            ),
            None => Rect::new(point.x, point.y, point.x, point.y),
        });
    }
    bounds.unwrap_or_default()
}

/// Returns whether a matrix keeps axes axis-aligned.
///
/// A frame that is drawn under a rotation or a skew keeps its ratio of axes
/// only in the direction it was rotated into, which is not a rectangle the map
/// clip can be described by.
fn axis_aligned(matrix: Matrix) -> bool {
    (matrix.b.abs() < ALIGNMENT_EPSILON && matrix.c.abs() < ALIGNMENT_EPSILON)
        || (matrix.a.abs() < ALIGNMENT_EPSILON && matrix.d.abs() < ALIGNMENT_EPSILON)
}

/// Returns a drawing path's inner rectangle when it is a hollow frame.
fn frame_rectangle(path: &DrawPath) -> Option<Rect> {
    let DrawPath::Fill {
        style, commands, ..
    } = path
    else {
        return None;
    };
    if !matches!(style, FillStyle::Solid(_)) {
        return None;
    }
    let edges = straight_edges(commands)?;
    if edges.len() < 4 {
        return None;
    }
    let mut remaining = edges;
    let mut rectangles: Vec<Rect> = Vec::new();
    while !remaining.is_empty() {
        let mut contour = vec![remaining.remove(0)];
        loop {
            let last = contour[contour.len() - 1];
            if last.end == contour[0].start {
                break;
            }
            let matched = remaining.iter().position(|edge| edge.start == last.end)?;
            contour.push(remaining.remove(matched));
        }
        if contour.len() < 4 {
            return None;
        }
        let bounds = contour_bounds(&contour);
        if bounds.x_min == bounds.x_max || bounds.y_min == bounds.y_max {
            return None;
        }
        let band = ((bounds.x_max - bounds.x_min).min(bounds.y_max - bounds.y_min) * BAND_FRACTION)
            .max(MINIMUM_BAND);
        let perimeter = |point: Point| {
            (point.x - bounds.x_min)
                .abs()
                .min((point.x - bounds.x_max).abs())
                .min((point.y - bounds.y_min).abs())
                .min((point.y - bounds.y_max).abs())
                <= band
        };
        let anchored = contour
            .iter()
            .all(|edge| perimeter(edge.start) && perimeter(midpoint(edge.start, edge.end)));
        if !anchored {
            return None;
        }
        let area = (contour
            .iter()
            .map(|edge| edge.start.x * edge.end.y - edge.end.x * edge.start.y)
            .sum::<f32>()
            / 2.0)
            .abs();
        let ratio = area / (bounds.width() * bounds.height());
        if !(MINIMUM_AREA_RATIO..=MAXIMUM_AREA_RATIO).contains(&ratio) {
            return None;
        }
        rectangles.push(bounds);
        if rectangles.len() > 2 {
            return None;
        }
    }
    if rectangles.len() != 2 {
        return None;
    }
    rectangles.sort_by(|left, right| area_of(left).total_cmp(&area_of(right)));
    let (inner, outer) = (rectangles[0], rectangles[1]);
    // SWF shape fills use even-odd contours, so the winding of the two
    // rectangles does not decide which one is the hole.
    if outer.x_min < inner.x_min
        && outer.y_min < inner.y_min
        && outer.x_max > inner.x_max
        && outer.y_max > inner.y_max
    {
        Some(inner)
    } else {
        None
    }
}

/// Returns the straight edges of one outline, or `None` when it curves.
///
/// The reference rejects a curved outline outright instead of approximating it:
/// an authored bounds guide is a rectangle, and a curve means the path is
/// artwork that happens to be rectangular around the playfield.
fn straight_edges(commands: &[Command]) -> Option<Vec<Edge>> {
    let mut edges = Vec::new();
    let mut current: Option<Point> = None;
    for command in commands {
        match *command {
            Command::MoveTo(point) => current = Some(point),
            Command::LineTo(point) => {
                let start = current?;
                edges.push(Edge { start, end: point });
                current = Some(point);
            }
            Command::Quadratic { .. } | Command::Cubic { .. } => return None,
        }
    }
    Some(edges)
}

/// Returns the bounding box of one contour's anchors.
fn contour_bounds(contour: &[Edge]) -> Rect {
    let mut bounds = Rect::new(
        contour[0].start.x,
        contour[0].start.y,
        contour[0].start.x,
        contour[0].start.y,
    );
    for edge in contour {
        bounds = Rect::new(
            bounds.x_min.min(edge.start.x),
            bounds.y_min.min(edge.start.y),
            bounds.x_max.max(edge.start.x),
            bounds.y_max.max(edge.start.y),
        );
    }
    bounds
}

/// Returns the point halfway along an edge.
fn midpoint(start: Point, end: Point) -> Point {
    Point::new((start.x + end.x) / 2.0, (start.y + end.y) / 2.0)
}

/// Returns the area of a rectangle, for ordering two contours.
fn area_of(rect: &Rect) -> f32 {
    rect.width() * rect.height()
}
