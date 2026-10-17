//! Coverage for ordered draw-path assembly.

use framewright::core::ids::CharacterId;
use framewright::fixtures::{
    Cap, Drawing, FillSpec, Interpolation, Join, Layer, Movie, PathOp, Rgba, Spread, StrokeSpec,
    SubPath, TagList, Transform, rectangle_ops,
};
use framewright::shape::{Command, DrawPath, FillStyle, Shape, Winding};
use framewright::source::{Definition, Document};

/// Decodes a document with a single shape and returns that shape.
fn shape(drawing: &Drawing) -> Shape {
    let mut tags = TagList::new();
    tags.shape(1, drawing).show_frame();
    let document =
        Document::load(&Movie::new().tags(&tags).build_fws()).expect("the fixture loads");
    match document.definition(CharacterId::new(1)) {
        Some(Definition::Shape(shape)) => shape.clone(),
        other => panic!("expected a shape definition, got {other:?}"),
    }
}

/// A filled rectangle subpath with one style.
fn filled_rect(x: f32, y: f32, width: f32, height: f32) -> SubPath {
    SubPath {
        fill: Some(1),
        stroke: None,
        ops: rectangle_ops(x, y, width, height),
    }
}

#[test]
fn layers_paint_in_source_order() {
    let drawing = Drawing::new(vec![
        Layer {
            fills: vec![FillSpec::Solid(Rgba::rgb(255, 0, 0))],
            strokes: Vec::new(),
            subpaths: vec![filled_rect(0.0, 0.0, 10.0, 10.0)],
        },
        Layer {
            fills: vec![FillSpec::Solid(Rgba::rgb(0, 0, 255))],
            strokes: Vec::new(),
            subpaths: vec![filled_rect(5.0, 5.0, 10.0, 10.0)],
        },
    ]);
    let shape = shape(&drawing);
    assert_eq!(shape.paths.len(), 2);
    let colors: Vec<Rgba> = shape
        .paths
        .iter()
        .map(|path| match path {
            DrawPath::Fill {
                style: FillStyle::Solid(color),
                ..
            } => Rgba {
                r: color.r,
                g: color.g,
                b: color.b,
                a: color.a,
            },
            other => panic!("expected a solid fill, got {other:?}"),
        })
        .collect();
    assert_eq!(colors, [Rgba::rgb(255, 0, 0), Rgba::rgb(0, 0, 255)]);
    assert_eq!(shape.bounds.x_max, 15.0);
    assert_eq!(shape.bounds.y_max, 15.0);
}

#[test]
fn strokes_follow_fills_within_a_layer() {
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Solid(Rgba::rgb(10, 20, 30))],
        strokes: vec![StrokeSpec::new(2.0, Rgba::rgb(200, 100, 50))],
        subpaths: vec![SubPath {
            fill: Some(1),
            stroke: Some(1),
            ops: rectangle_ops(0.0, 0.0, 4.0, 4.0),
        }],
    }]);
    let shape = shape(&drawing);
    assert!(matches!(shape.paths[0], DrawPath::Fill { .. }));
    assert!(matches!(shape.paths[1], DrawPath::Stroke { .. }));
    assert_eq!(shape.paths[0].commands().len(), 5);
}

#[test]
fn a_hole_stays_one_fill_path() {
    let mut ops = rectangle_ops(0.0, 0.0, 20.0, 20.0);
    // An inner outline drawn the other way around.
    ops.extend([
        PathOp::Move { x: 5.0, y: 5.0 },
        PathOp::Line { x: 5.0, y: 15.0 },
        PathOp::Line { x: 15.0, y: 15.0 },
        PathOp::Line { x: 15.0, y: 5.0 },
        PathOp::Line { x: 5.0, y: 5.0 },
    ]);
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Solid(Rgba::rgb(0, 0, 0))],
        strokes: Vec::new(),
        subpaths: vec![SubPath {
            fill: Some(1),
            stroke: None,
            ops,
        }],
    }]);
    let shape = shape(&drawing);
    assert_eq!(shape.paths.len(), 1);
    let moves = shape.paths[0]
        .commands()
        .iter()
        .filter(|command| matches!(command, Command::MoveTo(_)))
        .count();
    assert_eq!(moves, 2, "the hole is a second subpath of the same fill");
}

