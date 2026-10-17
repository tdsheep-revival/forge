//! Prints the compiled poses of one exported symbol.
//!
//! ```text
//! cargo run -p framewright --example poses -- \
//!     --swf <source.swf> --export <name> [--out <file>]
//! ```
//!
//! The report lists every direction, every action of that direction, and every
//! sampled tick with the source frame it selected plus the symbols drawn on it.
//! Exits 0 after writing the report, 2 on a usage error, and 1 when the source
//! cannot be compiled.

use std::fmt::Write as _;
use std::process::ExitCode;

use framewright::core::geometry::Matrix;
use framewright::source::Document;
use framewright::timeline::{Animation, Export};

fn main() -> ExitCode {
    let mut swf = None;
    let mut export = None;
    let mut out = None;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--swf" => swf = arguments.next(),
            "--export" => export = arguments.next(),
            "--out" => out = arguments.next(),
            other => {
                eprintln!("unexpected argument {other:?}");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(swf), Some(export)) = (swf, export) else {
        eprintln!("usage: poses --swf <source.swf> --export <name> [--out <file>]");
        return ExitCode::from(2);
    };

    match report(&swf, &export, out.as_deref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn report(swf: &str, export: &str, out: Option<&str>) -> Result<(), String> {
    let bytes = std::fs::read(swf).map_err(|error| format!("cannot read {swf}: {error}"))?;
    let document = Document::load(&bytes).map_err(|error| format!("{swf}: {error}"))?;
    let root = document
        .exports
        .iter()
        .find(|(name, _)| name.as_str() == export)
        .map(|(_, character)| *character)
        .ok_or_else(|| {
            let available: Vec<&str> = document.exports.keys().map(String::as_str).collect();
            format!("no exported symbol named {export:?}; exports: {available:?}")
        })?;
    let animation = framewright::timeline::compile(
        &document,
        &Export {
            root,
            sprite_fps: Default::default(),
        },
    )
    .map_err(|error| format!("{swf}: {error}"))?;

    let mut text = summary(&animation, export, root);
    for (index, direction) in animation.directions.iter().enumerate() {
        writeln!(
            text,
            "direction {index} {} {}",
            direction.name,
            matrix(&direction.matrix)
        )
        .expect("writing to a string cannot fail");
        for (action_name, action_index) in &direction.actions {
            let action = &animation.actions[*action_index];
            writeln!(
                text,
                "  action {action_name} frames {}..{} in={} out={}",
                action.range.start,
                action.range.end,
                action.range.len(),
                action.steps.len()
            )
            .expect("writing to a string cannot fail");
            for (step_index, step) in action.steps.iter().enumerate() {
                writeln!(
                    text,
                    "    step {step_index} frame {} symbols {}",
                    step.frame,
                    step.placements.len()
                )
                .expect("writing to a string cannot fail");
                for placement in &step.placements {
                    writeln!(
                        text,
                        "      {} {} {}",
                        animation.symbols[placement.symbol].key,
                        matrix(&placement.matrix),
                        match &placement.color {
                            Some(color) => format!("{:?}", color.multiply),
                            None => String::from("identity"),
                        }
                    )
                    .expect("writing to a string cannot fail");
                }
            }
        }
    }

    match out {
        Some(path) => {
            std::fs::write(path, &text).map_err(|error| format!("cannot write {path}: {error}"))?;
            println!(
                "{path}: {}",
                summary(&animation, export, root)
                    .lines()
                    .next()
                    .unwrap_or("")
            );
        }
        None => print!("{text}"),
    }
    Ok(())
}

/// One line describing the compiled animation, printed to stdout as well.
fn summary(
    animation: &Animation,
    export: &str,
    root: framewright::core::ids::CharacterId,
) -> String {
    format!(
        "export {export} character {root}: {} symbols, {} directions, {} actions, {} fps, bounds {}x{} at ({}, {}), root {}, steps [{}]\n",
        animation.symbols.len(),
        animation.directions.len(),
        animation.actions.len(),
        animation.fps.as_f32(),
        animation.bounds.width(),
        animation.bounds.height(),
        animation.bounds.x_min,
        animation.bounds.y_min,
        matrix(&animation.root.authored),
        animation
            .actions
            .iter()
            .map(|action| format!("{}:{}", action.name, action.steps.len()))
            .collect::<Vec<String>>()
            .join(","),
    )
}

/// A compact description of a transform.
fn matrix(matrix: &Matrix) -> String {
    format!(
        "[{} {} {} {} {} {}]",
        matrix.a, matrix.b, matrix.c, matrix.d, matrix.tx, matrix.ty
    )
}
