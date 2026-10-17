//! Source identities: library characters, display-list depths, frame indexes.
//!
//! All three are `#[repr(transparent)]` newtypes over their wire-integer type,
//! so an id, a depth and a frame index cannot be mixed up at a call site.

use std::fmt;

macro_rules! identity {
    ($(#[$meta:meta])* $name:ident, $inner:ty) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(transparent)]
        pub struct $name($inner);

        impl $name {
            /// Wraps a wire value.
            #[inline]
            pub const fn new(value: $inner) -> Self {
                Self(value)
            }

            /// Returns the wire value.
            #[inline]
            pub const fn get(self) -> $inner {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(formatter, "{}", self.0)
            }
        }
    };
}

identity!(
    /// A library character id: the identity a definition is registered under.
    ///
    /// Source ids are 1-based. [`CharacterId::ROOT`] is reserved for the main
    /// movie timeline, which has no library identity of its own.
    CharacterId,
    u16
);

impl CharacterId {
    /// The key of the main movie timeline in [`crate::source::Document::timelines`].
    pub const ROOT: Self = Self(0);
}

identity!(
    /// A display-list depth: the stacking slot an instance occupies.
    Depth,
    u16
);

identity!(
    /// A zero-based index into an authored timeline.
    ///
    /// Frames are zero-based everywhere in the model; one-based numbers appear
    /// only where an authored name or a user-facing argument carries them.
    FrameIndex,
    u32
);
