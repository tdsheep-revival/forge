//! Structural recognition of the authored ActionScript the pipeline depends on.
//!
//! The recorded sources carry two pieces of authored ActionScript that the
//! converter reads as metadata: the map root class's `frame1` literal bounds
//! assignments, and Adobe Animate's generated terminal walk-loop control frame
//! script. Both are recognized over Ruffle's decoded AVM2 model and instruction
//! stream — never by matching identifier substrings in raw bytes — so a
//! misleading identifier (a class named like an export, a method named
//! `frame<N>`) cannot be mistaken for the real thing.

mod bounds;
mod control;

pub use bounds::root_bounds;
pub use control::terminal_walk_control;
use swf::avm2::read::Reader;
use swf::avm2::types::{AbcFile, ConstantPool, Index, Multiname, Op};
use swf::extensions::ReadSwfExt;

use crate::source::{AbcBody, Error};

/// Decodes one retained ABC payload into Ruffle's owned model.
///
/// A payload that cannot be decoded is a hard failure: a malformed payload in a
/// reachable frame is never silently skipped.
pub(crate) fn decode(body: &AbcBody) -> Result<AbcFile, Error> {
    let mut reader = Reader::new(&body.bytes);
    reader.read().map_err(|error| {
        Error::malformed(
            format!(
                "ABC payload on frame {} could not be decoded: {error}",
                body.frame
            ),
            None,
        )
    })
}

/// Decodes every instruction of a method body's code.
///
/// The code bytes are read through Ruffle's own instruction reader, so the
/// recognizers below see decoded operations and their constant-pool indexes
/// instead of raw bytes.
pub(crate) fn decode_ops(code: &[u8]) -> Result<Vec<Op>, Error> {
    let mut reader = Reader::new(code);
    let mut ops = Vec::new();
    while !reader.as_slice().is_empty() {
        let op = reader
            .read_op()
            .map_err(|error| Error::malformed(format!("invalid ABC instruction: {error}"), None))?;
        ops.push(op);
    }
    Ok(ops)
}

/// Returns the string table entry an index names, or the empty string.
///
/// An absent or unlifted index yields the empty name, matching the recorded
/// reader's benign default.
pub(crate) fn string(pool: &ConstantPool, index: Index<String>) -> String {
    let position = index.as_u30() as usize;
    if position == 0 {
        return String::new();
    }
    match pool.strings.get(position - 1) {
        Some(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        None => String::new(),
    }
}

/// Returns the local name of a multiname table entry.
///
/// Multinames that carry no static local name (late-bound and `TypeName` forms)
/// yield the empty string, matching the recorded reader.
pub(crate) fn local_name(pool: &ConstantPool, index: Index<Multiname>) -> String {
    let position = index.as_u30() as usize;
    if position == 0 {
        return String::new();
    }
    let Some(entry) = pool.multinames.get(position - 1) else {
        return String::new();
    };
    let name = match entry {
        Multiname::QName { name, .. }
        | Multiname::QNameA { name, .. }
        | Multiname::RTQName { name }
        | Multiname::RTQNameA { name }
        | Multiname::Multiname { name, .. }
        | Multiname::MultinameA { name, .. } => *name,
        Multiname::RTQNameL
        | Multiname::RTQNameLA
        | Multiname::MultinameL { .. }
        | Multiname::MultinameLA { .. }
        | Multiname::TypeName { .. } => return String::new(),
    };
    string(pool, name)
}
