//! The tracked playground: verify a delivery, then mirror it.
//!
//! The playground is a Godot project that consumes exactly the delivered
//! `framewright/` tree. Nothing reaches it until every recorded file still matches
//! its hash and every delivered file is claimed by a record, so the playground can
//! never load a resource whose provenance the repository cannot explain.
//!
//! [`sync`] owns that verification and the mirroring; [`lock`] owns the tracked
//! `assets.lock.json` that records what the playground consumes.

pub mod lock;
pub mod sync;

pub use lock::{LOCK_NAME, LOCK_SCHEMA, Lock, LockInput};
pub use sync::{
    DEBUG_NAME, MIRROR_NAME, MirrorReport, SyncError, SyncReport, debug_files, delivered_files,
    load_records, mirror, sync, tree_files, verify,
};
