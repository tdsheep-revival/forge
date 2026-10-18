//! Integration coverage for the Godot scene export host.
//!
//! Two kinds of test share this file. Most stand a shell script in for the
//! engine and drive every branch of the batched export without needing Godot or
//! the extension at all: the script records each launch it serves, prints
//! thousands of lines on both streams, hangs, exits nonzero, prints
//! `SCRIPT ERROR:`, skips the report and writes every malformed report the host
//! must reject. Those launches are what makes the invocation count assertable:
//! the engine the host supervises here is the script, so the log is the exact
//! record of how often the host ran it. One test drives several synthetic maps
//! through one batch and proves the count, and another proves that a scene the
//! engine could not build fails with its own diagnosis while the rest keep
//! theirs. Two end-to-end tests run the real engine and the real extension, and
//! skip themselves unless `TDSHEEP_FORGE_GODOT_LIB` names a built library.

use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use tdsheep_forge::build::fingerprint::sha256_bytes;
use tdsheep_forge::compile::map::MapDiagnostics;
use tdsheep_forge::export::{
    AssetFormat, AssetSpec, CONTRACT_VERSION, ExportBatch, ExportBatchReport, ExportError,
    ExportJob, ExportReport, ExportedFile, GodotTools, NodeSpec, Scalar, Transform,
};

/// The scene file name every fake-engine case reports.
const SCENE_PATH: &str = "framewright/maps/t1/map.scn";
/// The bytes every fake-engine case writes as the scene.
const SCENE_BYTES: &[u8] = b"fake scene\n";
/// The namespace every synthetic job is rooted at.
const NAMESPACE: &str = "res://framewright";
/// The runtime script every synthetic job's root carries.
const RUNTIME_SCRIPT: &str = "res://framewright/scripts/map_scene_2d.gd";

/// Returns the diagnostics a synthetic job carries.
fn diagnostics() -> MapDiagnostics {
    MapDiagnostics {
        warnings: vec!["synthetic".to_string()],
        actionscript_executed: false,
        omitted_bounds_guide_count: 1,
        omitted_text_placement_count: 2,
        default_frame: 0,
        unique_asset_count: 1,
        unique_svg_count: 1,
        unique_png_count: 0,
        baked_effect_groups: 0,
        deduplicated_state_count: 0,
        scene_sprite_count: 1,
        scene_node_count: 2,
        svg_bytes: 8,
        png_bytes: 0,
        estimated_texture_bytes_rgba8: 4,
        rasterizer: None,
        clip_rect: [0.0, 0.0, 640.0, 480.0],
        clip_rect_source: "synthetic".to_string(),
        export: "t1".to_string(),
        character_id: 1,
        fps: 24.0,
        catalog_keys: vec!["t1".to_string()],
        optimization: None,
    }
}

/// Returns a small two-node job for one synthetic map.
fn map_job(project: &Path, map: &str) -> ExportJob {
    let texture = format!("{NAMESPACE}/maps/{map}/symbols/art.svg");
    let mut sprite_properties = IndexMap::new();
    sprite_properties.insert("visible".to_string(), Scalar::Bool(true));
    ExportJob {
        contract: CONTRACT_VERSION,
        namespace: NAMESPACE.to_string(),
        project_dir: project.to_path_buf(),
        scene_path: format!("{NAMESPACE}/maps/{map}/map.scn"),
        readable_scene_path: None,
        runtime_script: RUNTIME_SCRIPT.to_string(),
        nodes: vec![
            NodeSpec::Node2D {
                name: "Map".to_string(),
                parent: None,
                transform: Transform::identity(),
                z: 0,
                script: Some(RUNTIME_SCRIPT.to_string()),
                properties: IndexMap::new(),
            },
            NodeSpec::CanvasGroup {
                name: "ColorComposite".to_string(),
                parent: 0,
                transform: Transform::identity(),
                properties: IndexMap::new(),
            },
            NodeSpec::Sprite2D {
                name: "Art".to_string(),
                parent: 1,
                texture: texture.clone(),
                transform: Transform::identity(),
                color: tdsheep_forge::export::Color::identity(),
                material: None,
                properties: sprite_properties,
            },
        ],
        assets: vec![AssetSpec {
            key: "art".to_string(),
            path: texture,
            format: AssetFormat::Svg,
            svg: "<svg/>".to_string(),
            raster: None,
            bounds: [0.0, 0.0, 4.0, 4.0],
            raster_scale: 1.0,
            coverage_color: None,
            compression: None,
        }],
        diagnostics: diagnostics(),
    }
}

