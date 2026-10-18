//! Coverage for the job and report wire contract shared with the extension.
//!
//! The engine side deserializes exactly these types into a scene, so the JSON
//! form is a contract: a field the engine does not know, a missing field, an
//! unknown node kind or an unknown scalar kind has to fail loudly instead of
//! being interpreted as something else. The export batch and its report are part
//! of the same contract: a batch carries every rebuilt map's job, so a field the
//! engine does not know there would be read as a scene it was never handed.

use std::path::PathBuf;

use indexmap::IndexMap;
use serde_json::{Value, json};
use tdsheep_forge::compile::map::MapDiagnostics;
use tdsheep_forge::export::{
    AssetFormat, AssetSpec, CONTRACT_VERSION, Color, ExportBatch, ExportBatchReport, ExportJob,
    ExportReport, ExportedFile, MaterialSpec, NodeSpec, Scalar, Transform,
};

/// Returns the diagnostics a synthetic job carries.
fn diagnostics() -> MapDiagnostics {
    MapDiagnostics {
        warnings: vec!["unnamed root artwork".to_string()],
        actionscript_executed: false,
        omitted_bounds_guide_count: 1,
        omitted_text_placement_count: 2,
        default_frame: 0,
        unique_asset_count: 3,
        unique_svg_count: 2,
        unique_png_count: 1,
        baked_effect_groups: 1,
        deduplicated_state_count: 4,
        scene_sprite_count: 3,
        scene_node_count: 9,
        svg_bytes: 4096,
        png_bytes: 2048,
        estimated_texture_bytes_rgba8: 65536,
        rasterizer: Some("resvg".to_string()),
        clip_rect: [0.0, 0.0, 760.0, 650.0],
        clip_rect_source: "m1.frame1 -> MapMc.endX/endY".to_string(),
        export: "m1".to_string(),
        character_id: 79,
        fps: 24.0,
        catalog_keys: vec!["m1".to_string()],
        optimization: None,
    }
}

/// Returns the asset a synthetic job references.
fn asset() -> AssetSpec {
    AssetSpec {
        key: "0123456789abcdef0123".to_string(),
        path: "res://framewright/maps/m1/symbols/0123456789abcdef0123.svg".to_string(),
        format: AssetFormat::Svg,
        svg: "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>".to_string(),
        raster: None,
        bounds: [-1.0, -2.0, 3.0, 4.0],
        raster_scale: 2.0,
        coverage_color: None,
        compression: None,
    }
}

/// Returns a job that exercises every node kind and scalar kind.
fn job() -> ExportJob {
    let mut root_properties = IndexMap::new();
    root_properties.insert(
        "artwork_bounds".to_string(),
        Scalar::Rect([0.0, 0.0, 8.0, 9.0]),
    );
    let mut group_properties = IndexMap::new();
    group_properties.insert("z_index".to_string(), Scalar::Integer(-20));
    group_properties.insert("metadata/label".to_string(), Scalar::Text("bg".to_string()));
    group_properties.insert(
        "metadata/timeline".to_string(),
        Scalar::Map(std::collections::BTreeMap::from([
            ("fps".to_string(), Scalar::Number(25.0)),
            ("sequence".to_string(), Scalar::IntegerList(vec![0, 1, 2])),
            (
                "instance_key".to_string(),
                Scalar::Text("root/1:1".to_string()),
            ),
        ])),
    );
    let mut sprite_properties = IndexMap::new();
    sprite_properties.insert(
        "metadata/authored_color".to_string(),
        Scalar::NumberList(vec![1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0]),
    );
    sprite_properties.insert("centered".to_string(), Scalar::Bool(false));
    let mut uniform_properties = IndexMap::new();
    uniform_properties.insert(
        "row_r".to_string(),
        Scalar::NumberList(vec![1.0, 0.0, 0.0, 0.0]),
    );
    ExportJob {
        contract: CONTRACT_VERSION,
        namespace: "res://framewright".to_string(),
        project_dir: PathBuf::from("/tmp/framewright-export"),
        scene_path: "res://framewright/maps/m1/map.scn".to_string(),
        readable_scene_path: Some("res://framewright/maps/m1/map.tscn".to_string()),
        runtime_script: "res://framewright/scripts/map_scene_2d.gd".to_string(),
        nodes: vec![
            NodeSpec::Node2D {
                name: "Map".to_string(),
                parent: None,
                transform: Transform::identity(),
                z: 0,
                script: Some("res://framewright/scripts/map_scene_2d.gd".to_string()),
                properties: root_properties,
            },
            NodeSpec::CanvasGroup {
                name: "bg".to_string(),
                parent: 0,
                transform: Transform([1.0, 0.0, 0.0, 1.0, 5.5, -2.5]),
                properties: group_properties,
            },
            NodeSpec::Sprite2D {
                name: "Art".to_string(),
                parent: 1,
                texture: "res://framewright/maps/m1/symbols/0123456789abcdef0123.svg".to_string(),
                transform: Transform([0.5, 0.0, 0.0, 0.5, -1.0, -2.0]),
                color: Color([1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0]),
                material: Some(MaterialSpec {
                    shader: "res://framewright/shaders/map_color_transform.gdshader".to_string(),
                    uniforms: uniform_properties,
                }),
                properties: sprite_properties,
            },
            NodeSpec::Polygon2D {
                name: "Fill1".to_string(),
                parent: 1,
                points: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                color: [1.0, 1.0, 1.0, 1.0],
                vertex_colors: vec![[0.5, 0.25, 0.125, 1.0]; 4],
                polygons: vec![vec![0, 1, 2, 3]],
                transform: Transform::identity(),
                properties: IndexMap::new(),
            },
        ],
        assets: vec![asset(), plane_asset()],
        diagnostics: diagnostics(),
    }
}

