//! Coverage for SVG symbol rendering.

use framewright::core::ids::CharacterId;
use framewright::fixtures::{
    Cap, Drawing, FillSpec, Interpolation, Join, Layer, Movie, PathOp, Rgba, Spread, StrokeSpec,
    SubPath, TagList, Transform, rectangle_ops,
};
use framewright::render::{SvgBody, SvgOptions};
use framewright::shape::Shape;
use framewright::source::{Definition, Document};

/// Decodes a document with a single shape and renders it.
fn render(drawing: &Drawing) -> SvgBody {
    render_with(drawing, SvgOptions::default())
}

fn render_with(drawing: &Drawing, options: SvgOptions) -> SvgBody {
    shape(drawing).to_svg(options).expect("the shape renders")
}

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

fn filled_rect(x: f32, y: f32, width: f32, height: f32) -> SubPath {
    SubPath {
        fill: Some(1),
        stroke: None,
        ops: rectangle_ops(x, y, width, height),
    }
}

#[test]
fn layered_fills_render_in_source_order() {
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
    let body = render(&drawing);
    assert_eq!(body.view_box, (0.0, 0.0, 15.0, 15.0));
    assert_eq!(
        body.body,
        concat!(
            "<path d=\"M0 0 L10 0 L10 10 L0 10 L0 0 Z\" fill=\"#ff0000\" fill-rule=\"evenodd\" />",
            "<path d=\"M5 5 L15 5 L15 15 L5 15 L5 5 Z\" fill=\"#0000ff\" fill-rule=\"evenodd\" />",
        )
    );
}

#[test]
fn the_elements_are_the_body_in_path_order() {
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
    let body = render(&drawing);
    // One element per drawing path, in path order, and the body is the
    // optional `<defs>` element followed by their concatenation: a reader gets
    // one path's markup, or a run of paths, without parsing the body back.
    assert!(body.defs.is_empty());
    assert_eq!(body.elements.len(), shape(&drawing).paths.len());
    assert_eq!(body.elements.concat(), body.body);
    assert!(
        body.elements[0].contains("fill=\"#ff0000\""),
        "{}",
        body.elements[0]
    );
    assert!(
        body.elements[1].contains("fill=\"#0000ff\""),
        "{}",
        body.elements[1]
    );

    // A definition the paths need travels ahead of them, so rebuilding the body
    // from the pieces is exactly the body the renderer wrote.
    let gradient = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Linear {
            transform: Transform::IDENTITY,
            spread: Spread::Pad,
            interpolation: Interpolation::Rgb,
            stops: vec![(0, Rgba::rgb(255, 255, 255)), (255, Rgba::rgb(0, 0, 0))],
        }],
        strokes: Vec::new(),
        subpaths: vec![filled_rect(0.0, 0.0, 8.0, 8.0)],
    }]);
    let rendered = render(&gradient);
    assert_eq!(
        format!("{}{}", rendered.defs, rendered.elements.concat()),
        rendered.body
    );
    assert!(rendered.defs.starts_with("<defs>") && rendered.defs.ends_with("</defs>"));
    assert!(
        rendered.elements[0].contains("url(#g0)"),
        "{}",
        rendered.elements[0]
    );
    assert_eq!(rendered.elements.len(), shape(&gradient).paths.len());

    // The rendered bytes are unchanged: the same drawing still renders the same
    // document, and that document is still the one its own elements rebuild.
    assert_eq!(body.document(), render(&drawing).document());
}

#[test]
fn a_hole_renders_as_one_path_with_two_subpaths() {
    let mut ops = rectangle_ops(0.0, 0.0, 20.0, 20.0);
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
    let body = render(&drawing);
    assert_eq!(
        body.body,
        concat!(
            "<path d=\"M0 0 L20 0 L20 20 L0 20 L0 0 Z M5 5 L5 15 L15 15 L15 5 L5 5 Z\" ",
            "fill=\"#000000\" fill-rule=\"evenodd\" />",
        )
    );
    assert!(
        !body.body.contains("<path d=\"M5 5\""),
        "the hole is one subpath"
    );
}

