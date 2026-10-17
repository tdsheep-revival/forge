//! Scratch diagnosis: re-rendered against resampled density candidates.
//!
//! Not a committed test. It stages one asset and one reduced copy, then compares
//! both the engine's re-rendered reduction and an in-process resample of the
//! reference with the same gates, so the difference between the two candidate
//! constructions can be read off directly.

use image::imageops::FilterType;
use tdsheep_forge::export::{AssetFormat, AssetSpec, GodotTools, host};
use tdsheep_forge::optimize::measure::{self, CoveragePlane, Gates};

fn resized(svg: &str, factor: f64) -> String {
    let header = tdsheep_forge::optimize::svg_header(svg).expect("a generated document");
    tdsheep_forge::optimize::rewrite_svg(
        svg,
        header.view,
        (f64::from(header.width) * factor) as f32,
        (f64::from(header.height) * factor) as f32,
    )
    .expect("a rewritten document")
}

#[test]
fn scratch_candidates() {
    let Some(path) = std::env::var_os("TDSHEEP_SCRATCH_SVG") else {
        return;
    };
    if std::env::var_os("TDSHEEP_FORGE_GODOT_LIB").is_none() {
        return;
    }
    let directory = std::env::temp_dir().join("tdsheep-forge-scratch-candidates");
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("a directory");
    let tools: GodotTools = tdsheep_forge::export::preflight().expect("the tools");
    let svg = std::fs::read_to_string(&path).expect("the asset is readable");
    let header = tdsheep_forge::optimize::svg_header(&svg).expect("a generated document");
    let project = directory.join("project");
    host::create_measure_project(&project).expect("a project");
    let pixels = directory.join("pixels");
    std::fs::create_dir_all(&pixels).expect("a dump directory");

    let mut targets = Vec::new();
    for (name, factor) in [("reference", 1.0), ("reduced", 0.75)] {
        let markup = if factor == 1.0 {
            svg.clone()
        } else {
            resized(&svg, factor)
        };
        let path = format!("res://framewright/maps/m1/symbols/{name}.svg");
        host::materialize_asset(
            &tools,
            &project,
            &AssetSpec {
                key: name.to_string(),
                path: path.clone(),
                format: AssetFormat::Svg,
                svg: markup,
                raster: None,
                bounds: [
                    f64::from(header.view[0]),
                    f64::from(header.view[1]),
                    f64::from(header.view[2]),
                    f64::from(header.view[3]),
                ],
                raster_scale: 2.0,
                coverage_color: None,
                compression: None,
            },
        )
        .expect("the asset is staged");
        targets.push(measure::MeasureTarget {
            path,
            pixels: pixels.join(format!("{name}-pixels.png")),
            coverage: pixels.join(format!("{name}-coverage.png")),
            import: None,
        });
    }
    let job = measure::MeasureJob {
        contract: measure::CONTRACT_VERSION,
        resource: String::from("m1"),
        project_dir: project.clone(),
        targets,
    };
    let report = host::measure(&tools, &project, &job).expect("the engine measures");
    let mut images = Vec::new();
    for measured in &report.assets {
        println!("{}: {}x{}", measured.path, measured.width, measured.height);
        images.push((
            image::open(&measured.pixels).expect("a dump").into_rgba8(),
            image::open(&measured.coverage)
                .expect("a dump")
                .into_rgba8(),
        ));
    }
    let reference = measure::ImageErrorReference::new(
        &images[0].0,
        Some(&CoveragePlane::from_dump(&images[0].1)),
    )
    .expect("a reference");
    let gates = Gates::default();
    for (name, factor) in [
        ("engine-rendered", 0.75),
        ("resampled", 0.75),
        ("resampled-half", 0.5),
    ] {
        let (source, filter) = if name == "engine-rendered" {
            (images[1].0.clone(), None)
        } else {
            let (width, height) = reference.dimensions();
            (
                measure::resample(
                    reference.pixels(),
                    (f64::from(width) * factor).round() as u32,
                    (f64::from(height) * factor).round() as u32,
                    FilterType::Lanczos3,
                ),
                Some(factor),
            )
        };
        let filter = filter.unwrap_or(factor);
        let restored = measure::restore(&source, reference.dimensions());
        let plane = CoveragePlane::from_alpha(&restored);
        let error = reference
            .compare(&restored, Some(&plane))
            .expect("a comparison");
        let patches = reference.patches(3.0 / 2.0);
        let patch = if patches.is_empty() {
            None
        } else {
            Some(patches.compare(&restored).expect("patches"))
        };
        println!(
            "{name} ({filter}): rmse {:.3} p99 {:.3} local {:.3} alpha_rmse {:.3} alpha_max {} -> global {} patches {}",
            error.rmse,
            error.p99,
            error.local_rmse,
            error.alpha_rmse,
            error.alpha_max,
            measure::acceptable(&error, &gates, false),
            patch
                .as_ref()
                .is_none_or(|patch| measure::acceptable(patch, &gates, false))
        );
    }
}
