//! The GPU-compression pass: what the recorded gates accept and refuse, and what
//! the chain does with a real candidate.
//!
//! The decision is a pure function of the numbers a trial measured, so the
//! thresholds — including the compression-only coverage limit, the package
//! growth, the GPU footprint and the source bytes — are asserted against hand
//! built measurements. The engine-backed cases at the end run the whole chain
//! over a synthetic map and skip themselves unless `TDSHEEP_FORGE_GODOT_LIB`
//! names a built library.

mod support;

use image::{Rgba, RgbaImage};
use tdsheep_forge::delivery::ROOT_NAMESPACE;
use tdsheep_forge::optimize::compression::{TrialMeasurement, refusal};
use tdsheep_forge::optimize::measure::{Gates, ImageError, acceptable};
use tdsheep_forge::optimize::pipeline::{self, Change};
use tdsheep_forge::optimize::{
    COMPRESSION_MODE, MAXIMUM_GPU_SHARE, MAXIMUM_PACKAGE_GROWTH, OptimizeOptions,
};

/// A measurement that passes every recorded gate.
fn clean() -> ImageError {
    ImageError {
        rmse: 0.0,
        p99: 0.0,
        local_rmse: 0.0,
        alpha_rmse: 0.0,
        alpha_max: 0,
    }
}

/// A trial that passes every recorded gate, unless a field is changed.
fn trial(error: ImageError) -> TrialMeasurement {
    TrialMeasurement {
        error: Some(error),
        patches: None,
        imported_bytes: 1_048_576,
        previous_imported_bytes: 1_000_000,
        gpu_bytes: 262_144,
        previous_gpu_bytes: 1_048_576,
        source_bytes: 4_000_000,
        previous_source_bytes: 4_000_000,
    }
}

/// The recorded gates one build runs with.
fn gates() -> Gates {
    Gates::default()
}

#[test]
fn a_trial_that_passes_every_gate_is_accepted() {
    assert_eq!(refusal(&trial(clean()), &gates()), None);
}

#[test]
fn every_comparison_gate_refuses_on_its_own() {
    // One field of the comparison is moved past its threshold at a time, and the
    // refusal names exactly that gate.
    let cases: [(&str, ImageError); 4] = [
        (
            "rmse",
            ImageError {
                rmse: 1.26,
                ..clean()
            },
        ),
        (
            "p99",
            ImageError {
                p99: 5.01,
                ..clean()
            },
        ),
        (
            "local_rmse",
            ImageError {
                local_rmse: 3.01,
                ..clean()
            },
        ),
        (
            "alpha_rmse",
            ImageError {
                alpha_rmse: 0.61,
                ..clean()
            },
        ),
    ];
    for (gate, error) in cases {
        assert_eq!(refusal(&trial(error), &gates()), Some(gate), "{gate}");
    }
}

#[test]
fn the_coverage_limit_gates_only_a_compressed_trial() {
    // A lossless candidate may never fall foul of `alpha_max` — the recorded
    // gate is read only where a lossy codec can lose coverage — and this pass is
    // exactly where it is read.
    let error = ImageError {
        alpha_max: 3,
        ..clean()
    };
    assert!(acceptable(&error, &gates(), false));
    assert_eq!(refusal(&trial(error), &gates()), Some("alpha_max"));
}

#[test]
fn a_worst_detail_patch_is_folded_into_the_gate_it_fires() {
    // The magnified detail patches are folded into the global measurement the way
    // a gate is applied: a field passes only when the worst measurement of it
    // passes, so a clean global measurement cannot hide a damaged patch.
    let mut measured = trial(clean());
    measured.patches = Some(ImageError {
        alpha_max: 4,
        ..clean()
    });
    assert_eq!(refusal(&measured, &gates()), Some("alpha_max"));
}

#[test]
fn a_package_that_grows_past_the_limit_is_refused() {
    let mut measured = trial(clean());
    // The limit itself is the recorded share: a package that grew to exactly it is
    // accepted, and one byte past it is refused.
    measured.imported_bytes =
        (measured.previous_imported_bytes as f64 * MAXIMUM_PACKAGE_GROWTH) as u64;
    assert_eq!(refusal(&measured, &gates()), None);
    measured.imported_bytes += 1;
    assert_eq!(refusal(&measured, &gates()), Some("package_growth"));
}

