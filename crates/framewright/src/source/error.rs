//! Failures raised while adapting a source document.

use std::fmt;

use crate::core::ids::{CharacterId, FrameIndex};

/// Why a source could not be adapted.
///
/// A malformed input is rejected as [`Error::Malformed`]; a well-formed source
/// that reaches a feature the converter does not implement is rejected as
/// [`Error::Unsupported`] and names the character, timeline and frame it became
/// reachable through, so the failure is actionable instead of silent.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The input is not a well-formed FWS/CWS document, or a tag body inside it
    /// could not be decoded.
    #[error("malformed SWF{}: {detail}", Offset(*offset))]
    Malformed {
        /// What went wrong.
        detail: String,
        /// Byte offset in the input the failure was detected at, when known.
        offset: Option<usize>,
    },

    /// The input uses a feature this converter does not implement.
    #[error("unsupported source feature {feature}{}", Location::new(*character, *frame))]
    Unsupported {
        /// The feature that is not implemented.
        feature: String,
        /// The character it is reachable through, when known.
        character: Option<CharacterId>,
        /// The frame it is reachable at, when known.
        frame: Option<FrameIndex>,
    },
}

impl Error {
    /// Creates a malformed-source failure.
    pub fn malformed(detail: impl Into<String>, offset: Option<usize>) -> Self {
        Self::Malformed {
            detail: detail.into(),
            offset,
        }
    }

    /// Creates an unsupported-feature failure.
    pub fn unsupported(
        feature: impl Into<String>,
        character: Option<CharacterId>,
        frame: Option<FrameIndex>,
    ) -> Self {
        Self::Unsupported {
            feature: feature.into(),
            character,
            frame,
        }
    }

    /// Fills in the character and frame a failure became reachable through.
    ///
    /// Locations already recorded on the error are kept.
    #[must_use]
    pub fn at(self, character: CharacterId, frame: FrameIndex) -> Self {
        match self {
            Self::Unsupported {
                feature,
                character: known_character,
                frame: known_frame,
            } => Self::Unsupported {
                feature,
                character: known_character.or(Some(character)),
                frame: known_frame.or(Some(frame)),
            },
            other => other,
        }
    }
}

impl From<swf::error::Error> for Error {
    fn from(error: swf::error::Error) -> Self {
        Self::malformed(error.to_string(), None)
    }
}

/// Renders ` at file offset 12` for failures with a known byte offset.
struct Offset(Option<usize>);

impl fmt::Display for Offset {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(offset) => write!(formatter, " at file offset {offset}"),
            None => Ok(()),
        }
    }
}

/// Renders `character 42 frame 7` for the errors that carry a location.
struct Location(Option<CharacterId>, Option<FrameIndex>);

impl Location {
    fn new(character: Option<CharacterId>, frame: Option<FrameIndex>) -> Self {
        Self(character, frame)
    }
}

impl fmt::Display for Location {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.0, self.1) {
            (Some(character), Some(frame)) => {
                write!(formatter, " (character {character}, frame {frame})")
            }
            (Some(character), None) => write!(formatter, " (character {character})"),
            (None, Some(frame)) => write!(formatter, " (frame {frame})"),
            (None, None) => Ok(()),
        }
    }
}
