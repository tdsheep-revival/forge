//! Writes one shape of a source document as a standalone SVG file.
//!
//! ```text
//! cargo run -p framewright --example export-symbol -- \
//!     --swf <source.swf> --shape <character> --out <file.svg>
//! ```
//!
//! Exits 0 after writing the file, 2 on a usage error, and 1 when the source
//! cannot be decoded or the character is not a shape.

use std::process::ExitCode;

use framewright::core::ids::CharacterId;
use framewright::render::SvgOptions;
use framewright::source::{Definition, Document};

fn main() -> ExitCode {
    let mut swf = None;
    let mut character = None;
    let mut out = None;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--swf" => swf = arguments.next(),
            "--out" => out = arguments.next(),
            "--shape" => match arguments.next().map(|value| value.parse()) {
                Some(Ok(id)) => character = Some(CharacterId::new(id)),
                _ => {
                    eprintln!("--shape needs a character id");
                    return ExitCode::from(2);
                }
            },
            other => {
                eprintln!("unexpected argument {other:?}");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(swf), Some(character), Some(out)) = (swf, character, out) else {
        eprintln!("usage: export-symbol --swf <source.swf> --shape <character> --out <file.svg>");
        return ExitCode::from(2);
    };

    match export(&swf, character, &out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn export(swf: &str, character: CharacterId, out: &str) -> Result<(), String> {
    let bytes = std::fs::read(swf).map_err(|error| format!("cannot read {swf}: {error}"))?;
    let document = Document::load(&bytes).map_err(|error| format!("{swf}: {error}"))?;
    let Some(Definition::Shape(shape)) = document.definition(character) else {
        return Err(format!("{swf}: character {character} is not a shape"));
    };
    let body = shape
        .to_svg(SvgOptions::default())
        .map_err(|error| format!("{swf}: {error}"))?;
    std::fs::write(out, body.document()).map_err(|error| format!("cannot write {out}: {error}"))?;
    let (x, y, width, height) = body.view_box;
    println!(
        "{out}: {} drawing paths, view box {width}x{height} at ({x}, {y})",
        shape.paths.len()
    );
    Ok(())
}