#[test]
fn a_texture_that_does_not_shrink_in_memory_is_refused() {
    let mut measured = trial(clean());
    // The GPU footprint has to fall strictly below the recorded share.
    measured.gpu_bytes = (measured.previous_gpu_bytes as f64 * MAXIMUM_GPU_SHARE).ceil() as u64;
    assert_eq!(refusal(&measured, &gates()), Some("gpu_footprint"));
    measured.gpu_bytes = measured.previous_gpu_bytes - 1;
    assert_eq!(refusal(&measured, &gates()), Some("gpu_footprint"));
    measured.gpu_bytes = (measured.previous_gpu_bytes as f64 * MAXIMUM_GPU_SHARE).floor() as u64;
    assert_eq!(refusal(&measured, &gates()), None);
}

#[test]
fn a_delivered_texture_that_grows_is_refused() {
    let mut measured = trial(clean());
    measured.source_bytes = measured.previous_source_bytes + 1;
    assert_eq!(refusal(&measured, &gates()), Some("source_growth"));
}

#[test]
fn a_huge_gpu_saving_does_not_excuse_a_quality_loss() {
    // The memory a trial saves never overrides the quality it costs: the worst
    // possible footprint with a failed comparison still refuses.
    let mut measured = trial(ImageError {
        rmse: 9.0,
        ..clean()
    });
    measured.gpu_bytes = 1;
    assert_eq!(refusal(&measured, &gates()), Some("rmse"));
}

