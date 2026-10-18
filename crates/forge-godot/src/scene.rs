//! The exported class that builds, saves and inspects one batch of map scenes.
//!
//! One run is one batch, and a batch carries every scene a build rebuilt: the
//! class the bootstrap script instantiates reads the batch, then constructs,
//! packs, saves (and, when a job asks, writes in text), loads back and inspects
//! each scene on its own. A scene that cannot be built is recorded as that
//! scene's failure and the batch keeps going, so one bad map never hides the
//! rest. Nothing the engine wrote is taken on trust: the report's file entries
//! carry the digest of the bytes that are on disk, and the node count, names,
//! engine types, transforms, z indices and metadata in a report are the ones the
//! *saved* scene has.
//!
//! The scene has to be the same bytes every time the same job is built, because
//! the delivery's hash is what makes it reproducible. Two things would break
//! that and are handled here: nodes are created in the job's order (so the
//! variant table, the name table and every subresource are laid out the same
//! way), and the unique scene ids `PackedScene::pack` hands out are random, so
//! they are replaced with a deterministic assignment through the packed scene's
//! own `_bundled` property before anything is saved.
// The `#[class(init)]` glue on the builder expands to a constructor that names
// the `base` field twice, which `clippy::redundant_field_names` reads as a
// redundant field name; the generated impl is not inside the struct, so only a
// module-level allow reaches it.
#![allow(clippy::redundant_field_names)]

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use godot::builtin::{
    Color, GString, PackedInt32Array, PackedStringArray, PackedVector2Array, Transform2D, VarArray,
    VarDictionary, Variant, VariantType, Vector2, real,
};
use godot::classes::resource_saver::SaverFlags;
use godot::classes::{Node, PackedScene, ProjectSettings, ResourceSaver};
use godot::global::Error;
use godot::prelude::*;
use sha2::{Digest, Sha256};
use tdsheep_forge::export::{
    ExportBatchReport, ExportJob, ExportReport, ExportedFile, NodeSpec, Scalar,
};

use crate::job::{self, JobFailure};
use crate::nodes;

/// Exit code of a run that wrote the batch report.
pub const SUCCESS: i32 = 0;
/// Exit code of a run that did not write a report.
pub const FAILURE: i32 = 1;
/// Exit code of a batch this library was not built for.
pub const CONTRACT_MISMATCH: i32 = 2;

/// The prefix of a project-relative resource path.
const RES_PREFIX: &str = "res://";

/// The bookkeeping a scene carries for nodes it does not save as plain
/// children and for the scene it inherits from.
///
/// A scene built from scratch has none of it: `node_paths` and `id_paths` (the
/// node paths a node's stored name could not express) and `editable_instances`
/// (the instance roots the editor may edit in place) come back empty, and
/// `base_scene` (the scene this one inherits) is absent. They are *checked*
/// rather than cleared, because the packed scene re-derives its dictionary from
/// the engine's own scene state: an entry it emits empty is emitted again
/// whatever the dictionary says, and a non-empty one would mean the scene is not
/// the flat tree the job describes. The one entry that does have to change is
/// `node_ids`, which [`Outcome::assign_node_ids`] replaces.
const EMPTY_BOOKKEEPING: [&str; 3] = ["node_paths", "id_paths", "editable_instances"];

/// The class the export project's bootstrap script instantiates.
///
/// It holds no state: every call reads the job it is given and writes the
/// report it is asked for.
#[derive(GodotClass)]
#[class(base = RefCounted, init)]
pub struct ForgeGodotSceneBuilder {
    base: Base<RefCounted>,
}

#[godot_api]
impl ForgeGodotSceneBuilder {
    /// Builds every scene of the batch at `batch_path` and writes the report to
    /// `report_path`.
    ///
    /// Returns [`SUCCESS`] when the report was written, [`FAILURE`] when it was
    /// not, and [`CONTRACT_MISMATCH`] when the batch speaks a revision this
    /// library was not built for. A scene the engine could not build is reported
    /// as that scene's failure inside the report and never stops the batch. Both
    /// paths may be `res://` paths or paths on disk.
    #[func]
    fn build(&self, batch_path: GString, report_path: GString) -> i32 {
        let report_path = globalize(&report_path.to_string());
        let batch_path = globalize(&batch_path.to_string());
        match run(&batch_path, &report_path) {
            Ok(code) => code,
            Err(failure) => failure.finish(),
        }
    }
}

