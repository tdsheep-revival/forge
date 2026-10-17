//! Prints the structure of one decoded source document.
//!
//! ```text
//! cargo run -p framewright --example inspect -- <source.swf> [--shape <character>]
//!     [--export <name>]
//! ```
//!
//! `--shape` also lists one shape's ordered drawing operations, and `--export`
//! prints the bounds and the terminal walk control a symbol's authored script
//! carries.
//!
//! Exits 0 after listing the header, definitions and timelines, 2 on a usage
//! error, and 1 when the source is malformed or uses an unsupported feature.

use std::process::ExitCode;

use framewright::core::ids::CharacterId;
use framewright::shape::{Command, DrawPath, FillStyle, Gradient};
use framewright::source::{Definition, Document, Timeline};
use framewright::timeline::selection;

fn main() -> ExitCode {
    let mut path = None;
    let mut shape = None;
    let mut export = None;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--shape" => match arguments.next().map(|value| value.parse()) {
                Some(Ok(character)) => shape = Some(CharacterId::new(character)),
                _ => {
                    eprintln!("--shape needs a character id");
                    return ExitCode::from(2);
                }
            },
            "--export" => match arguments.next() {
                Some(name) => export = Some(name),
                None => {
                    eprintln!("--export needs an export name");
                    return ExitCode::from(2);
                }
            },
            _ if path.is_none() => path = Some(argument),
            other => {
                eprintln!("unexpected argument {other:?}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(path) = path else {
        eprintln!("usage: inspect <source.swf> [--shape <character>] [--export <name>]");
        return ExitCode::from(2);
    };

    match inspect(&path, shape, export.as_deref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn inspect(path: &str, shape: Option<CharacterId>, export: Option<&str>) -> Result<(), String> {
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

    if let Some(character) = shape {
        match document.definition(character) {
            Some(Definition::Shape(shape)) => describe_shape(character, shape),
            Some(other) => println!("  {character}: {}", describe_definition(other)),
            None => {
                return Err(format!("{path}: no definition for character {character}"));
            }
        }
    }

    if let Some(name) = export {
        describe_export(&document, name)?;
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

/// Lists one shape's ordered drawing operations.
fn describe_shape(character: CharacterId, shape: &framewright::shape::Shape) {
    println!(
        "  shape {character}: {} drawing paths, bounds {}x{} at ({}, {})",
        shape.paths.len(),
        shape.bounds.width(),
        shape.bounds.height(),
        shape.bounds.x_min,
        shape.bounds.y_min,
    );
    for (index, path) in shape.paths.iter().enumerate() {
        let outline = describe_outline(path.commands());
        match path {
            DrawPath::Fill { style, winding, .. } => println!(
                "    {index}: fill [{}] {winding:?}, {outline}",
                describe_fill(style)
            ),
            DrawPath::Stroke {
                style,
                closed,
                commands,
            } => println!(
                concat!(
                    "    {}: stroke [solid {} width {}, {:?}/{:?} cap, {:?} join {} miter, ",
                    "scale {:?}, hinted = {}, {}], {}",
                ),
                index,
                style.color.hex(),
                style.width,
                style.start_cap,
                style.end_cap,
                style.join,
                style.miter_limit,
                style.scale_mode,
                style.hinting,
                if *closed { "closed" } else { "open" },
                describe_outline(commands),
            ),
        }
    }
}

fn describe_fill(style: &FillStyle) -> String {
    match style {
        FillStyle::Solid(color) => format!("solid {}", color.hex()),
        FillStyle::Linear(gradient) => format!("linear {}", describe_gradient(gradient)),
        FillStyle::Radial(gradient) => format!("radial {}", describe_gradient(gradient)),
        FillStyle::Focal {
            gradient,
            focal_point,
        } => format!("focal {focal_point} {}", describe_gradient(gradient)),
    }
}

fn describe_gradient(gradient: &Gradient) -> String {
    format!(
        "{} stops, {:?} spread, {:?} interpolation",
        gradient.stops.len(),
        gradient.spread,
        gradient.interpolation,
    )
}

fn describe_outline(commands: &[Command]) -> String {
    let subpaths = commands
        .iter()
        .filter(|command| matches!(command, Command::MoveTo(_)))
        .count();
    format!("{} commands in {subpaths} subpaths", commands.len())
}

/// Prints what an exported symbol's authored script records.
fn describe_export(document: &Document, name: &str) -> Result<(), String> {
    let character = document
        .exports
        .iter()
        .find(|(export, _)| export.as_str() == name)
        .map(|(_, character)| *character)
        .ok_or_else(|| {
            let available: Vec<&str> = document.exports.keys().map(String::as_str).collect();
            format!("no exported symbol named {name:?}; exports: {available:?}")
        })?;
    println!("  export {name} -> {character}");
    match framewright::script::root_bounds(document, character) {
        Ok(Some(bounds)) => println!(
            "    bounds {}x{} at ({}, {})",
            bounds.width(),
            bounds.height(),
            bounds.x_min,
            bounds.y_min
        ),
        Ok(None) => println!("    bounds: none recorded"),
        Err(error) => println!("    bounds: {error}"),
    }
    for (label, clip) in walk_clips(document, character) {
        let ranges = selection::action_ranges(document, clip)
            .map_err(|error| format!("character {clip}: {error}"))?;
        match ranges.iter().find(|range| range.action == "walk") {
            Some(walk) => match framewright::script::terminal_walk_control(
                document,
                clip,
                walk.range.end,
                walk.range.start,
                &walk.source_label,
            ) {
                Ok(control) => println!(
                    "    direction {label} terminal walk control: {control} (clip {clip}, frame {})",
                    walk.range.end.get()
                ),
                Err(error) => println!("    direction {label} terminal walk control: {error}"),
            },
            None => println!("    direction {label}: no walk action"),
        }
    }
    Ok(())
}

/// Returns the animated clip each direction of an export selects.
fn walk_clips(document: &Document, root: CharacterId) -> Vec<(String, CharacterId)> {
    let Ok((selector, _)) = selection::find_selector(document, root) else {
        return Vec::new();
    };
    selection::DIRECTION_LABELS
        .iter()
        .filter_map(|label| {
            selection::direction_sprite(document, selector, label)
                .ok()
                .map(|(clip, _)| ((*label).to_string(), clip))
        })
        .collect()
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
