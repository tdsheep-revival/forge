//! Reference render oracle: draw one authored pose with Ruffle's player stack
//! and compare renders.
//!
//! The oracle answers whether the SVG this repository emits depicts the picture
//! the authored source presents. It is never a delivery step, never a
//! dependency of `framewright` or `tdsheep-forge`, and it is the only place the
//! player stack is linked. See `docs/ruffle.md`.

pub mod capture;
pub mod compare;
pub mod harness;

/// The Ruffle revision every capture is pinned to, recorded in its sidecar.
///
/// This must match the pin in the workspace manifest; a test fails when the two
/// drift apart.
pub const RUFFLE_REVISION: &str = "387ea68a46891b28e1579bc53725263396b4be38";
