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

impl Matrix {
    /// Returns the transform with its scale removed.
    ///
    /// Registration, rotation and skew are preserved, and the translation is
    /// kept: that translation is part of the source's registration. A
    /// degenerate transform, which has no orientation to preserve, is returned
    /// unchanged.
    pub fn without_scale(self) -> Self {
        let scale_x = self.a.hypot(self.b);
        if scale_x < EPSILON {
            return self;
        }
        let scale_y = (self.a * self.d - self.b * self.c) / scale_x;
        if scale_y.abs() < EPSILON {
            return self;
        }
        let rotation = self.b.atan2(self.a);
        let shear = (self.a * self.c + self.b * self.d) / (scale_x * scale_y);
        let unit_y = if scale_y < 0.0 { -1.0 } else { 1.0 };
        let cosine = rotation.cos();
        let sine = rotation.sin();
        let sheared_y = shear * unit_y;
        Self {
            a: cosine,
            b: sine,
            c: cosine * sheared_y - sine * unit_y,
            d: sine * sheared_y + cosine * unit_y,
            tx: self.tx,
            ty: self.ty,
        }
    }
}

/// Compares two coordinates with the tolerance the source pipeline uses.
const EPSILON: f32 = 1e-7;

impl Matrix {
    /// Returns `self(child(point))`, the composition a parent applies to a child.
    pub fn multiply(self, child: Self) -> Self {
        Self {
            a: self.a * child.a + self.c * child.b,
            b: self.b * child.a + self.d * child.b,
            c: self.a * child.c + self.c * child.d,
            d: self.b * child.c + self.d * child.d,
            tx: self.a * child.tx + self.c * child.ty + self.tx,
            ty: self.b * child.tx + self.d * child.ty + self.ty,
        }
    }

    /// Transforms a point.
    #[inline]
    pub fn transform_point(self, point: Point) -> Point {
        Point::new(
            self.a * point.x + self.c * point.y + self.tx,
            self.b * point.x + self.d * point.y + self.ty,
        )
    }

    /// Transforms a rectangle into the axis-aligned box that contains it.
    pub fn transform_rect(self, rect: Rect) -> Rect {
        let corners = [
            self.transform_point(Point::new(rect.x_min, rect.y_min)),
            self.transform_point(Point::new(rect.x_max, rect.y_min)),
            self.transform_point(Point::new(rect.x_min, rect.y_max)),
            self.transform_point(Point::new(rect.x_max, rect.y_max)),
        ];
        let mut transformed = Rect::new(corners[0].x, corners[0].y, corners[0].x, corners[0].y);
        for corner in corners {
            transformed.x_min = transformed.x_min.min(corner.x);
            transformed.y_min = transformed.y_min.min(corner.y);
            transformed.x_max = transformed.x_max.max(corner.x);
            transformed.y_max = transformed.y_max.max(corner.y);
        }
        transformed
    }

    /// Returns a translation.
    pub const fn translation(tx: f32, ty: f32) -> Self {
        Self {
            tx,
            ty,
            ..Self::IDENTITY
        }
    }
}

impl Rect {
    /// Returns the smallest rectangle containing both.
    pub fn union(self, other: Self) -> Self {
        Self::new(
            self.x_min.min(other.x_min),
            self.y_min.min(other.y_min),
            self.x_max.max(other.x_max),
            self.y_max.max(other.y_max),
        )
    }

    /// Returns the rectangle grown by a margin on each axis.
    pub fn expanded(self, horizontal: f32, vertical: f32) -> Self {
        Self::new(
            self.x_min - horizontal,
            self.y_min - vertical,
            self.x_max + horizontal,
            self.y_max + vertical,
        )
    }
}

impl FrameRate {
    /// Returns the later of two rates.
    pub fn max(self, other: Self) -> Self {
        if self.as_f64() >= other.as_f64() {
            self
        } else {
            other
        }
    }

    /// Returns the rate as a float, for reporting and comparisons.
    #[inline]
    pub fn as_f64(self) -> f64 {
        f64::from(self.numerator) / f64::from(self.denominator)
    }

    /// Parses a textual frame rate such as `24` or `23.976`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (numerator, denominator) = match text.split_once('.') {
            None => (text.parse::<u32>().ok()?, 1u32),
            Some((whole, fraction)) if !fraction.is_empty() => {
                let digits = fraction.len() as u32;
                let scale = 10u32.checked_pow(digits)?;
                let whole = whole.parse::<u32>().ok()?;
                (
                    whole.checked_mul(scale)? + fraction.parse::<u32>().ok()?,
                    scale,
                )
            }
            Some(_) => (text.trim_end_matches('.').parse::<u32>().ok()?, 1u32),
        };
        (denominator != 0).then_some(Self {
            numerator,
            denominator,
        })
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
