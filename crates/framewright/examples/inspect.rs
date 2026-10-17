//! Prints the structure of one decoded source document.
//!
//! ```text
//! cargo run -p framewright --example inspect -- <source.swf>
//! ```
//!
//! Exits 0 after listing the header, definitions and timelines, 2 on a usage
//! error, and 1 when the source is malformed or uses an unsupported feature.

use std::process::ExitCode;

use framewright::source::{Definition, Document, Timeline};

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let Some(path) = arguments.next() else {
        eprintln!("usage: inspect <source.swf>");
        return ExitCode::from(2);
    };
    if let Some(unexpected) = arguments.next() {
        eprintln!("unexpected argument {unexpected:?}; usage: inspect <source.swf>");
        return ExitCode::from(2);
    }

    match inspect(&path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn inspect(path: &str) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|error| format!("cannot read {path}: {error}"))?;
    let document = Document::load(&bytes).map_err(|error| format!("{path}: {error}"))?;

    let header = &document.header;
    println!("{path}");
    println!(
        "  header: version {} {:?}, stage {}x{} at ({}, {}), {} frames at {} fps",
        header.version,
        header.compression,
        header.stage.width(),
        header.stage.height(),
        header.stage.x_min,
        header.stage.y_min,
        header.frame_count,
        header.frame_rate.as_f32(),
    );
    if let Some(background) = document.background {
        println!("  background: {}", background.hex());
    }

    println!("  definitions: {}", document.definitions.len());
    for (character, definition) in &document.definitions {
        println!("    {character}: {}", describe_definition(definition));
    }

    println!("  exports: {}", document.exports.len());
    for (name, character) in &document.exports {
        println!("    {name} -> {character}");
    }

    println!("  timelines: {}", document.timelines.len());
    for (character, timeline) in &document.timelines {
        let role = if *character == document.root {
            "root"
        } else {
            "sprite"
        };
        println!(
            "    {character} ({role}): {}, {}",
            describe_timeline(timeline),
            describe_records(timeline),
        );
    }
    Ok(())
}

fn describe_definition(definition: &Definition) -> String {
    match definition {
        Definition::Shape(shape) => format!(
            "shape, bounds {}x{} at ({}, {})",
            shape.bounds.width(),
            shape.bounds.height(),
            shape.bounds.x_min,
            shape.bounds.y_min,
        ),
        Definition::Sprite(sprite) => format!("sprite, {} declared frames", sprite.frame_count),
        Definition::Bitmap(bitmap) => format!("bitmap, {:?}", bitmap.storage),
        Definition::Text(text) => format!(
            "text, bounds {}x{}",
            text.bounds.width(),
            text.bounds.height()
        ),
        Definition::Font(font) => format!("font, name {:?}", font.name),
    }
}

fn describe_timeline(timeline: &Timeline) -> String {
    format!(
        "{} frames, {} labels, {} abc bodies",
        timeline.frames.len(),
        timeline.labels.len(),
        timeline.abc.len(),
    )
}

fn describe_records(timeline: &Timeline) -> String {
    let records: usize = timeline
        .frames
        .iter()
        .map(|frame| frame.records.len())
        .sum();
    format!("{records} display records")
}