/// One batch, from the batch it read to the report it wrote.
fn run(batch_path: &Path, report_path: &Path) -> Result<i32, JobFailure> {
    let batch = job::read_batch(batch_path)?;
    let mut reports = Vec::with_capacity(batch.jobs.len());
    for job in batch.jobs {
        let mut outcome = Outcome::new(job);
        outcome.export();
        let report = outcome.report();
        // A scene that could not be built is that scene's failure and never the
        // run's: the batch keeps building the rest. The diagnosis travels in the
        // report, and the log line repeats it for a reader without looking like
        // an engine error, which would fail the whole run on the host side.
        if !report.ok {
            for error in &report.errors {
                godot_print!("forge-godot: the scene export failed: {error}");
            }
        }
        reports.push(report);
    }
    let report = ExportBatchReport {
        contract: tdsheep_forge::export::CONTRACT_VERSION,
        reports,
    };
    // A run that wrote the report succeeds even when a scene failed: a failed
    // scene is the host's to attribute, and a nonzero exit here would fail every
    // other scene in the batch with it.
    match job::write_report(report_path, &report) {
        Ok(()) => Ok(SUCCESS),
        Err(detail) => {
            godot_error!("{detail}");
            Ok(FAILURE)
        }
    }
}

/// What one scene's export accumulates before it is written as its report.
struct Outcome {
    /// The job the export runs from.
    job: ExportJob,
    /// Every file the export wrote, with its digest.
    files: Vec<ExportedFile>,
    /// How many nodes the saved scene holds.
    nodes: usize,
    /// Everything that went wrong.
    errors: Vec<String>,
}

impl Outcome {
    /// Starts an export.
    fn new(job: ExportJob) -> Self {
        Self {
            job,
            files: Vec::new(),
            nodes: 0,
            errors: Vec::new(),
        }
    }

    /// The report of this export.
    fn report(self) -> ExportReport {
        ExportReport {
            contract: tdsheep_forge::export::CONTRACT_VERSION,
            ok: self.errors.is_empty(),
            files: self.files,
            nodes: self.nodes,
            diagnostics: self.job.diagnostics,
            errors: self.errors,
        }
    }

    /// Builds the scene, saves it, and inspects what was saved.
    fn export(&mut self) {
        let scene_path = self.job.scene_path.clone();
        let readable_path = self.job.readable_scene_path.clone();
        let mut scene = nodes::build(&self.job);
        self.errors.append(&mut scene.errors);
        let Some(root) = scene.root() else {
            self.errors.push(
                "the export job describes no nodes, so there is no scene to build".to_string(),
            );
            return;
        };
        let mut packed = PackedScene::new_gd();
        let packed_error = packed.pack(&root);
        if packed_error != Error::OK {
            self.errors
                .push(format!("the scene could not be packed: {packed_error:?}"));
            scene.free();
            return;
        }
        self.assign_node_ids(&mut packed);
        if let Err(detail) = save_scene(&packed, &scene_path, true) {
            self.errors.push(detail);
            scene.free();
            return;
        }
        if let Some(path) = &readable_path
            && let Err(detail) = save_scene(&packed, path, false)
        {
            self.errors.push(detail);
        }
        self.record(&scene_path, readable_path.as_deref());
        self.inspect(&scene_path);
        scene.free();
    }

    /// Replaces the random unique scene ids the pack assigned.
    ///
    /// `PackedScene::pack` hands every node an id it draws from the engine's UID
    /// generator, and those ids are saved in both scene formats (`node_ids` in
    /// the compressed one, `unique_id=` in the readable one), so two builds of
    /// the same job would never be the same bytes. An id only has to be positive
    /// and different from every other node's, so the job's own order is the
    /// assignment: node `i` gets id `i + 1`.
    ///
    /// The packed scene reads its ids back out of `_bundled`, which is its scene
    /// state, and it only takes them over when the dictionary carries the key:
    /// removing the entry leaves the ids the pack produced in place, so the
    /// dictionary is written back with the assignment in it and read back to
    /// confirm the engine took it.
    fn assign_node_ids(&mut self, packed: &mut Gd<PackedScene>) {
        let Some(mut bundled) = dictionary(packed, &mut self.errors) else {
            return;
        };
        let mut ids = PackedInt32Array::new();
        for index in 0..self.job.nodes.len() {
            ids.push((index + 1) as i32);
        }
        let assigned = ids.to_vec();
        bundled.set("node_ids", &ids);
        packed.set("_bundled", &bundled.to_variant());
        let Some(stored) = dictionary(packed, &mut self.errors) else {
            return;
        };
        let stored_ids = stored
            .get("node_ids")
            .and_then(|value| value.try_to::<PackedInt32Array>().ok());
        match stored_ids {
            Some(ids) if ids.as_slice() == assigned.as_slice() => {}
            Some(ids) => self.errors.push(format!(
                "the packed scene kept the ids {:?} where the deterministic assignment is {assigned:?}",
                ids.to_vec()
            )),
            None => self
                .errors
                .push("the packed scene carries no `node_ids` after the assignment".to_string()),
        }
    }