#[test]
fn gradient_flags_survive_decode() {
    let stops = vec![
        (0, Rgba::rgb(255, 255, 255)),
        (128, Rgba::rgb(128, 128, 128)),
        (255, Rgba::rgb(0, 0, 0)),
    ];
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Linear {
            transform: Transform::scale(2.0, 0.5),
            spread: Spread::Reflect,
            interpolation: Interpolation::LinearRgb,
            stops: stops.clone(),
        }],
        strokes: Vec::new(),
        subpaths: vec![filled_rect(0.0, 0.0, 8.0, 8.0)],
    }]);
    let shape = shape(&drawing);
    match &shape.paths[0] {
        DrawPath::Fill {
            style: FillStyle::Linear(gradient),
            ..
        } => {
            assert_eq!(gradient.spread, framewright::shape::Spread::Reflect);
            assert_eq!(
                gradient.interpolation,
                framewright::shape::Interpolation::LinearRgb
            );
            assert_eq!(gradient.matrix.a, 2.0);
            assert_eq!(gradient.matrix.d, 0.5);
            assert_eq!(gradient.stops.len(), 3);
            assert_eq!(gradient.stops[0].ratio, 0);
            assert_eq!(gradient.stops[2].color.r, 0);
            assert_eq!(gradient.stops[2].ratio, 255);
        }
        other => panic!("expected a linear gradient, got {other:?}"),
    }
}

#[test]
fn focal_gradients_keep_their_focal_point() {
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Focal {
            transform: Transform::IDENTITY,
            spread: Spread::Pad,
            interpolation: Interpolation::Rgb,
            stops: vec![(0, Rgba::rgb(255, 255, 255)), (255, Rgba::rgb(0, 0, 0))],
            focal_point: 0.5,
        }],
        strokes: Vec::new(),
        subpaths: vec![filled_rect(0.0, 0.0, 8.0, 8.0)],
    }]);
    let shape = shape(&drawing);
    match &shape.paths[0] {
        DrawPath::Fill {
            style: FillStyle::Focal { focal_point, .. },
            ..
        } => assert_eq!(*focal_point, 0.5),
        other => panic!("expected a focal gradient, got {other:?}"),
    }
}

#[test]
fn stroke_flags_survive_decode() {
    let stroke = StrokeSpec {
        width: 2.5,
        color: Rgba {
            r: 8,
            g: 16,
            b: 32,
            a: 128,
        },
        start_cap: Cap::Square,
        end_cap: Cap::None,
        join: Join::Miter,
        miter_limit: 4.5,
        scale_x: false,
        scale_y: false,
        hinting: true,
        close: false,
    };
    let drawing = Drawing::new(vec![Layer {
        fills: Vec::new(),
        strokes: vec![stroke],
        subpaths: vec![SubPath {
            fill: None,
            stroke: Some(1),
            ops: vec![
                PathOp::Move { x: 0.0, y: 0.0 },
                PathOp::Line { x: 10.0, y: 0.0 },
            ],
        }],
    }]);
    let shape = shape(&drawing);
    match &shape.paths[0] {
        DrawPath::Stroke {
            style,
            commands,
            closed,
        } => {
            assert_eq!(style.width, 2.5);
            assert_eq!(style.color.a, 128);
            assert_eq!(style.start_cap, framewright::shape::Cap::Square);
            assert_eq!(style.end_cap, framewright::shape::Cap::None);
            assert_eq!(style.join, framewright::shape::Join::Miter);
            assert_eq!(style.miter_limit, 4.5);
            assert_eq!(style.scale_mode, framewright::shape::ScaleMode::None);
            assert!(style.hinting);
            assert!(!closed, "a stroke with NO_CLOSE stays open");
            assert_eq!(commands.len(), 2);
        }
        other => panic!("expected a stroke, got {other:?}"),
    }
}

