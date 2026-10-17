//! Ordered drawing paths distilled from decoded shapes.
//!
//! A shape becomes a list of drawing paths in the source's own order: within a
//! drawing layer the fills come first and then the strokes, and layers follow
//! each other in draw order, because a later layer paints over an earlier one.
//! That order is never re-sorted, and a hole is a second subpath of the same
//! fill style rather than a separate path.
//!
//! Twips become user units at this boundary and nowhere else. Every style
//! property the renderer can honor is carried through — gradient spread and
//! interpolation, stroke caps, joins, miter limit, scale mode, hinting, and the
//! fill winding rule. A style the model cannot represent is rejected with the
//! character it belongs to instead of being dropped.

mod paths;

use crate::core::color::Color;
use crate::core::geometry::{Matrix, Point, Rect};
use crate::core::ids::CharacterId;
use crate::render::{SvgBody, SvgOptions};
use crate::source::Error;

/// A decoded shape: its identity, its ordered drawing paths and its bounds.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    /// Library character id.
    pub id: CharacterId,
    /// Drawing paths in source order.
    pub paths: Vec<DrawPath>,
    /// Declared shape bounds in user units.
    pub bounds: Rect,
}

impl Shape {
    /// Distils one decoded source shape into ordered drawing paths.
    pub fn from_swf(shape: &swf::Shape) -> Result<Self, Error> {
        paths::from_swf(shape)
    }

    /// Renders this shape's drawing paths to an SVG body.
    ///
    /// A shape with no drawing paths renders to an empty body.
    pub fn to_svg(&self, options: SvgOptions) -> Result<SvgBody, Error> {
        crate::render::svg::body(self, &options)
    }
}

/// One paint operation over a traced outline.
#[derive(Clone, Debug, PartialEq)]
pub enum DrawPath {
    /// A filled outline.
    Fill {
        /// Fill style.
        style: FillStyle,
        /// The outline, in order.
        commands: Vec<Command>,
        /// Winding rule that decides what is inside the outline.
        winding: Winding,
    },
    /// A stroked outline.
    Stroke {
        /// Stroke style.
        style: StrokeStyle,
        /// The outline, in order.
        commands: Vec<Command>,
        /// Whether the source allows the renderer to close the outline.
        closed: bool,
    },
}

impl DrawPath {
    /// Returns the outline this path draws.
    #[inline]
    pub fn commands(&self) -> &[Command] {
        match self {
            Self::Fill { commands, .. } | Self::Stroke { commands, .. } => commands,
        }
    }
}

/// One outline operation, in user units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// Starts a new subpath.
    MoveTo(Point),
    /// Draws a straight segment.
    LineTo(Point),
    /// Draws a quadratic curve.
    Quadratic {
        /// Curve control point.
        control: Point,
        /// Curve end point.
        to: Point,
    },
    /// Draws a cubic curve.
    Cubic {
        /// First curve control point.
        control_a: Point,
        /// Second curve control point.
        control_b: Point,
        /// Curve end point.
        to: Point,
    },
}

impl Command {
    /// Returns the point the pen rests on after this command.
    #[inline]
    pub fn end_point(self) -> Point {
        match self {
            Self::MoveTo(point) | Self::LineTo(point) => point,
            Self::Quadratic { to, .. } | Self::Cubic { to, .. } => to,
        }
    }

    /// Returns every point this command references, control points included.
    pub fn points(self) -> impl Iterator<Item = Point> {
        let anchor = Point::new(0.0, 0.0);
        let (points, count) = match self {
            Self::MoveTo(point) | Self::LineTo(point) => ([point, anchor, anchor], 1),
            Self::Quadratic { control, to } => ([control, to, anchor], 2),
            Self::Cubic {
                control_a,
                control_b,
                to,
            } => ([control_a, control_b, to], 3),
        };
        points.into_iter().take(count)
    }
}

/// How a fill paints its outline.
#[derive(Clone, Debug, PartialEq)]
pub enum FillStyle {
    /// A solid color.
    Solid(Color),
    /// A linear gradient.
    Linear(Gradient),
    /// A radial gradient.
    Radial(Gradient),
    /// A radial gradient with a focal point.
    Focal {
        /// Gradient definition.
        gradient: Gradient,
        /// Focal point along the gradient axis; zero is the center.
        focal_point: f32,
    },
}

/// A gradient definition.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    /// Transform from the shape's user space into gradient space.
    pub matrix: Matrix,
    /// How the gradient behaves outside its stops.
    pub spread: Spread,
    /// Color space the gradient interpolates in.
    pub interpolation: Interpolation,
    /// Gradient stops in source order.
    pub stops: Vec<GradientStop>,
}

/// One gradient stop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    /// Position along the gradient, 0-255.
    pub ratio: u8,
    /// Color at this position.
    pub color: Color,
}

/// How a gradient behaves outside its stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spread {
    /// Clamp to the end stops.
    Pad,
    /// Mirror the gradient.
    Reflect,
    /// Repeat the gradient.
    Repeat,
}

/// The color space a gradient interpolates in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    /// Interpolate in sRGB.
    Rgb,
    /// Interpolate in linear RGB.
    LinearRgb,
}

/// The winding rule that decides the inside of a filled outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Winding {
    /// Count signed crossings; opposite subpaths cancel.
    NonZero,
    /// Count crossings; opposite subpaths punch holes.
    EvenOdd,
}

/// A stroke style.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeStyle {
    /// Stroke color.
    pub color: Color,
    /// Stroke width in user units, before any transform.
    pub width: f32,
    /// Shape of the stroke's start.
    pub start_cap: Cap,
    /// Shape of the stroke's end.
    pub end_cap: Cap,
    /// Shape of the stroke's joins.
    pub join: Join,
    /// Miter length limit, used only by the miter join.
    pub miter_limit: f32,
    /// Which axes scale the stroke width.
    pub scale_mode: ScaleMode,
    /// Whether the source asks for pixel-hinted strokes.
    pub hinting: bool,
}

/// A stroke line cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    /// Round cap.
    Round,
    /// No cap.
    None,
    /// Square cap.
    Square,
}

/// A stroke line join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    /// Round join.
    Round,
    /// Bevel join.
    Bevel,
    /// Miter join.
    Miter,
}

/// Which axes scale a stroke's width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleMode {
    /// The stroke keeps its width.
    None,
    /// Only horizontal scaling applies.
    Horizontal,
    /// Only vertical scaling applies.
    Vertical,
    /// Both axes scale the stroke.
    Both,
}
