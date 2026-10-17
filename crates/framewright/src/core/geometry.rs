//! Affine geometry and authored frame rates.
//!
//! Every value here is in source user units (pixels). Twips are converted at
//! the source boundary in [`crate::source::adapt`] and never travel further.

/// A 2D position in user units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    /// Horizontal position.
    pub x: f32,
    /// Vertical position.
    pub y: f32,
}

impl Point {
    /// Creates a point from its coordinates.
    #[inline]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// An axis-aligned rectangle in user units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x_min: f32,
    /// Top edge.
    pub y_min: f32,
    /// Right edge.
    pub x_max: f32,
    /// Bottom edge.
    pub y_max: f32,
}

impl Rect {
    /// Creates a rectangle from its edges.
    #[inline]
    pub const fn new(x_min: f32, y_min: f32, x_max: f32, y_max: f32) -> Self {
        Self {
            x_min,
            y_min,
            x_max,
            y_max,
        }
    }

    /// Returns the width of the rectangle.
    #[inline]
    pub fn width(self) -> f32 {
        self.x_max - self.x_min
    }

    /// Returns the height of the rectangle.
    #[inline]
    pub fn height(self) -> f32 {
        self.y_max - self.y_min
    }
}

/// A 2D affine transform, `x' = a*x + c*y + tx`, `y' = b*x + d*y + ty`.
///
/// This is the Flash/SVG coefficient order: `b` is the x-axis y component and
/// `c` is the y-axis x component.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix {
    /// Scale along x.
    pub a: f32,
    /// Rotation/skew of the x axis.
    pub b: f32,
    /// Rotation/skew of the y axis.
    pub c: f32,
    /// Scale along y.
    pub d: f32,
    /// Horizontal translation.
    pub tx: f32,
    /// Vertical translation.
    pub ty: f32,
}

impl Matrix {
    /// The identity transform.
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };
}

impl Default for Matrix {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// An authored frame rate kept as an exact rational number.
///
/// The source stores frame rates as an 8.8 fixed-point value, so the exact
/// representation is `numerator / 256`. Timelines keep the authored value and
/// never round it to a float.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRate {
    /// Frames per second numerator.
    pub numerator: u32,
    /// Frames per second denominator, never zero.
    pub denominator: u32,
}

impl FrameRate {
    /// Creates a frame rate from an exact ratio.
    ///
    /// # Panics
    ///
    /// Panics when `denominator` is zero.
    #[inline]
    pub const fn new(numerator: u32, denominator: u32) -> Self {
        assert!(denominator != 0, "a frame rate denominator is never zero");
        Self {
            numerator,
            denominator,
        }
    }

    /// Returns the frame rate as a float, for reporting only.
    #[inline]
    pub fn as_f32(self) -> f32 {
        self.numerator as f32 / self.denominator as f32
    }
}