#[test]
fn nonzero_winding_is_carried_to_the_fill_rule() {
    let drawing =
        Drawing::solid_rect(Rgba::rgb(1, 2, 3), 0.0, 0.0, 4.0, 4.0).with_nonzero_winding();
    let body = render(&drawing);
    assert!(body.body.contains("fill-rule=\"nonzero\""), "{}", body.body);
}

#[test]
fn gradients_render_with_their_flags_and_stops() {
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Linear {
            transform: Transform::scale(2.0, 1.0),
            spread: Spread::Reflect,
            interpolation: Interpolation::LinearRgb,
            stops: vec![
                (0, Rgba::rgb(255, 255, 255)),
                (
                    255,
                    Rgba {
                        r: 0,
                        g: 0,
                        b: 0,
                        a: 128,
                    },
                ),
            ],
        }],
        strokes: Vec::new(),
        subpaths: vec![filled_rect(0.0, 0.0, 8.0, 8.0)],
    }]);
    let body = render(&drawing);
    assert_eq!(
        body.body,
        concat!(
            "<defs><linearGradient id=\"g0\" gradientUnits=\"userSpaceOnUse\" ",
            "gradientTransform=\"matrix(2 0 0 1 0 0)\" spreadMethod=\"reflect\" ",
            "color-interpolation=\"linearRGB\" x1=\"-819.2\" y1=\"0\" x2=\"819.2\" y2=\"0\">",
            "<stop offset=\"0%\" stop-color=\"#ffffff\" />",
            "<stop offset=\"100%\" stop-color=\"#000000\" stop-opacity=\"0.5019608\" />",
            "</linearGradient></defs>",
            "<path d=\"M0 0 L8 0 L8 8 L0 8 L0 0 Z\" fill=\"url(#g0)\" fill-rule=\"evenodd\" />",
        )
    );
}

#[test]
fn radial_and_focal_gradients_render_distinct_geometry() {
    let stops = vec![(0, Rgba::rgb(255, 0, 0)), (255, Rgba::rgb(0, 0, 255))];
    let radial = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Radial {
            transform: Transform::IDENTITY,
            spread: Spread::Repeat,
            interpolation: Interpolation::Rgb,
            stops: stops.clone(),
        }],
        strokes: Vec::new(),
        subpaths: vec![filled_rect(0.0, 0.0, 4.0, 4.0)],
    }]);
    let focal = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Focal {
            transform: Transform::IDENTITY,
            spread: Spread::Pad,
            interpolation: Interpolation::Rgb,
            stops,
            focal_point: 0.5,
        }],
        strokes: Vec::new(),
        subpaths: vec![filled_rect(0.0, 0.0, 4.0, 4.0)],
    }]);
    let radial = render(&radial);
    assert!(
        radial
            .body
            .contains("spreadMethod=\"repeat\" color-interpolation=\"sRGB\""),
        "{}",
        radial.body
    );
    assert!(
        radial.body.contains("cx=\"0\" cy=\"0\" r=\"819.2\">"),
        "{}",
        radial.body
    );
    let focal = render(&focal);
    assert!(
        focal
            .body
            .contains("cx=\"0\" cy=\"0\" r=\"819.2\" fx=\"409.6\" fy=\"0\">"),
        "{}",
        focal.body
    );
}

