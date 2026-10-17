//! Writes one synthetic source file for external verification tools.
//!
//! ```text
//! cargo run -p framewright --example write_fixture -- <out.swf>
//! ```
//!
//! The written source holds one shape drawn inside a stage that matches the
//! drawing bounds exactly, so a render of it can be compared against the SVG
//! this library emits for the same character without any framing difference.
//! The shape deliberately carries every rendering property the pipeline
//! supports: two drawing layers with overlapping fills, a hole, a linear
//! gradient with reflect spread and linear interpolation, a hairline stroke
//! with square caps and a miter join, and a translucent solid fill.
//!
//! Exits 0 after writing the file and printing its size, 2 on a usage error.

use std::process::ExitCode;

use framewright::fixtures::{
    Cap, Drawing, FillSpec, Interpolation, Join, Layer, Movie, PathOp, Rgba, Spread, StrokeSpec,
    SubPath, TagList, Transform, rectangle_ops,
};

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let Some(out) = arguments.next() else {
        eprintln!("usage: write_fixture <out.swf>");
        return ExitCode::from(2);
    };
    if let Some(unexpected) = arguments.next() {
        eprintln!("unexpected argument {unexpected:?}; usage: write_fixture <out.swf>");
        return ExitCode::from(2);
    }

    let drawing = fixture_drawing();
    let mut tags = TagList::new();
    tags.shape(1, &drawing).show_frame();
    let bytes = Movie::new()
        .version(13)
        .stage(0.0, 0.0, SIZE, SIZE)
        .frame_rate_bits(24 * 256)
        .frame_count(1)
        .tags(&tags)
        .build_cws();

    if let Err(error) = std::fs::write(&out, &bytes) {
        eprintln!("cannot write {out}: {error}");
        return ExitCode::FAILURE;
    }
    println!("{out}: 64x64 stage, shape 1, {} bytes", bytes.len());
    ExitCode::SUCCESS
}

/// The drawing the fixture stage is sized for.
const SIZE: f32 = 64.0;

fn fixture_drawing() -> Drawing {
    let mut hole = rectangle_ops(16.0, 16.0, 32.0, 32.0);
    // The inner outline runs the other way, so even-odd winding punches it out.
    hole.extend([
        PathOp::Move { x: 24.0, y: 24.0 },
        PathOp::Line { x: 24.0, y: 40.0 },
        PathOp::Line { x: 40.0, y: 40.0 },
        PathOp::Line { x: 40.0, y: 24.0 },
        PathOp::Line { x: 24.0, y: 24.0 },
    ]);
    Drawing::new(vec![
        Layer {
            fills: vec![FillSpec::Solid(Rgba::rgb(214, 40, 40))],
            strokes: Vec::new(),
            subpaths: vec![SubPath {
                fill: Some(1),
                stroke: None,
                ops: rectangle_ops(0.0, 0.0, SIZE, SIZE),
            }],
        },
        Layer {
            fills: vec![FillSpec::Linear {
                transform: Transform::scale(2.0, 2.0),
                spread: Spread::Reflect,
                interpolation: Interpolation::LinearRgb,
                stops: vec![
                    (0, Rgba::rgb(255, 255, 255)),
                    (
                        255,
                        Rgba {
                            r: 0,
                            g: 64,
                            b: 128,
                            a: 128,
                        },
                    ),
                ],
            }],
            strokes: vec![StrokeSpec {
                width: 0.05,
                color: Rgba::rgb(20, 20, 20),
                start_cap: Cap::Square,
                end_cap: Cap::Square,
                join: Join::Miter,
                miter_limit: 4.5,
                scale_x: false,
                scale_y: false,
                hinting: true,
                close: true,
            }],
            subpaths: vec![
                SubPath {
                    fill: Some(1),
                    stroke: None,
                    ops: hole,
                },
                SubPath {
                    fill: None,
                    stroke: Some(1),
                    ops: rectangle_ops(4.0, 4.0, 56.0, 56.0),
                },
            ],
        },
    ])
}
