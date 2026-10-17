//! The batched chain: what a build's shared barriers deliver, plan by plan.
//!
//! One build drives every map's chain together and measures each barrier once
//! for the whole corpus. That scheduling is only worth having if it decides
//! exactly what a single plan's chain would: the two cases here run the same
//! fixture through both paths and compare the plans and the journals they
//! produce. The engine-backed cases skip themselves unless
//! `TDSHEEP_FORGE_GODOT_LIB` names a built library.

use tdsheep_forge::compile::map::MapPlan;
use tdsheep_forge::delivery::ROOT_NAMESPACE;
use tdsheep_forge::optimize::{OptimizeOptions, pipeline};

mod support;

/// Returns the engine tools, or nothing when no library was built.
///
/// A private staging directory per process keeps this test's project out of
/// every other test's way.
fn tools() -> Option<(tdsheep_forge::export::GodotTools, std::path::PathBuf)> {
    std::env::var_os("TDSHEEP_FORGE_GODOT_LIB")?;
    let tools = tdsheep_forge::export::preflight().ok()?;
    let directory = std::env::temp_dir().join(format!(
        "tdsheep-forge-optimize-corpus-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).ok()?;
    Some((tools, directory))
}

#[test]
fn a_batched_chain_delivers_what_each_plan_delivers_alone() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    let options = OptimizeOptions::new(3.0);

    // Each fixture on its own, in its own measurement project.
    let mut alone_first = support::background_map("m1");
    let alone_first_report = pipeline::run(
        &mut alone_first,
        &tools,
        ROOT_NAMESPACE,
        &options,
        &directory,
    )
    .expect("the chain runs");
    let mut alone_second = support::background_map("m2");
    let alone_second_report = pipeline::run(
        &mut alone_second,
        &tools,
        ROOT_NAMESPACE,
        &options,
        &directory,
    )
    .expect("the chain runs");

    // The same two fixtures in one corpus: one measurement project, and every
    // barrier measured once for both plans.
    let mut first = support::background_map("m1");
    let mut second = support::background_map("m2");
    let mut plans: Vec<&mut MapPlan> = vec![&mut first, &mut second];
    let mut reports = pipeline::run_batch(&mut plans, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the batch runs");
    let second_report = reports.pop().expect("the second plan reports");
    let first_report = reports.pop().expect("the first plan reports");

    // The decisions, the delivered assets and the journal are the ones each
    // plan's own chain produced: sharing the barrier changed only who paid for
    // the engine run.
    assert_eq!(first.assets, alone_first.assets);
    assert_eq!(
        first.diagnostics.optimization,
        alone_first.diagnostics.optimization
    );
    assert_eq!(
        first_report.expect("the first chain runs"),
        alone_first_report
    );
    assert_eq!(second.assets, alone_second.assets);
    assert_eq!(
        second.diagnostics.optimization,
        alone_second.diagnostics.optimization
    );
    assert_eq!(
        second_report.expect("the second chain runs"),
        alone_second_report
    );
}
