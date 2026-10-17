//! The measurement layer: what a candidate is compared against, and which
//! recorded gate rejects it.
//!
//! Every image here is synthesized, so the tests say exactly how much error the
//! comparison is given and which metric it has to report. The one engine-backed
//! case skips itself unless `TDSHEEP_FORGE_GODOT_LIB` names a built library: it
//! is the only part that needs Godot, and it is the part that proves the dumps
//! the pipeline reads really come from the engine's own import.

use std::path::PathBuf;

use image::{Rgba, RgbaImage};
use tdsheep_forge::optimize::measure::{
    self, CoveragePlane, Gates, ImageError, ImageErrorReference, acceptable, image_error, resample,
    restore,
};

/// Builds an image of one color, with a transparent border.
fn bordered(size: u32, border: u32, color: [u8; 3]) -> RgbaImage {
    let mut image = RgbaImage::new(size, size);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let inside = (border..size - border).contains(&x) && (border..size - border).contains(&y);
        *pixel = if inside {
            Rgba([color[0], color[1], color[2], 255])
        } else {
            Rgba([0, 0, 0, 0])
        };
    }
    image
}

/// Prepares the reference of one image.
fn reference(image: &RgbaImage) -> ImageErrorReference {
    ImageErrorReference::new(image, None).expect("a reference is prepared")
}

/// Returns one measurement that sits inside every gate.
fn inside() -> ImageError {
    ImageError {
        rmse: 1.0,
        p99: 4.0,
        local_rmse: 2.0,
        alpha_rmse: 0.5,
        alpha_max: 1,
    }
}

#[test]
fn an_identical_candidate_measures_nothing() {
    let image = bordered(64, 8, [200, 40, 40]);
    let error = image_error(&reference(&image), &image);
    assert_eq!(error.rmse, 0.0);
    assert_eq!(error.p99, 0.0);
    assert_eq!(error.local_rmse, 0.0);
    assert_eq!(error.alpha_rmse, 0.0);
    assert_eq!(error.alpha_max, 0);
    assert!(acceptable(&error, &Gates::default(), false));
}

#[test]
fn color_under_fully_transparent_pixels_is_invisible() {
    let image = bordered(64, 8, [200, 40, 40]);
    let mut candidate = image.clone();
    for (x, y, pixel) in candidate.enumerate_pixels_mut() {
        if x < 8 && y < 8 {
            *pixel = Rgba([9, 250, 3, 0]);
        }
    }
    let error = image_error(&reference(&image), &candidate);
    assert_eq!(error.rmse, 0.0);
    assert_eq!(error.alpha_max, 0);
}

#[test]
fn every_recorded_gate_is_enforced_on_its_own() {
    let gates = Gates::default();
    assert!(acceptable(&inside(), &gates, false));
    for error in [
        ImageError {
            rmse: gates.rmse + 0.01,
            ..inside()
        },
        ImageError {
            p99: gates.p99 + 0.01,
            ..inside()
        },
        ImageError {
            local_rmse: gates.local_rmse + 0.01,
            ..inside()
        },
        ImageError {
            alpha_rmse: gates.alpha_rmse + 0.01,
            ..inside()
        },
    ] {
        assert!(!acceptable(&error, &gates, false), "{error:?}");
    }
}

#[test]
fn a_gate_boundary_is_inclusive() {
    let gates = Gates::default();
    let error = ImageError {
        rmse: gates.rmse,
        p99: gates.p99,
        local_rmse: gates.local_rmse,
        alpha_rmse: gates.alpha_rmse,
        alpha_max: gates.alpha_max,
    };
    assert!(acceptable(&error, &gates, false));
    assert!(acceptable(&error, &gates, true));
}

#[test]
fn the_coverage_limit_gates_only_a_compressed_candidate() {
    let gates = Gates::default();
    let error = ImageError {
        alpha_max: gates.alpha_max + 1,
        ..inside()
    };
    assert!(acceptable(&error, &gates, false));
    assert!(!acceptable(&error, &gates, true));
}

#[test]
fn a_lost_detail_reports_the_local_degradation() {
    // Half the artwork's resolution, drawn back at its own size: the edges lose
    // their crispness, which is what the local block metric exists to catch.
    let image = bordered(128, 8, [200, 40, 40]);
    let small = resample(&image, 64, 64, image::imageops::FilterType::Lanczos3);
    let restored = restore(&small, image.dimensions());
    let error = image_error(&reference(&image), &restored);
    assert!(!acceptable(&error, &Gates::default(), false));
    assert!(
        error.local_rmse > Gates::default().local_rmse,
        "local {} rmse {}",
        error.local_rmse,
        error.rmse
    );
}

