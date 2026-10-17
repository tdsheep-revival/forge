//! Exact clock arithmetic for nested timelines.
//!
//! A child clip runs on its own clock: its frame is decided by how long it has
//! been placed and by the frame rate it was authored with, which may differ from
//! its parent's. Timelines are therefore evaluated at exact rational times
//! rather than at floats, so a nested clock cannot drift a frame away from the
//! authored pose.

use std::cmp::Ordering;

use crate::core::geometry::FrameRate;
use crate::source::Error;

/// An exact duration in seconds, as a reduced non-negative fraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Time {
    numerator: u128,
    denominator: u128,
}

impl Time {
    /// No elapsed time.
    pub const ZERO: Self = Self {
        numerator: 0,
        denominator: 1,
    };

    /// Creates a duration of whole frames at an exact rate.
    pub fn from_frames(frames: u64, rate: FrameRate) -> Result<Self, Error> {
        // seconds = frames / rate = frames * rate.denominator / rate.numerator
        let numerator = u128::from(frames)
            .checked_mul(u128::from(rate.denominator))
            .ok_or_else(overflow)?;
        Self::reduce(numerator, u128::from(rate.numerator))
    }

    /// Returns the sum of two durations.
    pub fn checked_add(self, other: Self) -> Result<Self, Error> {
        let left = self
            .numerator
            .checked_mul(other.denominator)
            .ok_or_else(overflow)?;
        let right = other
            .numerator
            .checked_mul(self.denominator)
            .ok_or_else(overflow)?;
        let numerator = left.checked_add(right).ok_or_else(overflow)?;
        let denominator = self
            .denominator
            .checked_mul(other.denominator)
            .ok_or_else(overflow)?;
        Self::reduce(numerator, denominator)
    }

    /// Returns the difference, saturating at zero like a clamped clock.
    pub fn saturating_subtract(self, other: Self) -> Result<Self, Error> {
        if self <= other {
            return Ok(Self::ZERO);
        }
        let left = self
            .numerator
            .checked_mul(other.denominator)
            .ok_or_else(overflow)?;
        let right = other
            .numerator
            .checked_mul(self.denominator)
            .ok_or_else(overflow)?;
        let numerator = left.checked_sub(right).ok_or_else(overflow)?;
        let denominator = self
            .denominator
            .checked_mul(other.denominator)
            .ok_or_else(overflow)?;
        Self::reduce(numerator, denominator)
    }

    /// Returns the number of whole frames this duration covers at a rate.
    pub fn frames_at(self, rate: FrameRate) -> Result<u64, Error> {
        let numerator = self
            .numerator
            .checked_mul(u128::from(rate.numerator))
            .ok_or_else(overflow)?;
        let denominator = self
            .denominator
            .checked_mul(u128::from(rate.denominator))
            .ok_or_else(overflow)?;
        let frames = numerator / denominator;
        u64::try_from(frames).map_err(|_| overflow())
    }

    /// Returns what is left of this duration after whole frames of a rate.
    pub fn fraction_at(self, rate: FrameRate) -> Result<Self, Error> {
        let whole = Self::from_frames(self.frames_at(rate)?, rate)?;
        self.saturating_subtract(whole)
    }

    /// Whether no time has elapsed.
    #[inline]
    pub fn is_zero(self) -> bool {
        self.numerator == 0
    }

    /// Rounds a fraction down to its reduced form.
    fn reduce(numerator: u128, denominator: u128) -> Result<Self, Error> {
        if denominator == 0 {
            return Err(overflow());
        }
        let divisor = greatest_common_divisor(numerator, denominator);
        Ok(Self {
            numerator: numerator / divisor,
            denominator: denominator / divisor,
        })
    }
}

impl Ord for Time {
    fn cmp(&self, other: &Self) -> Ordering {
        // Both denominators are positive, so cross-multiplication preserves the
        // order. Values in a timeline are far below the width where this could
        // overflow, and a saturated comparison still orders the two values
        // consistently.
        let left = self.numerator.saturating_mul(other.denominator);
        let right = other.numerator.saturating_mul(self.denominator);
        left.cmp(&right)
    }
}

impl PartialOrd for Time {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A position inside a timeline: whole frames plus the part of the next one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FramePosition {
    /// Zero-based frame the clock has reached.
    pub frame: u64,
    /// How far the clock has moved into the following frame.
    pub fraction: Time,
}

impl FramePosition {
    /// Returns the position a duration reaches at a rate.
    pub fn at(elapsed: Time, rate: FrameRate) -> Result<Self, Error> {
        Ok(Self {
            frame: elapsed.frames_at(rate)?,
            fraction: elapsed.fraction_at(rate)?,
        })
    }

    /// Returns the position `start + sample / sampling` measured in frames of
    /// `rate`.
    pub fn from_sample(
        start: u32,
        sample: u32,
        rate: FrameRate,
        sampling: FrameRate,
    ) -> Result<Self, Error> {
        let elapsed = Time::from_frames(u64::from(sample), sampling)?;
        let offset = elapsed.frames_at(rate)?;
        Ok(Self {
            frame: u64::from(start).checked_add(offset).ok_or_else(overflow)?,
            fraction: elapsed.fraction_at(rate)?,
        })
    }

    /// Returns this position as a duration at a rate.
    pub fn as_time(self, rate: FrameRate) -> Result<Time, Error> {
        Time::from_frames(self.frame, rate)?.checked_add(self.fraction)
    }

    /// Returns this position's index inside a timeline of `frames` frames,
    /// wrapping around the end for a looping clip.
    pub fn wrap(self, frames: usize) -> Result<usize, Error> {
        if frames == 0 {
            return Err(Error::malformed(
                "a timeline with no frames has no frame to show".to_string(),
                None,
            ));
        }
        Ok((self.frame % frames as u64) as usize)
    }
}

/// The failure a clock reports when its exact arithmetic cannot continue.
fn overflow() -> Error {
    Error::malformed(
        "the timeline clock is outside the range of exact rational arithmetic".to_string(),
        None,
    )
}

/// Returns the greatest common divisor of two values.
fn greatest_common_divisor(mut left: u128, mut right: u128) -> u128 {
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    left.max(1)
}