    /// Records the digest of every file the export wrote.
    fn record(&mut self, scene_path: &str, readable_path: Option<&str>) {
        for path in std::iter::once(scene_path).chain(readable_path) {
            match recorded_file(path) {
                Ok(file) => self.files.push(file),
                Err(detail) => self.errors.push(detail),
            }
        }
    }

    /// Loads the saved scene and compares it with the job.
    fn inspect(&mut self, scene_path: &str) {
        let stored = match try_load::<PackedScene>(scene_path) {
            Ok(stored) => stored,
            Err(error) => {
                self.errors.push(format!(
                    "the saved scene `{scene_path}` could not be loaded: {error}"
                ));
                return;
            }
        };
        self.assert_no_bookkeeping(&stored, scene_path);
        let Some(instance) = stored.instantiate() else {
            self.errors.push(format!(
                "the saved scene `{scene_path}` could not be instantiated"
            ));
            return;
        };
        let children = self.expected_children();
        let mut pending = vec![(0usize, instance.clone())];
        let mut counted = 0usize;
        while let Some((index, node)) = pending.pop() {
            counted += 1;
            compare_node(&self.job.nodes, index, &node, &mut self.errors);
            let expected = &children[index];
            let actual = node.get_children();
            if actual.len() != expected.len() {
                self.errors.push(format!(
                    "node `{}` was saved with {} children where the job asks for {}",
                    self.job.nodes[index].name(),
                    actual.len(),
                    expected.len()
                ));
            }
            let mut resolved = Vec::with_capacity(expected.len());
            for (position, child) in expected.iter().enumerate() {
                match actual.get(position) {
                    Some(node) => resolved.push((*child, node)),
                    None => self.errors.push(format!(
                        "node `{}` has no child at position {position}, where the job asks for `{}`",
                        self.job.nodes[index].name(),
                        self.job.nodes[*child].name()
                    )),
                }
            }
            for entry in resolved.into_iter().rev() {
                pending.push(entry);
            }
        }
        self.nodes = counted;
        if instance.is_instance_valid() {
            instance.free();
        }
        if counted != self.job.nodes.len() {
            self.errors.push(format!(
                "the saved scene holds {counted} nodes where the job describes {}",
                self.job.nodes.len()
            ));
        }
    }

    /// The child indices of every job node, in the order the job lists them.
    fn expected_children(&self) -> Vec<Vec<usize>> {
        let mut children = vec![Vec::new(); self.job.nodes.len()];
        for (index, spec) in self.job.nodes.iter().enumerate() {
            if let Some(parent) = spec.parent()
                && parent < index
            {
                children[parent].push(index);
            }
        }
        children
    }

    /// Asserts that the saved scene holds no ID-based node path and no
    /// inherited-instance structure, and that it kept the assigned node ids.
    fn assert_no_bookkeeping(&mut self, stored: &Gd<PackedScene>, scene_path: &str) {
        let Some(bundled) = dictionary(stored, &mut self.errors) else {
            return;
        };
        let mut reported: Vec<String> = Vec::new();
        for key in EMPTY_BOOKKEEPING {
            match bundled.get(key) {
                Some(value) if !empty(&value) => self.errors.push(format!(
                    "the saved scene `{scene_path}` holds `{key}` = {value}, which a scene built from scratch never has"
                )),
                Some(value) => reported.push(format!("{key}={value}")),
                None => reported.push(format!("{key}=<absent>")),
            }
        }
        match bundled.get("base_scene") {
            Some(value) => {
                reported.push(format!("base_scene={value}"));
                if value.try_to::<i64>().ok() != Some(-1) {
                    self.errors.push(format!(
                        "the saved scene `{scene_path}` inherits from another scene (`base_scene` = {value})"
                    ));
                }
            }
            None => reported.push("base_scene=<absent>".to_string()),
        }
        let ids = bundled
            .get("node_ids")
            .and_then(|value| value.try_to::<PackedInt32Array>().ok())
            .map(|ids| ids.to_vec());
        reported.push(format!("node_ids={ids:?}"));
        godot_print!(
            "forge-godot: saved scene bookkeeping: {}",
            reported.join(", ")
        );
    }
}