/// Returns the asset a coverage plane is delivered as.
fn plane_asset() -> AssetSpec {
    AssetSpec {
        key: "0123456789abcdef0124".to_string(),
        path: "res://framewright/maps/m1/symbols/0123456789abcdef0124.png".to_string(),
        format: AssetFormat::Png,
        svg: String::new(),
        raster: Some("cGxhbmU=".to_string()),
        bounds: [0.0, 0.0, 2.0, 2.0],
        raster_scale: 1.0,
        coverage_color: Some([0.25, 0.5, 0.75, 1.0]),
        compression: None,
    }
}

/// Returns a report that describes one export.
fn report() -> ExportReport {
    ExportReport {
        contract: CONTRACT_VERSION,
        ok: true,
        files: vec![
            ExportedFile {
                path: "framewright/maps/m1/map.scn".to_string(),
                sha256: "a".repeat(64),
            },
            ExportedFile {
                path: "framewright/maps/m1/map.tscn".to_string(),
                sha256: "b".repeat(64),
            },
        ],
        nodes: 4,
        diagnostics: diagnostics(),
        errors: Vec::new(),
    }
}

/// Encodes a job, decodes it again and returns the decoded value.
fn round_trip(job: &ExportJob) -> Value {
    let encoded = serde_json::to_value(job).expect("a job encodes");
    let decoded: ExportJob = serde_json::from_value(encoded.clone()).expect("a job decodes");
    assert_eq!(&decoded, job, "the job survives a round trip");
    let encoded_report = serde_json::to_value(report()).expect("a report encodes");
    let decoded_report: ExportReport =
        serde_json::from_value(encoded_report.clone()).expect("a report decodes");
    assert_eq!(decoded_report, report(), "the report survives a round trip");
    encoded
}

#[test]
fn the_job_round_trips_and_names_its_node_kinds() {
    let encoded = round_trip(&job());
    assert_eq!(encoded["contract"], json!(CONTRACT_VERSION));
    assert_eq!(encoded["nodes"][0]["kind"], json!("node2d"));
    assert_eq!(encoded["nodes"][1]["kind"], json!("canvas_group"));
    assert_eq!(encoded["nodes"][2]["kind"], json!("sprite2d"));
    assert_eq!(encoded["nodes"][0]["parent"], Value::Null);
    assert_eq!(encoded["nodes"][1]["parent"], json!(0));
    assert_eq!(encoded["assets"][0]["format"], json!("svg"));
    assert_eq!(
        encoded["readable_scene_path"],
        json!("res://framewright/maps/m1/map.tscn")
    );
}