#[test]
fn a_lost_coverage_reports_the_coverage_error() {
    let image = bordered(64, 8, [40, 40, 200]);
    let mut candidate = image.clone();
    for (x, y, pixel) in candidate.enumerate_pixels_mut() {
        if (24..40).contains(&x) && (24..40).contains(&y) {
            pixel.0[3] = 0;
        }
    }
    let error = image_error(&reference(&image), &candidate);
    assert!(!acceptable(&error, &Gates::default(), false));
    assert!(error.alpha_max > Gates::default().alpha_max, "{error:?}");
    assert!(error.alpha_rmse > Gates::default().alpha_rmse, "{error:?}");
}

#[test]
fn the_zoom_patches_recheck_the_magnified_detail() {
    // A small damaged area passes every global gate — it is a fraction of a
    // percent of the image and less than one local block — and fails the moment
    // it is magnified, which is what the patches are sampled for.
    let image = bordered(256, 8, [200, 200, 200]);
    let mut candidate = image.clone();
    for (x, y, pixel) in candidate.enumerate_pixels_mut() {
        if (80..82).contains(&x) && (80..82).contains(&y) {
            *pixel = Rgba([170, 170, 170, 255]);
        }
    }
    let prepared = reference(&image);
    let error = image_error(&prepared, &candidate);
    assert!(
        acceptable(&error, &Gates::default(), false),
        "the global gates were meant to pass: {error:?}"
    );
    let patches = prepared.patches(3.0);
    assert!(!patches.is_empty());
    let patch_error = patches.compare(&candidate).expect("the patches compare");
    assert!(
        !acceptable(&patch_error, &Gates::default(), false),
        "the magnified detail was meant to fail: {patch_error:?}"
    );
    // At no magnification there is nothing to re-check.
    assert!(prepared.patches(1.0).is_empty());
}

#[test]
fn resampling_keeps_color_out_of_transparent_pixels() {
    let image = bordered(64, 16, [255, 0, 0]);
    let resized = resample(&image, 32, 32, image::imageops::FilterType::Triangle);
    for (x, y, pixel) in resized.enumerate_pixels() {
        if pixel.0[3] == 0 {
            assert_eq!(
                pixel.0,
                [0, 0, 0, 0],
                "transparent pixel at {x},{y} carries color"
            );
        }
    }
}

#[test]
fn the_coverage_plane_reads_the_dump_it_is_written_as() {
    let image = bordered(32, 4, [10, 20, 30]);
    let plane = CoveragePlane::from_alpha(&image);
    assert_eq!(plane.dimensions(), (32, 32));
    assert_eq!(plane.get(0, 0), 0.0);
    assert_eq!(plane.get(16, 16), 1.0);
    assert_eq!(plane.bounding_box(0.0), Some([4, 4, 24, 24]));

    // The engine writes a coverage plane into the red channel of an eight-bit
    // image, which is the form the crop box is read back from.
    let dump = RgbaImage::from_fn(32, 32, |x, y| {
        let coverage = plane.get(x, y);
        Rgba([(coverage * 255.0) as u8, 0, 0, 255])
    });
    let read_back = CoveragePlane::from_dump(&dump);
    assert_eq!(read_back.get(0, 0), 0.0);
    assert_eq!(read_back.get(16, 16), 1.0);
    assert_eq!(read_back.bounding_box(0.0), Some([4, 4, 24, 24]));
}

#[test]
fn a_plane_that_measures_the_wrong_size_is_refused() {
    let image = bordered(16, 2, [1, 2, 3]);
    let plane = CoveragePlane::from_alpha(&bordered(8, 1, [1, 2, 3]));
    assert!(ImageErrorReference::new(&image, Some(&plane)).is_err());
    assert!(reference(&image).compare(&image, Some(&plane)).is_err());
}