/// The packed scene's `_bundled` dictionary.
fn dictionary(packed: &Gd<PackedScene>, errors: &mut Vec<String>) -> Option<VarDictionary> {
    match packed.get("_bundled").try_to::<VarDictionary>() {
        Ok(bundled) => Some(bundled),
        Err(error) => {
            errors.push(format!(
                "the packed scene carries no `_bundled` dictionary: {error}"
            ));
            None
        }
    }
}

/// Whether a bookkeeping entry holds nothing.
fn empty(value: &Variant) -> bool {
    match value.get_type() {
        VariantType::ARRAY => value
            .try_to::<VarArray>()
            .is_ok_and(|array| array.is_empty()),
        VariantType::DICTIONARY => value
            .try_to::<VarDictionary>()
            .is_ok_and(|dictionary| dictionary.is_empty()),
        VariantType::PACKED_INT32_ARRAY => value
            .try_to::<PackedInt32Array>()
            .is_ok_and(|array| array.is_empty()),
        VariantType::PACKED_STRING_ARRAY => value
            .try_to::<PackedStringArray>()
            .is_ok_and(|array| array.is_empty()),
        _ => false,
    }
}

/// Saves a packed scene, compressed for the delivered scene and plain for the
/// readable one.
fn save_scene(scene: &Gd<PackedScene>, path: &str, compress: bool) -> Result<(), String> {
    let directory = globalize(path_prefix(path));
    fs::create_dir_all(&directory)
        .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
    let mut flags = SaverFlags::NONE;
    if compress {
        flags |= SaverFlags::COMPRESS;
    }
    let mut saver = ResourceSaver::singleton();
    let error = saver.save_ex(scene).path(path).flags(flags).done();
    if error == Error::OK {
        Ok(())
    } else {
        Err(format!("could not save the scene to `{path}`: {error:?}"))
    }
}

/// The digest of one written file, as the report names it.
fn recorded_file(res_path: &str) -> Result<ExportedFile, String> {
    let relative = res_path.strip_prefix(RES_PREFIX).ok_or_else(|| {
        format!("the job names the scene `{res_path}`, which is not a `{RES_PREFIX}` path")
    })?;
    let absolute = globalize(res_path);
    let bytes = fs::read(&absolute).map_err(|error| {
        format!(
            "could not read the scene that was written to {}: {error}",
            absolute.display()
        )
    })?;
    let mut sha256 = String::with_capacity(64);
    for byte in Sha256::digest(&bytes) {
        let _ = write!(sha256, "{byte:02x}");
    }
    Ok(ExportedFile {
        path: relative.to_string(),
        sha256,
    })
}

/// Whether one saved transform is the transform the job asked for.
///
/// The engine reads a `Node2D` transform back through its own decomposition into
/// position, rotation, scale and skew and recomposes the matrix from those, so a
/// transform that carries a skew or a reflection — which every scaled map
/// placement does — comes back with the precision of that round trip: a job value
/// of exactly zero is reported as `-9.4e-08`, and a rotated placement of scale
/// `~3` is reported with `2.3e-05` on one coefficient. The comparison allows
/// `1e-04` per magnitude, which covers that round trip and is still two orders of
/// magnitude below any transform that actually changed.
fn same_transform(actual: Transform2D, expected: Transform2D) -> bool {
    let component =
        |actual: real, expected: real| (actual - expected).abs() <= 1e-4 * expected.abs().max(1.0);
    let column = |actual: Vector2, expected: Vector2| {
        component(actual.x, expected.x) && component(actual.y, expected.y)
    };
    column(actual.a, expected.a)
        && column(actual.b, expected.b)
        && column(actual.origin, expected.origin)
}

/// Whether a saved polygon outlines the points the job asked for.
///
/// A point is stored as two 32-bit floats, so the comparison allows the same
/// tolerance per coordinate as the transform comparison does, and a saved
/// outline of another length is a different polygon whatever the tolerances say.
fn same_polygon(actual: &PackedVector2Array, expected: &[[f64; 2]]) -> bool {
    if actual.len() != expected.len() {
        return false;
    }
    expected.iter().enumerate().all(|(index, [x, y])| {
        let Some(point) = actual.get(index) else {
            return false;
        };
        let component = |actual: real, expected: f64| {
            (actual - expected as real).abs() <= (1e-4 * expected.abs()) as real
        };
        component(point.x, *x) && component(point.y, *y)
    })
}