#[test]
fn stroke_scale_modes_survive_decode() {
    let stroke = |scale_x: bool, scale_y: bool| StrokeSpec {
        scale_x,
        scale_y,
        ..StrokeSpec::new(1.0, Rgba::rgb(1, 2, 3))
    };
    for (scale_x, scale_y, expected) in [
        (true, true, framewright::shape::ScaleMode::Both),
        (true, false, framewright::shape::ScaleMode::Horizontal),
        (false, true, framewright::shape::ScaleMode::Vertical),
        (false, false, framewright::shape::ScaleMode::None),
    ] {
        let drawing = Drawing::new(vec![Layer {
            fills: Vec::new(),
            strokes: vec![stroke(scale_x, scale_y)],
            subpaths: vec![SubPath {
                fill: None,
                stroke: Some(1),
                ops: vec![
                    PathOp::Move { x: 0.0, y: 0.0 },
                    PathOp::Line { x: 4.0, y: 0.0 },
                ],
            }],
        }]);
        let shape = shape(&drawing);
        match &shape.paths[0] {
            DrawPath::Stroke { style, .. } => assert_eq!(style.scale_mode, expected),
            other => panic!("expected a stroke, got {other:?}"),
        }
    }
}

#[test]
fn winding_rule_survives_decode() {
    let even_odd = Drawing::solid_rect(Rgba::rgb(0, 0, 0), 0.0, 0.0, 4.0, 4.0);
    let nonzero =
        Drawing::solid_rect(Rgba::rgb(0, 0, 0), 0.0, 0.0, 4.0, 4.0).with_nonzero_winding();
    for (drawing, expected) in [(even_odd, Winding::EvenOdd), (nonzero, Winding::NonZero)] {
        let shape = shape(&drawing);
        match &shape.paths[0] {
            DrawPath::Fill { winding, .. } => assert_eq!(*winding, expected),
            other => panic!("expected a fill, got {other:?}"),
        }
    }
}

#[test]
fn curves_keep_their_control_points() {
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Solid(Rgba::rgb(0, 0, 0))],
        strokes: Vec::new(),
        subpaths: vec![SubPath {
            fill: Some(1),
            stroke: None,
            ops: vec![
                PathOp::Move { x: 0.0, y: 0.0 },
                PathOp::Curve {
                    cx: 5.0,
                    cy: 0.0,
                    x: 10.0,
                    y: 0.0,
                },
                PathOp::Line { x: 0.0, y: 0.0 },
            ],
        }],
    }]);
    let shape = shape(&drawing);
    match shape.paths[0].commands() {
        [
            Command::MoveTo(_),
            Command::Quadratic { control, to },
            Command::LineTo(_),
        ] => {
            assert_eq!(control.x, 5.0);
            assert_eq!(control.y, 0.0);
            assert_eq!(to.x, 10.0);
        }
        other => panic!("expected a quadratic curve, got {other:?}"),
    }
}

#[test]
fn a_layer_that_drops_active_line_styles_is_rejected() {
    // The pinned converter keeps one pending path per style of the current
    // layer, so a new style list that no longer holds the active stroke would
    // index past its list. That is rejected with the character, never a panic.
    let drawing = Drawing::new(vec![
        Layer {
            fills: vec![FillSpec::Solid(Rgba::rgb(9, 9, 9))],
            strokes: vec![StrokeSpec::new(1.0, Rgba::rgb(0, 0, 0))],
            subpaths: vec![SubPath {
                fill: None,
                stroke: Some(1),
                ops: vec![
                    PathOp::Move { x: 0.0, y: 0.0 },
                    PathOp::Line { x: 8.0, y: 0.0 },
                ],
            }],
        },
        Layer {
            fills: vec![FillSpec::Solid(Rgba::rgb(1, 2, 3))],
            strokes: Vec::new(),
            subpaths: vec![filled_rect(0.0, 0.0, 4.0, 4.0)],
        },
    ]);
    let mut tags = TagList::new();
    tags.shape(5, &drawing).show_frame();
    let error = Document::load(&Movie::new().tags(&tags).build_fws())
        .expect_err("the style lists cannot resolve the active stroke");
    assert!(error.to_string().contains("style reference"), "{error}");
    assert!(error.to_string().contains("character 5"), "{error}");
}

#[test]
fn bitmap_fills_are_explicitly_unsupported() {
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Bitmap {
            character: 9,
            repeating: true,
            smoothed: true,
        }],
        strokes: Vec::new(),
        subpaths: vec![filled_rect(0.0, 0.0, 4.0, 4.0)],
    }]);
    let mut tags = TagList::new();
    tags.shape(4, &drawing).show_frame();
    let error = Document::load(&Movie::new().tags(&tags).build_fws())
        .expect_err("bitmap fills have no vector representation");
    assert!(error.to_string().contains("bitmap fill"), "{error}");
    assert!(error.to_string().contains("character 4"), "{error}");
}