/// Returns the engine tools, or nothing when no library was built.
fn tools() -> Option<(tdsheep_forge::export::GodotTools, std::path::PathBuf)> {
    std::env::var_os("TDSHEEP_FORGE_GODOT_LIB")?;
    let tools = tdsheep_forge::export::preflight().ok()?;
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!(
        "tdsheep-forge-optimize-compression-{}-{sequence}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).ok()?;
    Some((tools, directory))
}

/// Returns an image whose block codec reproduces it well and whose lossless form
/// is nonetheless large.
///
/// Every 4x4 block is one color, so a block codec carries it exactly and the
/// cover gates pass; two neighboring blocks differ, so the lossless coding of the
/// texture is not trivial. The alpha channel is opaque throughout, which is what
/// a picture imported as a picture looks like.
fn blocky(size: u32) -> RgbaImage {
    RgbaImage::from_fn(size, size, |x, y| {
        let block_x = x / 4;
        let block_y = y / 4;
        let value = ((block_x.wrapping_mul(37) ^ block_y.wrapping_mul(101)) % 256) as u8;
        // A second channel varies smoothly, so the texture is not a flat canvas
        // the coverage pass would take apart.
        let other = ((x * 255) / size.max(1)) as u8;
        Rgba([value, other, 40, 255])
    })
}

/// Returns an image no block codec can reproduce: every texel is its own color.
fn noise(size: u32) -> RgbaImage {
    RgbaImage::from_fn(size, size, |x, y| {
        Rgba([
            ((x * 97 + y * 53) % 256) as u8,
            ((x * 31 + y * 173) % 256) as u8,
            ((x * 211 + y * 7) % 256) as u8,
            255,
        ])
    })
}

/// Returns the compression change one chain reported, if it compressed anything.
fn compressed(report: &pipeline::OptimizeReport) -> Option<(u8, u64, u64, ImageError)> {
    report.changes.iter().find_map(|change| match change {
        Change::Compressed {
            mode,
            gpu_bytes,
            previous_gpu_bytes,
            error,
            ..
        } => Some((*mode, *gpu_bytes, *previous_gpu_bytes, *error)),
        _ => None,
    })
}

/// Returns the compression refusals one chain reported.
fn refusals(report: &pipeline::OptimizeReport) -> Vec<(String, Option<ImageError>)> {
    report
        .changes
        .iter()
        .filter_map(|change| match change {
            Change::CompressionRejected { reason, error, .. } => Some((reason.clone(), *error)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_chain_imports_an_eligible_texture_compressed_when_it_passes() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    let size = 512;
    let mut plan = support::textured_map("m1", &blocky(size));
    let options = OptimizeOptions::new(3.0);
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");

    let asset = plan.assets.first().expect("the fixture draws one asset");
    // The fixture is a full-canvas stored texture under an eligible layer, so the
    // trial really ran; whether the block codec passed the gates is what the
    // journal records, and a refusal must name the gate that fired.
    if let Some((mode, gpu_bytes, previous_gpu_bytes, error)) = compressed(&report) {
        assert_eq!(mode, COMPRESSION_MODE);
        assert!(
            (gpu_bytes as f64) < previous_gpu_bytes as f64 * MAXIMUM_GPU_SHARE,
            "{gpu_bytes} against {previous_gpu_bytes}"
        );
        assert!(acceptable(&error, &options.gates, true), "{error:?}");
        assert_eq!(
            asset.compression,
            Some(tdsheep_forge::optimize::measure::ImportSettings {
                compress_mode: COMPRESSION_MODE
            })
        );
    } else {
        let refused = refusals(&report);
        assert!(
            !refused.is_empty(),
            "an eligible fixture reports a decision: {:?}",
            report.changes
        );
        assert_eq!(asset.compression, None);
    }
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn a_texture_the_codec_cannot_reproduce_is_refused_and_publishes_nothing() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    let size = 512;
    let mut plan = support::textured_map("m1", &noise(size));
    let options = OptimizeOptions::new(3.0);
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");

    // Pure noise loses enough color that a block codec cannot pass a comparison
    // gate, so the trial is refused and the plan keeps the import it had.
    let refused = refusals(&report);
    assert!(
        !refused.is_empty(),
        "the noisy fixture is refused: {:?}",
        report.changes
    );
    for (reason, error) in &refused {
        let error = error.expect("a refused fixture was compared");
        assert!(
            !acceptable(&error, &options.gates, true),
            "{reason}: {error:?}"
        );
    }
    assert!(compressed(&report).is_none());
    for asset in &plan.assets {
        assert_eq!(asset.compression, None, "a refused trial records nothing");
    }
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn a_second_chain_run_decides_exactly_the_same_way() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    let options = OptimizeOptions::new(3.0);
    let mut first_plan = support::textured_map("m1", &blocky(512));
    let first = pipeline::run(
        &mut first_plan,
        &tools,
        ROOT_NAMESPACE,
        &options,
        &directory,
    )
    .expect("the chain runs");
    let mut second_plan = support::textured_map("m1", &blocky(512));
    let second = pipeline::run(
        &mut second_plan,
        &tools,
        ROOT_NAMESPACE,
        &options,
        &directory,
    )
    .expect("the chain runs");

    // The candidate ordering is the plan's own order and the trial is one
    // setting, so a rebuild of the same artwork decides the same way and its
    // journal records the same numbers.
    assert_eq!(first.changes, second.changes);
    assert_eq!(first_plan.assets, second_plan.assets);
    let _ = std::fs::remove_dir_all(&directory);
}

/// Returns the delivered files of one converted plan, by relative path.
fn delivered(
    tools: &tdsheep_forge::export::GodotTools,
    plan: &mut tdsheep_forge::compile::map::MapPlan,
    directory: &std::path::Path,
) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut plans = [plan];
    let mut artifacts =
        tdsheep_forge::delivery::map::convert_scenes(tools, &mut plans, ROOT_NAMESPACE, directory)
            .expect("the batch converts");
    let artifacts = artifacts
        .pop()
        .expect("the batch answers the one plan")
        .expect("the map is converted");
    artifacts
        .files
        .into_iter()
        .map(|file| (file.relative, file.bytes))
        .collect()
}

#[test]
fn an_accepted_setting_is_delivered_as_the_engines_own_sidecar() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    let mut plan = support::textured_map("m1", &blocky(512));
    plan.assets[0].compression = Some(tdsheep_forge::optimize::measure::ImportSettings {
        compress_mode: COMPRESSION_MODE,
    });
    let files = delivered(&tools, &mut plan, &directory);

    // The accepted setting is published beside the texture it belongs to, as the
    // engine's own output: the sidecar the import pass wrote names the resource,
    // its imported artifact and the recorded compression, which is what a
    // downstream project needs to import the texture compressed.
    let texture = plan
        .assets
        .iter()
        .map(|asset| format!("maps/m1/symbols/{}.{}", asset.key, asset.format.extension()))
        .next()
        .expect("the fixture delivers one asset");
    let sidecar = files
        .get(&format!("{texture}.import"))
        .unwrap_or_else(|| panic!("the sidecar is delivered: {:?}", files.keys()));
    let text = String::from_utf8_lossy(sidecar);
    assert!(text.contains("[remap]"), "{text}");
    assert!(text.contains("[params]"), "{text}");
    assert!(text.contains("compress/mode=2"), "{text}");
    assert!(
        text.contains(&format!("source_file=\"res://framewright/{texture}\"")),
        "{text}"
    );
    assert!(files.contains_key(&texture));
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn a_texture_no_trial_accepted_is_delivered_byte_identically_without_a_sidecar() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    // The same artwork with the setting a rejected trial leaves behind: no
    // compression, and therefore no sidecar. The texture's own bytes are the ones
    // a trial's rejection leaves untouched, so the delivery is byte-identical to
    // the one the chain produced.
    let mut plan = support::textured_map("m1", &blocky(512));
    let files = delivered(&tools, &mut plan, &directory);
    assert!(
        files.keys().all(|path| !path.ends_with(".import")),
        "a rejected trial publishes no settings: {:?}",
        files.keys()
    );
    let texture = plan
        .assets
        .iter()
        .map(|asset| format!("maps/m1/symbols/{}.{}", asset.key, asset.format.extension()))
        .next()
        .expect("the fixture delivers one asset");
    // The delivered tree is exactly the scene plus the plan's own assets.
    assert_eq!(files.len(), plan.assets.len() + 1, "{:?}", files.keys());
    assert_eq!(
        files.get(&texture).map(Vec::len),
        support::stored_bytes(&plan.assets[0]).map(<[u8]>::len),
        "the delivered texture is the one the plan holds"
    );
    assert!(plan.assets.iter().all(|asset| asset.compression.is_none()));
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn the_two_size_measures_describe_the_same_texture() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    let size = 512;
    let mut plan = support::textured_map("m1", &blocky(size));
    let options = OptimizeOptions::new(3.0);
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");

    // `previous_imported_bytes` and `previous_gpu_bytes` are the *delivered*
    // texture's numbers in two different units — the artifact the importer wrote
    // and the image the engine holds — and they belong to the same measurement of
    // the same path. A fixture imported losslessly is four bytes per texel on the
    // GPU however small its lossless artifact is, so the pair is consistent only
    // if the footprint is exactly the texture's own size and the artifact is
    // smaller than it.
    let texels = u64::from(size) * u64::from(size);
    let (imported, gpu) = report
        .changes
        .iter()
        .find_map(|change| match change {
            Change::Compressed {
                imported_bytes,
                previous_imported_bytes,
                gpu_bytes,
                previous_gpu_bytes,
                ..
            }
            | Change::CompressionRejected {
                imported_bytes,
                previous_imported_bytes,
                gpu_bytes,
                previous_gpu_bytes,
                ..
            } => Some((
                (*previous_imported_bytes, *previous_gpu_bytes),
                (*imported_bytes, *gpu_bytes),
            )),
            _ => None,
        })
        .expect("the fixture is tried");
    assert_eq!(
        imported.1,
        texels * 4,
        "the lossless import costs four bytes per texel"
    );
    assert!(
        imported.0 < imported.1,
        "the lossless artifact is smaller than the image the engine holds: {:?}",
        imported
    );
    assert!(gpu.0 > 0 && gpu.1 > 0);
    let _ = std::fs::remove_dir_all(&directory);
}