/// Whether one saved per-vertex color list is the list the job asked for.
///
/// A color is stored as four 32-bit floats, so the comparison allows a tolerance
/// per component; the stored value comes from the same 32-bit conversion the job
/// value went through, so the difference is a rounding step and never a color
/// that actually changed. A saved list of another length is a different
/// polygon whatever the tolerances say.
fn same_vertex_colors(actual: &PackedColorArray, expected: &[[f64; 4]]) -> bool {
    if actual.len() != expected.len() {
        return false;
    }
    let component = |actual: real, expected: f64| {
        (actual - expected as real).abs() <= (1e-6 * expected.abs()) as real
    };
    expected.iter().enumerate().all(|(index, color)| {
        let Some(actual) = actual.get(index) else {
            return false;
        };
        component(actual.r, color[0])
            && component(actual.g, color[1])
            && component(actual.b, color[2])
            && component(actual.a, color[3])
    })
}

/// Whether one saved list of outline index lists is the list the job asked for.
///
/// Every entry has to be an index list of the same length and the same indices,
/// in the same order: the outlines are what makes one node draw several
/// rectangles, and an engine that stored them differently would draw the
/// rectangles joined.
fn same_outlines(actual: &VarArray, expected: &[Vec<i32>]) -> bool {
    if actual.len() != expected.len() {
        return false;
    }
    expected.iter().enumerate().all(|(index, expected)| {
        let Some(value) = actual.get(index) else {
            return false;
        };
        let Ok(actual) = value.try_to::<PackedInt32Array>() else {
            return false;
        };
        actual.len() == expected.len()
            && expected
                .iter()
                .enumerate()
                .all(|(index, value)| actual.get(index) == Some(*value))
    })
}