/// Returns the engine tools, or nothing when no library was built.
///
/// The engine-backed cases are opt-in: they are the only ones that need Godot,
/// the extension library and a real import pass.
fn tools() -> Option<(tdsheep_forge::export::GodotTools, std::path::PathBuf)> {
    std::env::var_os("TDSHEEP_FORGE_GODOT_LIB")?;
    let tools = tdsheep_forge::export::preflight().ok()?;
    let directory = std::env::temp_dir().join(format!(
        "tdsheep-forge-optimize-measure-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).ok()?;
    Some((tools, directory))
}

#[test]
fn the_engine_measures_the_textures_it_imported() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    let project = directory.join("project");
    let pixels = directory.join("pixels");
    tdsheep_forge::export::host::create_measure_project(&project).expect("a project is created");
    std::fs::create_dir_all(&pixels).expect("the dump directory is created");
    let asset = tdsheep_forge::export::AssetSpec {
        key: String::from("fixture"),
        path: String::from("res://framewright/maps/m1/symbols/fixture.svg"),
        format: tdsheep_forge::export::AssetFormat::Svg,
        svg: String::from(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"12\" \
             viewBox=\"0 0 16 12\"><path d=\"M2 2 L14 2 L14 10 L2 10 Z\" fill=\"#3399ff\" /></svg>\n",
        ),
        raster: None,
        bounds: [0.0, 0.0, 16.0, 12.0],
        raster_scale: 1.0,
        coverage_color: None,
        compression: None,
    };
    tdsheep_forge::export::host::materialize_asset(&tools, &project, &asset)
        .expect("the asset is staged");
    let target = measure::MeasureTarget {
        path: asset.path.clone(),
        pixels: pixels.join("pixels.png"),
        coverage: pixels.join("coverage.png"),
        import: None,
    };
    let job = measure::MeasureJob {
        contract: measure::CONTRACT_VERSION,
        resource: String::from("m1"),
        project_dir: project.clone(),
        targets: vec![target.clone()],
    };
    let report = tdsheep_forge::export::host::measure(&tools, &project, &job)
        .expect("the engine measures the project");
    assert_eq!(report.assets.len(), 1);
    let measured = &report.assets[0];
    assert_eq!(measured.error, None);
    assert!(measured.width > 0 && measured.height > 0);
    assert!(measured.imported_bytes > 0, "{measured:?}");
    let image = image::open(&measured.pixels)
        .expect("the pixel dump decodes")
        .into_rgba8();
    assert_eq!(image.dimensions(), (measured.width, measured.height));
    let coverage = image::open(&measured.coverage)
        .expect("the coverage dump decodes")
        .into_rgba8();
    assert_eq!(coverage.dimensions(), (measured.width, measured.height));
    // The artwork is drawn inside its own view box, so the coverage plane has a
    // border of uncovered pixels around it.
    let plane = CoveragePlane::from_dump(&coverage);
    let covered = plane.bounding_box(0.0).expect("the plane holds coverage");
    assert!(
        covered[2] < measured.width && covered[3] < measured.height,
        "{covered:?}"
    );
}

/// Returns one job of the batch's wire form.
fn job(resource: &str, path: &str) -> measure::MeasureJob {
    measure::MeasureJob {
        contract: measure::CONTRACT_VERSION,
        resource: resource.to_string(),
        project_dir: PathBuf::from("/tmp/measure-project"),
        targets: vec![measure::MeasureTarget {
            path: path.to_string(),
            pixels: PathBuf::from("/tmp/pixels.png"),
            coverage: PathBuf::from("/tmp/coverage.png"),
            import: None,
        }],
    }
}

#[test]
fn the_measurement_batch_round_trips_through_its_wire_form() {
    // One barrier carries every map's jobs and one report answers each of them.
    let batch = measure::MeasureBatch {
        contract: measure::CONTRACT_VERSION,
        jobs: vec![
            job("m1", "res://framewright/maps/m1/symbols/a.svg"),
            job("m2", "res://framewright/maps/m2/symbols/b.png"),
        ],
    };
    let encoded = serde_json::to_string(&batch).expect("the batch encodes");
    let decoded: measure::MeasureBatch = serde_json::from_str(&encoded).expect("the batch decodes");
    assert_eq!(decoded, batch);

    let report = measure::MeasureBatchReport {
        contract: measure::CONTRACT_VERSION,
        reports: vec![measure::MeasureReport {
            contract: measure::CONTRACT_VERSION,
            resource: String::from("m1"),
            assets: vec![measure::MeasuredAsset {
                path: String::from("res://framewright/maps/m1/symbols/a.svg"),
                width: 16,
                height: 12,
                imported_bytes: 768,
                gpu_bytes: 768,
                pixels: PathBuf::from("/tmp/pixels.png"),
                coverage: PathBuf::from("/tmp/coverage.png"),
                error: None,
            }],
        }],
    };
    let encoded = serde_json::to_string(&report).expect("the report encodes");
    let decoded: measure::MeasureBatchReport =
        serde_json::from_str(&encoded).expect("the report decodes");
    assert_eq!(decoded, report);

    // A field the engine does not know, or a missing one, is a failure rather
    // than a job that quietly measured nothing.
    let unknown = encoded.replace("\"reports\"", "\"report\"");
    assert!(serde_json::from_str::<measure::MeasureBatchReport>(&unknown).is_err());
    let missing = encoded.replace("\"resource\":\"m1\",", "");
    assert!(serde_json::from_str::<measure::MeasureBatchReport>(&missing).is_err());
}
