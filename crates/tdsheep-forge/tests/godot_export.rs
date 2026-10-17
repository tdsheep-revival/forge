//! Integration coverage for the Godot scene export host.
//!
//! Two kinds of test share this file. Most stand a shell script in for the
//! engine and drive every failure branch of the export without needing Godot
//! or the extension at all: the script prints thousands of lines on both
//! streams, hangs, exits nonzero, prints `SCRIPT ERROR:`, skips the report and
//! writes every malformed report the host must reject. One end-to-end test
//! runs the real engine and the real extension, and skips itself unless
//! `TDSHEEP_FORGE_GODOT_LIB` names a built library.

use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use tdsheep_forge::build::fingerprint::sha256_bytes;
use tdsheep_forge::compile::map::MapDiagnostics;
use tdsheep_forge::export::{
    AssetFormat, AssetSpec, CONTRACT_VERSION, ExportError, ExportJob, ExportReport, ExportedFile,
    GodotTools, NodeSpec, Scalar, Transform,
};

/// The scene file name every fake-engine case reports.
const SCENE_PATH: &str = "framewright/maps/t1/map.scn";
/// The bytes every fake-engine case writes as the scene.
const SCENE_BYTES: &[u8] = b"fake scene\n";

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

/// Returns a small two-node job with one scalable asset.
fn small_job(project: &Path) -> ExportJob {
    let mut sprite_properties = IndexMap::new();
    sprite_properties.insert("visible".to_string(), Scalar::Bool(true));
    ExportJob {
        contract: CONTRACT_VERSION,
        namespace: "res://framewright".to_string(),
        project_dir: project.to_path_buf(),
        scene_path: format!("res://{SCENE_PATH}"),
        readable_scene_path: None,
        runtime_script: "res://framewright/scripts/map_scene_2d.gd".to_string(),
        nodes: vec![
            NodeSpec::Node2D {
                name: "Map".to_string(),
                parent: None,
                transform: Transform::identity(),
                z: 0,
                script: Some("res://framewright/scripts/map_scene_2d.gd".to_string()),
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
                texture: "res://framewright/maps/t1/symbols/art.svg".to_string(),
                transform: Transform::identity(),
                color: tdsheep_forge::export::Color::identity(),
                material: None,
                properties: sprite_properties,
            },
        ],
        assets: vec![AssetSpec {
            key: "art".to_string(),
            path: "res://framewright/maps/t1/symbols/art.svg".to_string(),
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

/// Runs the real engine and extension once, or skips without one.
#[test]
fn exports_a_real_scene_end_to_end() {
    let Ok(library) = std::env::var("TDSHEEP_FORGE_GODOT_LIB") else {
        eprintln!("skipping the end-to-end export: TDSHEEP_FORGE_GODOT_LIB is not set");
        return;
    };
    let library = PathBuf::from(library);
    if !library.is_file() {
        eprintln!(
            "skipping the end-to-end export: {} does not exist",
            library.display()
        );
        return;
    }
    let Some(godot) = tdsheep_forge::export::find_on_path("godot") else {
        eprintln!("skipping the end-to-end export: godot is not on PATH");
        return;
    };
    let tools = GodotTools {
        godot,
        version: String::new(),
        library,
        resvg: None,
    };
    let project =
        std::env::temp_dir().join(format!("tdsheep-forge-godot-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&project);

    let mut properties = IndexMap::new();
    properties.insert(
        "artwork_bounds".to_string(),
        Scalar::Rect([0.0, 0.0, 640.0, 480.0]),
    );
    properties.insert(
        "clip_rect".to_string(),
        Scalar::Rect([0.0, 0.0, 640.0, 480.0]),
    );
    let mut job = small_job(&project);
    let runtime_script = job.runtime_script.clone();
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

#[cfg(unix)]
mod fake {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use tdsheep_forge::export::host::{export_scene, export_scene_with_deadlines};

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

        /// Writes the fake engine script with the given build-pass body.
        fn script(&self, build: &str) -> PathBuf {
            let path = self.root.join("fake-godot.sh");
            let text = FAKE_ENGINE.replace("__BUILD__", build);
            fs::write(&path, text).expect("the fake engine is written");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                .expect("the fake engine is executable");
            path
        }
    }

    /// The fake engine: imports loudly, then runs the per-case build body.
    const FAKE_ENGINE: &str = r#"#!/bin/bash
for a in "$@"; do
  if [ "$a" = "--import" ]; then
    i=0
    while [ "$i" -lt 3000 ]; do
      printf 'out %s padding padding padding padding padding padding padding padding\n' "$i"
      printf 'err %s padding padding padding padding padding padding padding padding\n' "$i" >&2
      i=$((i+1))
    done
    exit 0
  fi
done
args=("$@")
report="${args[${#args[@]}-1]}"
job="${args[${#args[@]}-2]}"
project="${args[2]}"
__BUILD__
"#;

    /// Returns a build body that writes the scene file.
    fn write_scene() -> String {
        format!(
            "mkdir -p \"$project/framewright/maps/t1\"\n\
             cat > \"$project/{SCENE_PATH}\" <<'SCENE'\nfake scene\nSCENE\n"
        )
    }

    /// Returns a build body that writes the report it is given.
    fn write_report(report: &ExportReport) -> String {
        format!(
            "cat > \"$report\" <<'JSON'\n{}\nJSON\n",
            serde_json::to_string(report).expect("the report serializes")
        )
    }

    /// A success case proves the export accepts a well-formed run.
    #[test]
    fn export_accepts_a_well_formed_run() {
        let harness = Harness::create("ok");
        let job = small_job(&harness.project);
        let body = format!(
            "{}{}",
            write_scene(),
            write_report(&success_report(&job, vec![scene_file()]))
        );
        let tools = harness.tools(&harness.script(&body));

        let report = export_scene(&tools, &job).expect("a well-formed export succeeds");
        assert!(report.ok);
        assert_eq!(report.nodes, job.nodes.len());
        assert_eq!(report.files, vec![scene_file()]);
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
        let body = format!("{}{}", write_scene(), write_report(&report));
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
        let body = format!(
            "{}{}",
            write_scene(),
            write_report(&success_report(&job, vec![file]))
        );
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
        let body = write_report(&success_report(&job, vec![scene_file()]));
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
        let body = format!(
            "{}{}",
            write_scene(),
            write_report(&success_report(&job, vec![file]))
        );
        let tools = harness.tools(&harness.script(&body));

        let error = export_scene(&tools, &job).expect_err("a wrong digest must be rejected");
        assert!(matches!(error, ExportError::Report(_)), "got {error:?}");
        harness.assert_untouched();
    }

    /// A report that speaks another contract revision is rejected.
    #[test]
    fn export_rejects_a_report_with_the_wrong_contract() {
        let harness = Harness::create("contract");
        let job = small_job(&harness.project);
        let mut report = success_report(&job, vec![scene_file()]);
        report.contract = CONTRACT_VERSION + 1;
        let body = format!("{}{}", write_scene(), write_report(&report));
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
        let partial = format!(
            "{}{}",
            write_scene(),
            // The second entry is reported but never written.
            "printf 'stray' > \"$project/framewright/maps/t1/other.txt\"\n",
        );
        let mut report = success_report(
            &job,
            vec![
                scene_file(),
                ExportedFile {
                    path: "framewright/maps/t1/extra.scn".to_string(),
                    sha256: sha256_bytes(b"extra scene\n"),
                },
            ],
        );
        report.diagnostics = job.diagnostics.clone();
        let body = format!("{partial}{}", write_report(&report));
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
        let body = format!(
            "{}{}",
            write_scene(),
            write_report(&success_report(&job, vec![scene_file()]))
        );
        let tools = harness.tools(&harness.script(&body));

        export_scene(&tools, &job).expect("a map scalar is accepted");
        harness.assert_untouched();
    }
}