/// Returns a small two-node job with one scalable asset.
fn small_job(project: &Path) -> ExportJob {
    map_job(project, "t1")
}

/// Builds a success report for a job that wrote the given files.
fn success_report(job: &ExportJob, files: Vec<ExportedFile>) -> ExportReport {
    ExportReport {
        contract: CONTRACT_VERSION,
        ok: true,
        files,
        nodes: job.nodes.len(),
        diagnostics: job.diagnostics.clone(),
        errors: Vec::new(),
    }
}

/// Wraps one job's report as the batch report the engine writes.
fn single_batch(report: ExportReport) -> ExportBatchReport {
    ExportBatchReport {
        contract: CONTRACT_VERSION,
        reports: vec![report],
    }
}

/// The digest of the bytes [`SCENE_BYTES`] holds.
fn scene_digest() -> String {
    sha256_bytes(SCENE_BYTES)
}

/// Returns the report entry for the scene file.
fn scene_file() -> ExportedFile {
    ExportedFile {
        path: SCENE_PATH.to_string(),
        sha256: scene_digest(),
    }
}

/// Returns one job's scene path relative to the project.
fn scene_relative(job: &ExportJob) -> String {
    job.scene_path
        .strip_prefix("res://")
        .expect("a synthetic scene is a resource path")
        .to_string()
}

/// Resolves the real engine and extension, or skips the test.
fn end_to_end_tools() -> Option<GodotTools> {
    let Ok(library) = std::env::var("TDSHEEP_FORGE_GODOT_LIB") else {
        eprintln!("skipping the end-to-end export: TDSHEEP_FORGE_GODOT_LIB is not set");
        return None;
    };
    let library = PathBuf::from(library);
    if !library.is_file() {
        eprintln!(
            "skipping the end-to-end export: {} does not exist",
            library.display()
        );
        return None;
    }
    let Some(godot) = tdsheep_forge::export::find_on_path("godot") else {
        eprintln!("skipping the end-to-end export: godot is not on PATH");
        return None;
    };
    Some(GodotTools {
        godot,
        version: String::new(),
        library,
        resvg: None,
    })
}

/// Returns a job the real engine can build: one sprite drawing real markup.
fn real_job(project: &Path, map: &str) -> ExportJob {
    let mut job = map_job(project, map);
    let runtime_script = job.runtime_script.clone();
    let mut properties = IndexMap::new();
    properties.insert(
        "artwork_bounds".to_string(),
        Scalar::Rect([0.0, 0.0, 640.0, 480.0]),
    );
    properties.insert(
        "clip_rect".to_string(),
        Scalar::Rect([0.0, 0.0, 640.0, 480.0]),
    );
    job.nodes[0] = NodeSpec::Node2D {
        name: "Map".to_string(),
        parent: None,
        transform: Transform::identity(),
        z: 0,
        script: Some(runtime_script),
        properties,
    };
    job.assets[0].svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\">\
<rect width=\"4\" height=\"4\" fill=\"#ff0000\"/></svg>"
        .to_string();
    job
}

