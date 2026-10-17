//! Convert authored SWF resources into the delivered Godot resource tree.
//!
//! This application library reads the user-supplied manifest, selects the SWF
//! resources it names, compiles each one through [`framewright`] into an
//! animation bundle, and publishes one self-contained `framewright/` tree. It
//! never interprets a source format itself: decoding, timeline evaluation and
//! symbol markup belong to the library crate. What lives here is the decision of
//! *what* to convert, *how* the result is packed, and *where* it lands.
//!
//! The delivered runtime contract is the schema-4 animation package. Every
//! resource ships as `monsters/<resource-id>/animation.zip`, holding
//! `animation.json` plus the vector atlas pages it references as `zip://`
//! members, so a deployment copies one self-contained file per resource. The
//! package is assembled in [`delivery`] and is byte-deterministic: fixed ZIP
//! metadata, compact JSON with sorted keys, and content-addressed symbol
//! digests.
//!
//! Publication is staged. A resource that fails leaves the previously delivered
//! bundle in place, records its failure under `intermediate/failures/`, and the
//! run continues with every other resource before reporting a nonzero exit.
//!
//! Every conversion records what it was made from in [`build::provenance`], so a
//! later build reuses the resources whose inputs, compiler and delivered bytes are
//! unchanged instead of converting them again. [`playground`] verifies a delivery
//! against those records and mirrors it into the tracked Godot playground, so the
//! playground only ever consumes resources the repository can account for.

pub mod atlas;
pub mod build;
pub mod cli;
pub mod compile;
pub mod delivery;
pub mod export;
pub mod manifest;
pub mod optimize;
pub mod playground;
pub mod recipes;
pub(crate) mod wire;