/// Compares one saved node with the job node at `index`.
fn compare_node(specs: &[NodeSpec], index: usize, node: &Gd<Node>, errors: &mut Vec<String>) {
    let spec = &specs[index];
    let name = spec.name();
    let actual_name = node.get_name().to_string();
    if actual_name != name {
        errors.push(format!(
            "node {index} was saved as `{actual_name}` where the job names it `{name}`"
        ));
    }
    let actual_class = node.get_class().to_string();
    let expected_class = class_name(spec);
    if actual_class != expected_class {
        errors.push(format!(
            "node `{name}` was saved as a {actual_class} where the job asks for a {expected_class}"
        ));
    }
    let expected_transform = nodes::transform_of(spec.transform());
    match node.get("transform").try_to::<Transform2D>() {
        Ok(actual) if same_transform(actual, expected_transform) => {}
        Ok(actual) => errors.push(format!(
            "node `{name}` was saved with the transform {actual} where the job asks for {expected_transform}"
        )),
        Err(error) => errors.push(format!(
            "node `{name}` was saved without a transform: {error}"
        )),
    }
    let expected_z = expected_z(spec);
    match node.get("z_index").try_to::<i64>() {
        Ok(actual) if actual == expected_z => {}
        Ok(actual) => errors.push(format!(
            "node `{name}` was saved with z index {actual} where the job asks for {expected_z}"
        )),
        Err(error) => errors.push(format!(
            "node `{name}` was saved without a z index: {error}"
        )),
    }
    if let NodeSpec::Node2D {
        script: Some(path), ..
    } = spec
    {
        match node.get_script() {
            Some(script) if script.get_path().to_string() == *path => {}
            Some(script) => errors.push(format!(
                "node `{name}` was saved with the script `{}` where the job asks for `{path}`",
                script.get_path()
            )),
            None => errors.push(format!(
                "node `{name}` was saved without the script `{path}`"
            )),
        }
    }
    // The authored color travels as metadata: the engine writes it from the
    // sprite's own field, and a job may carry it as an explicit
    // `metadata/authored_color` value as well, which the loop below checks.
    if let NodeSpec::Sprite2D { color, .. } = spec
        && !spec.properties().contains_key("metadata/authored_color")
    {
        let expected = nodes::authored_color(*color).to_variant();
        let actual = node.get_meta("authored_color");
        if actual != expected {
            errors.push(format!(
                "sprite `{name}` was saved with the authored color {actual} where the job asks for {expected}"
            ));
        }
    }
    if let NodeSpec::Polygon2D {
        points,
        color,
        vertex_colors,
        polygons,
        ..
    } = spec
    {
        match node.get("polygon").try_to::<PackedVector2Array>() {
            Ok(actual) if same_polygon(&actual, points) => {}
            Ok(actual) => errors.push(format!(
                "polygon `{name}` was saved with {} outline points where the job asks for {}",
                actual.len(),
                points.len()
            )),
            Err(error) => errors.push(format!(
                "polygon `{name}` was saved without an outline: {error}"
            )),
        }
        let expected = Color::from_rgba(
            color[0] as real,
            color[1] as real,
            color[2] as real,
            color[3] as real,
        );
        match node.get("color").try_to::<Color>() {
            Ok(actual) if actual == expected => {}
            Ok(actual) => errors.push(format!(
                "polygon `{name}` was saved with the fill {actual} where the job asks for {expected}"
            )),
            Err(error) => errors.push(format!(
                "polygon `{name}` was saved without a fill color: {error}"
            )),
        }
        // A tiling draws several solid rectangles with one node, so the fills it
        // asked for are per vertex and the outlines it asked for are listed. Both
        // are optional: a single polygon of one color carries neither, and the
        // engine only saves the lists it was given.
        if !vertex_colors.is_empty() {
            match node.get("vertex_colors").try_to::<PackedColorArray>() {
                Ok(actual) if same_vertex_colors(&actual, vertex_colors) => {}
                Ok(actual) => errors.push(format!(
                    "polygon `{name}` was saved with {} vertex colors where the job asks for {}",
                    actual.len(),
                    vertex_colors.len()
                )),
                Err(error) => errors.push(format!(
                    "polygon `{name}` was saved without vertex colors: {error}"
                )),
            }
        }
        if !polygons.is_empty() {
            match node.get("polygons").try_to::<VarArray>() {
                Ok(actual) if same_outlines(&actual, polygons) => {}
                Ok(actual) => errors.push(format!(
                    "polygon `{name}` was saved with {} separate outlines where the job asks for {}",
                    actual.len(),
                    polygons.len()
                )),
                Err(error) => errors.push(format!(
                    "polygon `{name}` was saved without separate outlines: {error}"
                )),
            }
        }
    }
    for (key, scalar) in spec.properties() {
        let Some(meta) = key.strip_prefix("metadata/") else {
            continue;
        };
        if !node.has_meta(meta) {
            errors.push(format!("node `{name}` was saved without the meta `{key}`"));
            continue;
        }
        let expected = nodes::variant_of(scalar);
        let actual = node.get_meta(meta);
        if actual != expected {
            errors.push(format!(
                "node `{name}` was saved with the meta `{key}` as {actual} where the job asks for {expected}"
            ));
        }
    }
}

/// The engine class one job node becomes.
fn class_name(spec: &NodeSpec) -> &'static str {
    match spec {
        NodeSpec::Node2D { .. } => "Node2D",
        NodeSpec::Sprite2D { .. } => "Sprite2D",
        NodeSpec::CanvasGroup { .. } => "CanvasGroup",
        NodeSpec::Polygon2D { .. } => "Polygon2D",
    }
}

/// The z index the job asks one node to have.
///
/// A `Node2D` carries its z index as its own field and the others carry it as a
/// property; an explicit property wins, because that is the order the node was
/// configured in.
fn expected_z(spec: &NodeSpec) -> i64 {
    let own = match spec {
        NodeSpec::Node2D { z, .. } => i64::from(*z),
        NodeSpec::Sprite2D { .. } | NodeSpec::CanvasGroup { .. } | NodeSpec::Polygon2D { .. } => 0,
    };
    match spec.properties().get("z_index") {
        Some(Scalar::Integer(value)) => *value,
        _ => own,
    }
}

/// Returns an absolute path for a `res://` path, and the path itself for
/// anything else.
fn globalize(path: &str) -> PathBuf {
    if path.starts_with(RES_PREFIX) {
        PathBuf::from(
            ProjectSettings::singleton()
                .globalize_path(path)
                .to_string(),
        )
    } else {
        PathBuf::from(path)
    }
}

/// Returns everything up to the last separator of a resource path.
fn path_prefix(path: &str) -> &str {
    match path.rfind('/') {
        Some(index) if index >= RES_PREFIX.len() => &path[..index],
        _ => RES_PREFIX,
    }
}