#[test]
fn solid_geometry_and_a_coverage_plane_travel_with_their_job() {
    // A tiling's solid cells are one polygon node with per-vertex fills and the
    // index lists of its outlines, and a coverage plane is a sprite drawn in the
    // color the asset carries; both survive the wire form unchanged.
    let encoded = round_trip(&job());
    assert_eq!(encoded["nodes"][3]["kind"], json!("polygon2d"));
    assert_eq!(encoded["nodes"][3]["points"][1], json!([1.0, 0.0]));
    assert_eq!(
        encoded["nodes"][3]["vertex_colors"][0],
        json!([0.5, 0.25, 0.125, 1.0])
    );
    assert_eq!(encoded["nodes"][3]["polygons"], json!([[0, 1, 2, 3]]));
    assert_eq!(encoded["assets"][1]["format"], json!("png"));
    assert_eq!(
        encoded["assets"][1]["coverage_color"],
        json!([0.25, 0.5, 0.75, 1.0])
    );
    assert_eq!(encoded["assets"][0]["coverage_color"], Value::Null);
}

#[test]
fn a_scalar_keeps_the_type_of_its_value() {
    let encoded = round_trip(&job());
    let properties = &encoded["nodes"][1]["properties"];
    assert_eq!(properties["z_index"]["kind"], json!("integer"));
    assert_eq!(properties["z_index"]["value"], json!(-20));
    assert_eq!(properties["metadata/timeline"]["kind"], json!("map"));
    assert_eq!(
        properties["metadata/timeline"]["value"]["sequence"],
        json!({"kind": "integer_list", "value": [0, 1, 2]})
    );
    let root = &encoded["nodes"][0]["properties"]["artwork_bounds"];
    assert_eq!(root["kind"], json!("rect"));
    assert_eq!(root["value"], json!([0.0, 0.0, 8.0, 9.0]));
    let color = &encoded["nodes"][2]["properties"]["metadata/authored_color"];
    assert_eq!(color["kind"], json!("number_list"));
}

#[test]
fn an_unknown_job_field_is_rejected() {
    let mut encoded = serde_json::to_value(job()).expect("a job encodes");
    encoded["extra"] = json!(1);
    let error = serde_json::from_value::<ExportJob>(encoded).expect_err("the field is unknown");
    assert!(error.to_string().contains("extra"), "unexpected: {error}");
}

#[test]
fn a_missing_job_field_is_rejected() {
    let mut encoded = serde_json::to_value(job()).expect("a job encodes");
    let object = encoded.as_object_mut().expect("a job is an object");
    object.remove("scene_path");
    let error = serde_json::from_value::<ExportJob>(encoded).expect_err("the field is required");
    assert!(
        error.to_string().contains("scene_path"),
        "unexpected: {error}"
    );
}

#[test]
fn an_unknown_node_kind_is_rejected() {
    let mut encoded = serde_json::to_value(job()).expect("a job encodes");
    encoded["nodes"][0]["kind"] = json!("mesh_instance");
    let error = serde_json::from_value::<ExportJob>(encoded).expect_err("the kind is unknown");
    assert!(
        error.to_string().contains("mesh_instance"),
        "unexpected: {error}"
    );
}

#[test]
fn an_unknown_node_property_is_rejected() {
    let mut encoded = serde_json::to_value(job()).expect("a job encodes");
    encoded["nodes"][0]["mesh"] = json!("res://mesh.obj");
    let error = serde_json::from_value::<ExportJob>(encoded).expect_err("the field is unknown");
    assert!(error.to_string().contains("mesh"), "unexpected: {error}");
}

#[test]
fn an_unknown_asset_format_is_rejected() {
    let mut encoded = serde_json::to_value(job()).expect("a job encodes");
    encoded["assets"][0]["format"] = json!("ktx2");
    let error = serde_json::from_value::<ExportJob>(encoded).expect_err("the format is unknown");
    assert!(error.to_string().contains("ktx2"), "unexpected: {error}");
}

#[test]
fn an_unknown_scalar_kind_is_rejected() {
    let mut encoded = serde_json::to_value(job()).expect("a job encodes");
    encoded["nodes"][1]["properties"]["z_index"] = json!({"kind": "vector", "value": [1, 2]});
    let error = serde_json::from_value::<ExportJob>(encoded).expect_err("the kind is unknown");
    assert!(error.to_string().contains("vector"), "unexpected: {error}");
}

