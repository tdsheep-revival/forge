//! Strict container framing for FWS/CWS sources.
//!
//! Upstream's decoder is deliberately forgiving: it warns about a declared
//! length that does not match the decoded payload, and it ignores bytes after
//! the `End` tag. A converter that silently accepts a truncated or over-long
//! source would derive wrong artwork from it, so every source is framed here
//! before it reaches the decoder:
//!
//! * the signature is `FWS` or `CWS`;
//! * the version is one Adobe has assigned;
//! * the declared uncompressed length matches the decoded payload exactly;
//! * a `CWS` payload is a single complete zlib stream with no trailing bytes;
//! * the tag stream ends with an `End` tag and has no trailing bytes.
//!
//! A `CWS` payload is inflated here and handed to the decoder as an equivalent
//! `FWS` stream, so the decoder parses exactly the bytes that were framed, and
//! the payload is inflated once.

use std::borrow::Cow;

use flate2::{Decompress, FlushDecompress, Status};
use swf::TagCode;
use swf::read::Reader;

use super::Compression;
use super::error::Error;

/// Length of the SWF file header: signature, version, declared length.
const FILE_HEADER_LEN: usize = 8;

/// Smallest possible body: the stage rectangle, the frame rate and the frame
/// count. Anything shorter cannot be a document.
const MIN_BODY_LEN: usize = 5;

/// Highest SWF version Adobe has assigned, so a wild byte cannot pass as one.
const MAX_VERSION: u8 = 43;

/// Upper bound on a decompressed payload, matching the decoder's own cap.
/// A wild declared length cannot make the process allocate without bound.
const MAX_BODY_LEN: u32 = 128 * 1024 * 1024;

/// A framed source: the compression of the input file and an equivalent stream
/// the decoder can parse.
pub(crate) struct Container<'a> {
    /// The compression the input file used.
    pub(crate) compression: Compression,
    /// The SWF version.
    pub(crate) version: u8,
    /// `FWS` bytes: the input itself, or the inflated `CWS` payload.
    pub(crate) bytes: Cow<'a, [u8]>,
}

/// Validates the file header and inflates a compressed payload.
pub(crate) fn normalize(bytes: &[u8]) -> Result<Container<'_>, Error> {
    if bytes.len() < FILE_HEADER_LEN {
        return Err(Error::malformed(
            format!(
                "file is {} bytes, shorter than the 8-byte SWF file header",
                bytes.len()
            ),
            Some(bytes.len()),
        ));
    }

    let signature = &bytes[..3];
    if signature != b"FWS" && signature != b"CWS" && signature != b"ZWS" {
        return Err(Error::malformed(
            format!(
                "signature {:?} is not FWS or CWS",
                String::from_utf8_lossy(signature)
            ),
            Some(0),
        ));
    }

    let version = bytes[3];
    if version == 0 || version > MAX_VERSION {
        return Err(Error::malformed(
            format!("SWF version {version} is outside the supported range 1..={MAX_VERSION}"),
            Some(3),
        ));
    }

    let declared = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if declared > MAX_BODY_LEN + FILE_HEADER_LEN as u32 {
        return Err(Error::malformed(
            format!("declared length {declared} exceeds the supported maximum"),
            Some(4),
        ));
    }

    match &bytes[..3] {
        b"FWS" => {
            check_length(declared as usize, bytes.len())?;
            Ok(Container {
                compression: Compression::None,
                version,
                bytes: Cow::Borrowed(bytes),
            })
        }
        b"CWS" => {
            if (declared as usize) < FILE_HEADER_LEN + MIN_BODY_LEN {
                return Err(Error::malformed(
                    format!("declared length {declared} is too small to be an SWF body"),
                    Some(4),
                ));
            }
            let body_len = declared as usize - FILE_HEADER_LEN;
            let mut normalized = Vec::with_capacity(FILE_HEADER_LEN + body_len);
            normalized.extend_from_slice(b"FWS");
            normalized.push(version);
            normalized.extend_from_slice(&declared.to_le_bytes());
            inflate_into(&mut normalized, &bytes[FILE_HEADER_LEN..], body_len)?;
            check_length(declared as usize, normalized.len())?;
            Ok(Container {
                compression: Compression::Zlib,
                version,
                bytes: Cow::Owned(normalized),
            })
        }
        b"ZWS" => Err(Error::unsupported(
            "LZMA-compressed (ZWS) sources",
            None,
            None,
        )),
        _ => unreachable!("the signature was checked above"),
    }
}

