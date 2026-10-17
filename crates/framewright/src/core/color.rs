//! Colors and Flash color transforms.

/// An RGBA color with 8-bit channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Alpha channel; 255 is opaque.
    pub a: u8,
}

impl Color {
    /// Creates a color from its channels.
    #[inline]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Returns the color as `#rrggbb`, ignoring alpha.
    #[inline]
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// A Flash color transform: `out = channel * multiply + offset`.
///
/// Multipliers keep the source convention of signed fractions, and offsets keep
/// the source convention of signed 8-bit channel additions (`-255..=255`).
/// Consumers that need normalized offsets divide by 255.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorTransform {
    /// Multipliers in RGBA order.
    pub multiply: [f32; 4],
    /// Additions in RGBA order, in 8-bit channel units.
    pub offset: [f32; 4],
}

impl ColorTransform {
    /// A transform that leaves every channel unchanged.
    pub const IDENTITY: Self = Self {
        multiply: [1.0; 4],
        offset: [0.0; 4],
    };
}

impl Default for ColorTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}