#[test]
fn an_unhashed_report_file_is_rejected() {
    let mut encoded = serde_json::to_value(report()).expect("a report encodes");
    let file = encoded["files"][0]
        .as_object_mut()
        .expect("a file is an object");
    file.remove("sha256");
    let error = serde_json::from_value::<ExportReport>(encoded).expect_err("the hash is required");
    assert!(error.to_string().contains("sha256"), "unexpected: {error}");
}

#[test]
fn an_unknown_report_field_is_rejected() {
    let mut encoded = serde_json::to_value(report()).expect("a report encodes");
    encoded["timings"] = json!([1, 2]);
    let error = serde_json::from_value::<ExportReport>(encoded).expect_err("the field is unknown");
    assert!(error.to_string().contains("timings"), "unexpected: {error}");
}

#[test]
fn the_contract_revision_is_recorded_in_both_directions() {
    let encoded = round_trip(&job());
    assert_eq!(encoded["contract"], json!(CONTRACT_VERSION));
    let mut stale = serde_json::to_value(job()).expect("a job encodes");
    stale["contract"] = json!(CONTRACT_VERSION + 1);
    let job: ExportJob = serde_json::from_value(stale).expect("the job still decodes");
    assert_ne!(job.contract, CONTRACT_VERSION);
}

/// Returns the batch of one job, as a build that rebuilt one map sends.
fn batch() -> ExportBatch {
    ExportBatch {
        contract: CONTRACT_VERSION,
        jobs: vec![job()],
    }
}

/// Returns the batch report that answers [`batch`].
fn batch_report() -> ExportBatchReport {
    ExportBatchReport {
        contract: CONTRACT_VERSION,
        reports: vec![report()],
    }
}

#[test]
fn the_batch_round_trips_and_carries_its_jobs_in_order() {
    let batch = batch();
    let encoded = serde_json::to_value(&batch).expect("a batch encodes");
    let decoded: ExportBatch = serde_json::from_value(encoded.clone()).expect("a batch decodes");
    assert_eq!(decoded, batch, "the batch survives a round trip");
    assert_eq!(encoded["contract"], json!(CONTRACT_VERSION));
    assert_eq!(
        encoded["jobs"][0]["scene_path"],
        json!("res://framewright/maps/m1/map.scn")
    );
    let report = batch_report();
    let encoded = serde_json::to_value(&report).expect("a batch report encodes");
    let decoded: ExportBatchReport =
        serde_json::from_value(encoded.clone()).expect("a batch report decodes");
    assert_eq!(decoded, report, "the batch report survives a round trip");
    assert_eq!(encoded["reports"][0]["nodes"], json!(4));
    assert_eq!(encoded["reports"][0]["contract"], json!(CONTRACT_VERSION));
}

#[test]
fn an_unknown_batch_field_is_rejected() {
    let mut encoded = serde_json::to_value(batch()).expect("a batch encodes");
    encoded["timings"] = json!([1, 2]);
    let error = serde_json::from_value::<ExportBatch>(encoded).expect_err("the field is unknown");
    assert!(error.to_string().contains("timings"), "unexpected: {error}");
}

#[test]
fn a_missing_batch_field_is_rejected() {
    let mut encoded = serde_json::to_value(batch()).expect("a batch encodes");
    encoded
        .as_object_mut()
        .expect("a batch is an object")
        .remove("jobs");
    let error = serde_json::from_value::<ExportBatch>(encoded).expect_err("the field is required");
    assert!(error.to_string().contains("jobs"), "unexpected: {error}");
}

#[test]
fn an_unknown_batch_report_field_is_rejected() {
    let mut encoded = serde_json::to_value(batch_report()).expect("a batch report encodes");
    encoded["timings"] = json!(3);
    let error =
        serde_json::from_value::<ExportBatchReport>(encoded).expect_err("the field is unknown");
    assert!(error.to_string().contains("timings"), "unexpected: {error}");
}

#[test]
fn a_missing_batch_report_field_is_rejected() {
    let mut encoded = serde_json::to_value(batch_report()).expect("a batch report encodes");
    encoded
        .as_object_mut()
        .expect("a batch report is an object")
        .remove("reports");
    let error =
        serde_json::from_value::<ExportBatchReport>(encoded).expect_err("the field is required");
    assert!(error.to_string().contains("reports"), "unexpected: {error}");
}