#[test]
fn hairlines_are_clamped_and_stroke_flags_are_written() {
    let stroke = StrokeSpec {
        width: 0.05,
        color: Rgba::rgb(10, 20, 30),
        start_cap: Cap::Square,
        end_cap: Cap::None,
        join: Join::Miter,
        miter_limit: 4.5,
        scale_x: false,
        scale_y: true,
        hinting: true,
        close: true,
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
    let body = render(&drawing);
    assert_eq!(
        body.body,
        concat!(
            "<path d=\"M0 0 L10 0\" fill=\"none\" stroke=\"#0a141e\" stroke-width=\"1\" ",
            "stroke-linecap=\"square\" stroke-linejoin=\"miter\" stroke-miterlimit=\"4.5\" ",
            "vector-effect=\"non-scaling-stroke\" />",
        )
    );
}

#[test]
fn a_minimum_width_above_the_authored_width_is_honored() {
    let drawing = Drawing::new(vec![Layer {
        fills: Vec::new(),
        strokes: vec![StrokeSpec::new(2.0, Rgba::rgb(0, 0, 0))],
        subpaths: vec![SubPath {
            fill: None,
            stroke: Some(1),
            ops: vec![
                PathOp::Move { x: 0.0, y: 0.0 },
                PathOp::Line { x: 4.0, y: 0.0 },
            ],
        }],
    }]);
    let body = render_with(
        &drawing,
        SvgOptions {
            minimum_stroke_width: 3.0,
        },
    );
    assert!(body.body.contains("stroke-width=\"3\""), "{}", body.body);
}

#[test]
fn alpha_is_written_as_opacity() {
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Solid(Rgba {
            r: 255,
            g: 0,
            b: 0,
            a: 128,
        })],
        strokes: vec![StrokeSpec {
            color: Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 64,
            },
            ..StrokeSpec::new(1.0, Rgba::rgb(0, 0, 0))
        }],
        subpaths: vec![SubPath {
            fill: Some(1),
            stroke: Some(1),
            ops: rectangle_ops(0.0, 0.0, 4.0, 4.0),
        }],
    }]);
    let body = render(&drawing);
    assert!(
        body.body.contains("fill-opacity=\"0.5019608\""),
        "{}",
        body.body
    );
    assert!(
        body.body.contains("stroke-opacity=\"0.2509804\""),
        "{}",
        body.body
    );
}

#[test]
fn rendering_is_deterministic() {
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Linear {
            transform: Transform::translate(1.5, -2.25),
            spread: Spread::Pad,
            interpolation: Interpolation::Rgb,
            stops: vec![(0, Rgba::rgb(1, 2, 3)), (200, Rgba::rgb(4, 5, 6))],
        }],
        strokes: Vec::new(),
        subpaths: vec![filled_rect(0.0, 0.0, 4.0, 4.0)],
    }]);
    let first = render(&drawing);
    let second = render(&drawing);
    assert_eq!(first, second);
    assert_eq!(
        first.document(),
        render(&drawing).document(),
        "a standalone document is byte-identical too"
    );
    assert!(
        first
            .document()
            .starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\"")
    );
}

#[test]
fn a_shape_without_paths_renders_nothing() {
    let body = render(&Drawing::default());
    assert_eq!(body.body, "");
    assert_eq!(body.view_box, (0.0, 0.0, 0.0, 0.0));
}

#[test]
fn unsupported_gradients_are_rejected() {
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Linear {
            transform: Transform::IDENTITY,
            spread: Spread::Pad,
            interpolation: Interpolation::Rgb,
            stops: vec![(0, Rgba::rgb(0, 0, 0))],
        }],
        strokes: Vec::new(),
        subpaths: vec![filled_rect(0.0, 0.0, 4.0, 4.0)],
    }]);
    // A gradient with a single stop still renders; the failure path is a
    // gradient the model cannot describe, which cannot be built by a source.
    assert!(render(&drawing).body.contains("<stop offset=\"0%\""));
    let mut shape = shape(&drawing);
    if let framewright::shape::DrawPath::Fill {
        style: framewright::shape::FillStyle::Linear(gradient),
        ..
    } = &mut shape.paths[0]
    {
        gradient.stops.clear();
    }
    let error = shape
        .to_svg(SvgOptions::default())
        .expect_err("a gradient without stops has no SVG representation");
    assert!(
        error.to_string().contains("gradient without stops"),
        "{error}"
    );
}