/// Checks the tag stream for a terminating `End` tag and for trailing bytes.
pub(crate) fn check_tag_stream(data: &[u8], version: u8) -> Result<(), Error> {
    let mut reader = Reader::new(data, version);
    loop {
        let consumed = data.len() - reader.get_ref().len();
        if reader.get_ref().is_empty() {
            return Err(Error::malformed(
                "tag stream ends without an End tag",
                Some(consumed),
            ));
        }
        let (tag_code, length) = reader.read_tag_code_and_length()?;
        let remaining = reader.get_ref();
        if remaining.len() < length {
            return Err(Error::malformed(
                format!(
                    "tag {tag_code} declares {length} bytes but only {} remain",
                    remaining.len()
                ),
                Some(consumed),
            ));
        }
        *reader.get_mut() = &remaining[length..];
        if TagCode::from_u16(tag_code) == Some(TagCode::End) {
            let trailing = reader.get_ref().len();
            if trailing != 0 {
                return Err(Error::malformed(
                    format!("{trailing} trailing bytes after the End tag"),
                    Some(data.len() - trailing),
                ));
            }
            return Ok(());
        }
    }
}

/// Inflates a single complete zlib stream onto the end of `sink`.
fn inflate_into(sink: &mut Vec<u8>, payload: &[u8], body_len: usize) -> Result<(), Error> {
    let target_len = FILE_HEADER_LEN + body_len;
    debug_assert_eq!(sink.len(), FILE_HEADER_LEN, "sink starts after the header");

    let mut decompressor = Decompress::new(true);
    let mut consumed = 0usize;
    loop {
        if sink.len() == sink.capacity() {
            sink.reserve(sink.capacity().min(1024 * 1024));
        }
        let input_before = decompressor.total_in();
        let status = decompressor
            .decompress_vec(&payload[consumed..], sink, FlushDecompress::None)
            .map_err(|error| {
                Error::malformed(
                    format!("zlib payload is not decodable: {error}"),
                    Some(FILE_HEADER_LEN + consumed),
                )
            })?;
        let progressed = decompressor.total_in() != input_before;
        consumed = decompressor.total_in() as usize;

        if sink.len() > target_len {
            return Err(Error::malformed(
                format!("zlib payload decodes to more than the declared {body_len} body bytes"),
                Some(FILE_HEADER_LEN),
            ));
        }

        match status {
            Status::StreamEnd => break,
            Status::Ok | Status::BufError => {
                if consumed == payload.len() {
                    return Err(Error::malformed(
                        "zlib payload ends before the declared length",
                        Some(FILE_HEADER_LEN + consumed),
                    ));
                }
                if !progressed {
                    return Err(Error::malformed(
                        "zlib payload makes no progress",
                        Some(FILE_HEADER_LEN + consumed),
                    ));
                }
            }
        }
    }

    if consumed != payload.len() {
        return Err(Error::malformed(
            format!(
                "{} trailing bytes after the zlib stream",
                payload.len() - consumed
            ),
            Some(FILE_HEADER_LEN + consumed),
        ));
    }
    Ok(())
}

/// Compares the declared uncompressed length against the decoded length.
fn check_length(declared: usize, decoded: usize) -> Result<(), Error> {
    if declared != decoded {
        return Err(Error::malformed(
            format!("length mismatch: header says {declared}, decoded length is {decoded}"),
            Some(4),
        ));
    }
    Ok(())
}