/// Runs the real engine and extension once over one scene, or skips.
#[test]
fn exports_a_real_scene_end_to_end() {
    let Some(tools) = end_to_end_tools() else {
        return;
    };
    let project =
        std::env::temp_dir().join(format!("tdsheep-forge-godot-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&project);

    let mut job = real_job(&project, "t1");
    // A tiling's two node kinds are part of the same scene: one polygon node with
    // per-vertex fills and its own outline lists, and a sprite that draws a region
    // of its texture. Both are constructed through the engine's own APIs, and both
    // have to read back after the scene was saved and loaded again.
    job.nodes.push(NodeSpec::Polygon2D {
        name: "Fill0".to_string(),
        parent: 1,
        points: vec![
            [0.0, 0.0],
            [2.0, 0.0],
            [2.0, 2.0],
            [0.0, 2.0],
            [2.0, 2.0],
            [4.0, 2.0],
            [4.0, 4.0],
            [2.0, 4.0],
        ],
        color: [1.0, 1.0, 1.0, 1.0],
        vertex_colors: vec![
            [1.0, 0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
        ],
        polygons: vec![vec![0, 1, 2, 3], vec![4, 5, 6, 7]],
        transform: Transform::identity(),
        properties: IndexMap::new(),
    });
    let mut tile_properties = IndexMap::new();
    tile_properties.insert("region_enabled".to_string(), Scalar::Bool(true));
    tile_properties.insert(
        "region_rect".to_string(),
        Scalar::Rect([1.0, 1.0, 2.0, 2.0]),
    );
    tile_properties.insert(
        "metadata/coverage_color".to_string(),
        Scalar::NumberList(vec![0.5, 0.5, 0.5, 1.0]),
    );
    job.nodes.push(NodeSpec::Sprite2D {
        name: "Detail1".to_string(),
        parent: 1,
        texture: job.assets[0].path.clone(),
        transform: Transform([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        color: tdsheep_forge::export::Color::identity(),
        material: None,
        properties: tile_properties,
    });

    let report = match tdsheep_forge::export::host::export_scene(&tools, &job) {
        Ok(report) => report,
        Err(error) => panic!("the real export failed: {error}"),
    };
    assert!(report.ok, "the engine reported a failed scene export");
    assert_eq!(report.nodes, job.nodes.len());
    let scene = report
        .files
        .iter()
        .find(|file| file.path.ends_with("map.scn"))
        .expect("the report names the saved scene");
    let produced = project.join(&scene.path);
    assert!(produced.is_file(), "{} exists", produced.display());
    assert_eq!(
        tdsheep_forge::build::fingerprint::sha256_file(&produced).expect("the scene is readable"),
        scene.sha256,
    );
    let _ = fs::remove_dir_all(&project);
}

/// Runs the real engine and extension once over a batch of two scenes, or skips.
///
/// The two scenes share one project, one import pass and one build pass: the
/// engine's own batching is what this covers, because the fake engine cannot
/// exercise the extension that reads the batch.
#[test]
fn exports_a_real_batch_end_to_end() {
    let Some(tools) = end_to_end_tools() else {
        return;
    };
    let root =
        std::env::temp_dir().join(format!("tdsheep-forge-godot-batch-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let project = root.join("project");

    let jobs: Vec<ExportJob> = ["m1", "m2"]
        .into_iter()
        .map(|map| real_job(&project, map))
        .collect();
    tdsheep_forge::export::host::create_export_project(&project, NAMESPACE)
        .expect("the export project is created");
    for job in &jobs {
        for asset in &job.assets {
            tdsheep_forge::export::host::materialize_asset(&tools, &project, asset)
                .expect("the asset is staged");
        }
    }
    let batch = ExportBatch {
        contract: CONTRACT_VERSION,
        jobs: jobs.clone(),
    };
    let results = tdsheep_forge::export::host::export_batch(&tools, &project, &batch)
        .expect("the batch runs");
    assert_eq!(results.len(), jobs.len());
    for (index, result) in results.into_iter().enumerate() {
        let report = result.unwrap_or_else(|error| {
            panic!(
                "scene {} of the real batch failed: {error}",
                jobs[index].scene_path
            )
        });
        assert!(report.ok, "the engine reported scene {index} as failed");
        assert_eq!(report.nodes, jobs[index].nodes.len());
        let scene = report
            .files
            .iter()
            .find(|file| file.path.ends_with("map.scn"))
            .expect("the report names the saved scene");
        let produced = project.join(&scene.path);
        assert!(produced.is_file(), "{} exists", produced.display());
        assert_eq!(
            tdsheep_forge::build::fingerprint::sha256_file(&produced)
                .expect("the scene is readable"),
            scene.sha256,
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
mod fake {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use tdsheep_forge::export::host::{export_batch, export_scene, export_scene_with_deadlines};

    use super::*;

    /// One throwaway export layout: the project, and a delivery beside it.
    struct Harness {
        /// The directory both the project and the delivery live in.
        root: PathBuf,
        /// The project the engine runs in.
        project: PathBuf,
        /// The delivery, which the export must never write.
        delivery: PathBuf,
    }

    impl Harness {
        /// Creates the layout with a sentinel already in the delivery.
        fn create(name: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("tdsheep-forge-godot-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let delivery = root.join("delivery");
            fs::create_dir_all(&delivery).expect("the delivery is created");
            fs::write(delivery.join("sentinel.txt"), b"untouched")
                .expect("the sentinel is written");
            Harness {
                project: root.join("project"),
                root,
                delivery,
            }
        }

        /// Returns the tool set driving one fake engine script.
        fn tools(&self, script: &Path) -> GodotTools {
            let library = self.root.join("library.bin");
            fs::write(&library, b"dummy library").expect("the dummy library is written");
            GodotTools {
                godot: script.to_path_buf(),
                version: "fake".to_string(),
                library,
                resvg: None,
            }
        }

        /// Asserts the delivery sentinel is exactly as it was written.
        fn assert_untouched(&self) {
            assert_eq!(
                fs::read(self.delivery.join("sentinel.txt")).expect("the sentinel is readable"),
                b"untouched",
            );
        }

        /// The file every fake-engine launch is recorded in.
        fn launch_log(&self) -> PathBuf {
            self.root.join("launches.log")
        }

        /// Returns how often the engine was launched, by mode.
        fn launches(&self) -> (usize, usize) {
            let text = fs::read_to_string(self.launch_log()).unwrap_or_default();
            let count = |mode: &str| text.lines().filter(|line| *line == mode).count();
            (count("import"), count("build"))
        }

        /// Writes the fake engine script with the given build-pass body.
        fn script(&self, build: &str) -> PathBuf {
            let path = self.root.join("fake-godot.sh");
            let text = FAKE_ENGINE
                .replace("__LOG__", &self.launch_log().display().to_string())
                .replace("__BUILD__", build);
            fs::write(&path, text).expect("the fake engine is written");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                .expect("the fake engine is executable");
            path
        }
    }

    /// The fake engine: records its launch, imports loudly, then runs the body.
    const FAKE_ENGINE: &str = r#"#!/bin/bash
mode=build
for a in "$@"; do
  if [ "$a" = "--import" ]; then
    mode=import
  fi
done
echo "$mode" >> "__LOG__"
if [ "$mode" = "import" ]; then
  i=0
  while [ "$i" -lt 3000 ]; do
    printf 'out %s padding padding padding padding padding padding padding padding\n' "$i"
    printf 'err %s padding padding padding padding padding padding padding padding\n' "$i" >&2
    i=$((i+1))
  done
  exit 0
fi
args=("$@")
report="${args[${#args[@]}-1]}"
project="${args[2]}"
__BUILD__
"#;

    /// Returns a build body that writes one scene file per relative path.
    fn write_scenes(paths: &[String]) -> String {
        let scene = std::str::from_utf8(SCENE_BYTES).expect("the fake scene is text");
        paths
            .iter()
            .map(|path| {
                let directory = path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
                format!(
                    "mkdir -p \"$project/{directory}\"\n\
                     cat > \"$project/{path}\" <<'SCENE'\n{scene}SCENE\n"
                )
            })
            .collect()
    }

    /// Returns a build body that writes the batch report it is given.
    fn write_batch_report(report: &ExportBatchReport) -> String {
        format!(
            "cat > \"$report\" <<'JSON'\n{}\nJSON\n",
            serde_json::to_string(report).expect("the report serializes")
        )
    }

    /// Returns a body that builds exactly one scene and answers with one report.
    fn one_scene(job: &ExportJob, report: &ExportReport) -> String {
        format!(
            "{}{}",
            write_scenes(&[scene_relative(job)]),
            write_batch_report(&single_batch(report.clone()))
        )
    }

    /// A success case proves the export accepts a well-formed run.
    #[test]
    fn export_accepts_a_well_formed_run() {
        let harness = Harness::create("ok");
        let job = small_job(&harness.project);
        let body = one_scene(&job, &success_report(&job, vec![scene_file()]));
        let tools = harness.tools(&harness.script(&body));

        let report = export_scene(&tools, &job).expect("a well-formed export succeeds");
        assert!(report.ok);
        assert_eq!(report.nodes, job.nodes.len());
        assert_eq!(report.files, vec![scene_file()]);
        assert_eq!(
            harness.launches(),
            (1, 1),
            "one scene costs one import and one build"
        );
        harness.assert_untouched();
    }

    /// A hanging engine is terminated and reaped well before its real deadline.
    #[test]
    fn export_times_out_a_hanging_engine() {
        let harness = Harness::create("hang");
        let job = small_job(&harness.project);
        let pid_path = harness.root.join("engine.pid");
        let body = format!("echo $$ > '{}'\nexec sleep 300\n", pid_path.display());
        let tools = harness.tools(&harness.script(&body));

        let started = Instant::now();
        let error = export_scene_with_deadlines(
            &tools,
            &job,
            Duration::from_secs(60),
            Duration::from_secs(1),
        )
        .expect_err("a hanging engine must time out");
        assert!(
            matches!(error, ExportError::Timeout { .. }),
            "expected a timeout, got {error:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the export returned inside a bounded time"
        );
        let pid = fs::read_to_string(&pid_path).expect("the engine recorded its pid");
        let alive = Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .expect("kill runs");
        assert!(!alive.success(), "the engine child was reaped");
        harness.assert_untouched();
    }

    /// A nonzero exit is an engine failure.
    #[test]
    fn export_rejects_a_nonzero_exit() {
        let harness = Harness::create("nonzero");
        let job = small_job(&harness.project);
        let tools = harness.tools(&harness.script("echo boom >&2\nexit 3\n"));

        let error = export_scene(&tools, &job).expect_err("a nonzero exit must fail");
        match error {
            ExportError::EngineFailed { detail, .. } => assert_eq!(detail, "boom"),
            other => panic!("expected an engine failure, got {other:?}"),
        }
        harness.assert_untouched();
    }

    /// A script error printed on a zero exit is still an engine failure.
    #[test]
    fn export_rejects_a_script_error() {
        let harness = Harness::create("script-error");
        let job = small_job(&harness.project);
        let tools = harness.tools(&harness.script("echo 'SCRIPT ERROR: bad thing'\nexit 0\n"));

        let error = export_scene(&tools, &job).expect_err("a script error must fail");
        match error {
            ExportError::EngineFailed { detail, .. } => {
                assert_eq!(detail, "SCRIPT ERROR: bad thing")
            }
            other => panic!("expected an engine failure, got {other:?}"),
        }
        harness.assert_untouched();
    }

    /// A zero exit that writes no report is a report-read failure naming the recipe.
    #[test]
    fn export_rejects_a_missing_report() {
        let harness = Harness::create("no-report");
        let job = small_job(&harness.project);
        let tools = harness.tools(&harness.script("exit 0\n"));

        let error = export_scene(&tools, &job).expect_err("a missing report must fail");
        match error {
            ExportError::ReportRead { detail, .. } => {
                assert!(
                    detail.contains("just build-godot"),
                    "detail names the recipe: {detail}"
                );
            }
            other => panic!("expected a report-read failure, got {other:?}"),
        }
        harness.assert_untouched();
    }

    /// A report that says the export failed is rejected.
    #[test]
    fn export_rejects_a_failed_report() {
        let harness = Harness::create("failed");
        let job = small_job(&harness.project);
        let mut report = success_report(&job, vec![]);
        report.ok = false;
        report.errors = vec!["boom".to_string()];
        let body = one_scene(&job, &report);
        let tools = harness.tools(&harness.script(&body));

        let error = export_scene(&tools, &job).expect_err("a failed report must be rejected");
        assert!(matches!(error, ExportError::Report(_)), "got {error:?}");
        harness.assert_untouched();
    }

    /// A report entry without a digest is rejected.
    #[test]
    fn export_rejects_a_report_without_a_digest() {
        let harness = Harness::create("no-digest");
        let job = small_job(&harness.project);
        let file = ExportedFile {
            path: SCENE_PATH.to_string(),
            sha256: String::new(),
        };
        let body = one_scene(&job, &success_report(&job, vec![file]));
        let tools = harness.tools(&harness.script(&body));

        let error = export_scene(&tools, &job).expect_err("a missing digest must be rejected");
        assert!(matches!(error, ExportError::Report(_)), "got {error:?}");
        harness.assert_untouched();
    }

    /// A report that names a file the engine never wrote is rejected.
    #[test]
    fn export_rejects_a_report_naming_an_absent_file() {
        let harness = Harness::create("absent");
        let job = small_job(&harness.project);
        let body = write_batch_report(&single_batch(success_report(&job, vec![scene_file()])));
        let tools = harness.tools(&harness.script(&body));

        let error = export_scene(&tools, &job).expect_err("an absent file must be rejected");
        assert!(matches!(error, ExportError::Report(_)), "got {error:?}");
        harness.assert_untouched();
    }

    /// A report whose digest does not match the bytes is rejected.
    #[test]
    fn export_rejects_a_report_with_a_wrong_digest() {
        let harness = Harness::create("wrong-digest");
        let job = small_job(&harness.project);
        let file = ExportedFile {
            path: SCENE_PATH.to_string(),
            sha256: "0".repeat(64),
        };
        let body = one_scene(&job, &success_report(&job, vec![file]));
        let tools = harness.tools(&harness.script(&body));

        let error = export_scene(&tools, &job).expect_err("a wrong digest must be rejected");
        assert!(matches!(error, ExportError::Report(_)), "got {error:?}");
        harness.assert_untouched();
    }

    /// A batch that speaks another contract revision is rejected.
    #[test]
    fn export_rejects_a_batch_with_the_wrong_contract() {
        let harness = Harness::create("batch-contract");
        let job = small_job(&harness.project);
        let mut report = single_batch(success_report(&job, vec![scene_file()]));
        report.contract = CONTRACT_VERSION + 1;
        let body = format!(
            "{}{}",
            write_scenes(&[scene_relative(&job)]),
            write_batch_report(&report)
        );
        let tools = harness.tools(&harness.script(&body));

        let error = export_scene(&tools, &job).expect_err("a wrong contract must be rejected");
        assert!(matches!(error, ExportError::Report(_)), "got {error:?}");
        harness.assert_untouched();
    }

    /// A job report that speaks another contract revision fails that job.
    #[test]
    fn export_rejects_a_job_report_with_the_wrong_contract() {
        let harness = Harness::create("job-contract");
        let job = small_job(&harness.project);
        let mut report = success_report(&job, vec![scene_file()]);
        report.contract = CONTRACT_VERSION + 1;
        let body = one_scene(&job, &report);
        let tools = harness.tools(&harness.script(&body));

        let error = export_scene(&tools, &job).expect_err("a wrong contract must be rejected");
        assert!(matches!(error, ExportError::Report(_)), "got {error:?}");
        harness.assert_untouched();
    }

    /// A report that lists only part of the output tree is rejected.
    #[test]
    fn export_rejects_a_partial_output_tree() {
        let harness = Harness::create("partial");
        let job = small_job(&harness.project);
        // The second entry is reported but never written.
        let report = success_report(
            &job,
            vec![
                scene_file(),
                ExportedFile {
                    path: "framewright/maps/t1/extra.scn".to_string(),
                    sha256: sha256_bytes(b"extra scene\n"),
                },
            ],
        );
        let body = format!(
            "{}{}{}",
            write_scenes(&[scene_relative(&job)]),
            "printf 'stray' > \"$project/framewright/maps/t1/other.txt\"\n",
            write_batch_report(&single_batch(report)),
        );
        let tools = harness.tools(&harness.script(&body));

        let error = export_scene(&tools, &job).expect_err("a partial tree must be rejected");
        assert!(matches!(error, ExportError::Report(_)), "got {error:?}");
        harness.assert_untouched();
    }

    /// Keeps `BTreeMap` in use for the report's map-typed scalars.
    #[test]
    fn scalar_map_is_accepted_in_node_properties() {
        let harness = Harness::create("map-scalar");
        let mut job = small_job(&harness.project);
        let mut properties = IndexMap::new();
        properties.insert(
            "metadata/label".to_string(),
            Scalar::Map(BTreeMap::from([("k".to_string(), Scalar::Integer(1))])),
        );
        match &mut job.nodes[1] {
            NodeSpec::CanvasGroup { properties: p, .. } => *p = properties,
            _ => unreachable!(),
        }
        let body = one_scene(&job, &success_report(&job, vec![scene_file()]));
        let tools = harness.tools(&harness.script(&body));

        export_scene(&tools, &job).expect("a map scalar is accepted");
        harness.assert_untouched();
    }

    /// N rebuilt scenes cost one import and one build, not N of each.
    #[test]
    fn a_batch_imports_and_builds_every_scene_once() {
        let harness = Harness::create("batch-count");
        let maps = ["m1", "m2", "m3"];
        let jobs: Vec<ExportJob> = maps
            .iter()
            .map(|map| map_job(&harness.project, map))
            .collect();
        let report = ExportBatchReport {
            contract: CONTRACT_VERSION,
            reports: jobs
                .iter()
                .map(|job| {
                    success_report(
                        job,
                        vec![ExportedFile {
                            path: scene_relative(job),
                            sha256: scene_digest(),
                        }],
                    )
                })
                .collect(),
        };
        let scenes: Vec<String> = jobs.iter().map(scene_relative).collect();
        let body = format!("{}{}", write_scenes(&scenes), write_batch_report(&report));
        let tools = harness.tools(&harness.script(&body));
        let batch = ExportBatch {
            contract: CONTRACT_VERSION,
            jobs,
        };

        let results = export_batch(&tools, &harness.project, &batch).expect("the batch runs");
        assert_eq!(results.len(), maps.len());
        for result in results {
            assert!(result.expect("every scene is built").ok);
        }
        assert_eq!(
            harness.launches(),
            (1, 1),
            "{} rebuilt scenes cost one import and one build",
            maps.len()
        );
        harness.assert_untouched();
    }

    /// One bad scene fails alone, with its own diagnosis, and never stops the batch.
    #[test]
    fn a_failed_scene_does_not_hide_the_others() {
        let harness = Harness::create("batch-isolation");
        let maps = ["m1", "m2", "m3"];
        let jobs: Vec<ExportJob> = maps
            .iter()
            .map(|map| map_job(&harness.project, map))
            .collect();
        // The second map's report says its scene could not be built; the other
        // two are well-formed and their scenes are written.
        let mut reports: Vec<ExportReport> = jobs
            .iter()
            .map(|job| {
                success_report(
                    job,
                    vec![ExportedFile {
                        path: scene_relative(job),
                        sha256: scene_digest(),
                    }],
                )
            })
            .collect();
        reports[1].ok = false;
        reports[1].files = Vec::new();
        reports[1].errors = vec!["the scene has two nodes named `Map`".to_string()];
        let scenes: Vec<String> = jobs
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != 1)
            .map(|(_, job)| scene_relative(job))
            .collect();
        let body = format!(
            "{}{}",
            write_scenes(&scenes),
            write_batch_report(&ExportBatchReport {
                contract: CONTRACT_VERSION,
                reports,
            })
        );
        let tools = harness.tools(&harness.script(&body));
        let batch = ExportBatch {
            contract: CONTRACT_VERSION,
            jobs,
        };

        let mut results = export_batch(&tools, &harness.project, &batch).expect("the batch runs");
        assert_eq!(results.len(), maps.len());
        let failed = results
            .remove(1)
            .expect_err("the bad scene fails on its own");
        match failed {
            ExportError::Report(detail) => assert!(
                detail.contains("the scene has two nodes named `Map`"),
                "the diagnosis is the scene's own: {detail}"
            ),
            other => panic!("expected a report failure, got {other:?}"),
        }
        assert_eq!(results.len(), 2);
        for result in results {
            let report = result.expect("the other scenes keep their results");
            assert!(report.ok);
        }
        assert_eq!(
            harness.launches(),
            (1, 1),
            "one failing scene still costs the batch a single import and build"
        );
        harness.assert_untouched();
    }

    /// A report that answers the wrong number of jobs is the batch's own failure.
    #[test]
    fn a_batch_report_must_answer_every_job() {
        let harness = Harness::create("batch-size");
        let maps = ["m1", "m2", "m3"];
        let jobs: Vec<ExportJob> = maps
            .iter()
            .map(|map| map_job(&harness.project, map))
            .collect();
        let report = ExportBatchReport {
            contract: CONTRACT_VERSION,
            reports: vec![
                success_report(&jobs[0], vec![scene_file()]),
                success_report(&jobs[1], vec![scene_file()]),
            ],
        };
        let scenes: Vec<String> = jobs.iter().map(scene_relative).collect();
        let body = format!("{}{}", write_scenes(&scenes), write_batch_report(&report));
        let tools = harness.tools(&harness.script(&body));
        let batch = ExportBatch {
            contract: CONTRACT_VERSION,
            jobs,
        };

        let error = export_batch(&tools, &harness.project, &batch)
            .expect_err("a report that answers two of three jobs must fail the batch");
        assert!(matches!(error, ExportError::Report(_)), "got {error:?}");
        harness.assert_untouched();
    }
}
