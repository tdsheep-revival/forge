//! Construction of the engine objects the job describes.
//!
//! Every node is created, named and configured before it is linked into the
//! tree, in the order the job lists them, because that order is the sibling
//! order the delivered scene keeps. The two identities a saved scene depends on
//! are set explicitly: a node is given the job's name with `set_name` (a node
//! whose name the engine picked would be saved under that name) and every
//! descendant is given the scene root as its `owner` (a node the scene does not
//! own is not part of it).
//!
//! Nothing is swallowed. A property the node does not declare, a metadata entry
//! that does not read back as the value the job asked for, and a texture,
//! script or material that does not load are all reported with the name, path or
//! asset key they belong to.

use std::collections::{HashMap, HashSet};

use godot::builtin::{
    GString, PackedColorArray, PackedInt32Array, PackedVector2Array, Rect2, Transform2D, VarArray,
    VarDictionary, Variant, VariantType, Vector2, Vector4, real,
};
use godot::classes::{
    CanvasGroup, Node, Node2D, Polygon2D, Resource, ResourceLoader, Script, Shader, ShaderMaterial,
    Sprite2D, Texture2D,
};
use godot::obj::EngineEnum as _;
use godot::prelude::*;
use tdsheep_forge::export::{Color, ExportJob, MaterialSpec, NodeSpec, Scalar, Transform};

/// The prefix that turns a job property key into a node meta.
const METADATA_PREFIX: &str = "metadata/";

/// The nodes one job built, in job order.
pub struct Scene {
    /// One engine node per job node; index 0 is the scene root.
    pub nodes: Vec<Gd<Node>>,
    /// Everything that went wrong while the nodes were built.
    pub errors: Vec<String>,
}

impl Scene {
    /// Returns the scene root, when the job had one.
    pub fn root(&self) -> Option<Gd<Node>> {
        self.nodes.first().cloned()
    }

    /// Frees the whole tree.
    ///
    /// The nodes were created outside any scene, so nothing else would free
    /// them; the root owns every descendant, so freeing it frees the scene.
    pub fn free(self) {
        if let Some(root) = self.root()
            && root.is_instance_valid()
        {
            root.free();
        }
    }
}

/// Builds every node of the job, in job order, and links them into one tree.
pub fn build(job: &ExportJob) -> Scene {
    let mut scene = Scene {
        nodes: Vec::with_capacity(job.nodes.len()),
        errors: Vec::new(),
    };
    let keys: HashMap<&str, &str> = job
        .assets
        .iter()
        .map(|asset| (asset.path.as_str(), asset.key.as_str()))
        .collect();
    for (index, spec) in job.nodes.iter().enumerate() {
        let node = create(spec, &keys, &mut scene.errors);
        link(&mut scene, index, spec, node);
    }
    set_owners(&mut scene);
    scene
}

/// Creates and configures one node.
fn create(spec: &NodeSpec, keys: &HashMap<&str, &str>, errors: &mut Vec<String>) -> Gd<Node> {
    let name = spec.name().to_string();
    let mut node = allocate(spec);
    node.set_name(&name);
    if let NodeSpec::Node2D { script, z, .. } = spec {
        // The script comes first: the properties the job sets belong to the
        // node *and* to the script it carries, and an exported script variable
        // only exists once the script is attached.
        if let Some(path) = script {
            attach_script(&mut node, &name, path, errors);
        }
        let declared = declared_properties(&node);
        set_property(&mut node, &name, "z_index", &(*z).to_variant(), errors);
        set_properties(&mut node, &name, spec.properties(), &declared, errors);
    } else if let NodeSpec::Sprite2D {
        texture,
        color,
        material,
        ..
    } = spec
    {
        set_texture(&mut node, &name, texture, keys, errors);
        // The authored Flash color is not the sprite's modulate: the delivered
        // runtime reads it back and applies it through its own shader, so it
        // travels as metadata.
        set_meta(
            &mut node,
            &name,
            "authored_color",
            &authored_color(*color).to_variant(),
            errors,
        );
        set_material(&mut node, &name, material.as_ref(), errors);
        let declared = declared_properties(&node);
        set_properties(&mut node, &name, spec.properties(), &declared, errors);
    } else if let NodeSpec::Polygon2D {
        points,
        color,
        vertex_colors,
        polygons,
        ..
    } = spec
    {
        set_polygon(
            &mut node,
            &name,
            points,
            *color,
            vertex_colors,
            polygons,
            errors,
        );
        let declared = declared_properties(&node);
        set_properties(&mut node, &name, spec.properties(), &declared, errors);
    } else {
        let declared = declared_properties(&node);
        set_properties(&mut node, &name, spec.properties(), &declared, errors);
    }
    set_transform(&mut node, &name, spec.transform(), errors);
    node
}

/// Allocates the engine object one job node kind becomes.
fn allocate(spec: &NodeSpec) -> Gd<Node> {
    match spec {
        NodeSpec::Node2D { .. } => Node2D::new_alloc().upcast(),
        NodeSpec::Sprite2D { .. } => Sprite2D::new_alloc().upcast(),
        NodeSpec::CanvasGroup { .. } => CanvasGroup::new_alloc().upcast(),
        NodeSpec::Polygon2D { .. } => Polygon2D::new_alloc().upcast(),
    }
}

/// Adds one built node below the parent the job names.
fn link(scene: &mut Scene, index: usize, spec: &NodeSpec, node: Gd<Node>) {
    match spec.parent() {
        None if index == 0 => {}
        None => scene.errors.push(format!(
            "node {index} `{}` is not the first node but has no parent",
            spec.name()
        )),
        Some(parent) if parent < index && parent < scene.nodes.len() => {
            scene.nodes[parent].add_child(&node);
        }
        Some(parent) => scene.errors.push(format!(
            "node {index} `{}` names parent {parent}, which is not an earlier node",
            spec.name()
        )),
    }
    scene.nodes.push(node);
}

/// Gives the scene root ownership of every descendant.
fn set_owners(scene: &mut Scene) {
    let Some(root) = scene.root() else {
        return;
    };
    for node in scene.nodes.iter_mut().skip(1) {
        node.set_owner(&root);
    }
}

/// Attaches the script the job names to a node.
fn attach_script(node: &mut Gd<Node>, name: &str, path: &str, errors: &mut Vec<String>) {
    let Some(script) = load::<Script>(path, &format!("the script of node `{name}`"), errors) else {
        return;
    };
    node.set_script(&script);
    if node.get_script().as_ref() != Some(&script) {
        errors.push(format!(
            "node `{name}` refused the script `{path}`, so it would be saved without it"
        ));
    }
}

/// Puts the texture the job names on a sprite.
fn set_texture(
    node: &mut Gd<Node>,
    name: &str,
    path: &str,
    keys: &HashMap<&str, &str>,
    errors: &mut Vec<String>,
) {
    let described = match keys.get(path) {
        Some(key) => format!("the texture of sprite `{name}` (asset `{key}`)"),
        None => format!("the texture of sprite `{name}` (asset `{path}`)"),
    };
    let Some(texture) = load::<Texture2D>(path, &described, errors) else {
        return;
    };
    match node.clone().try_cast::<Sprite2D>() {
        Ok(mut sprite) => sprite.set_texture(&texture),
        Err(_) => {
            errors.push(format!(
                "sprite `{name}` is a {} and cannot carry a texture",
                node.get_class()
            ));
            return;
        }
    }
    let value = texture.to_variant();
    verify(node, name, "texture", &value, errors);
}

/// Puts the outline, the fills and the separate outlines of a native polygon on
/// a polygon node.
///
/// The points are the job's own order, and the fill is the part's color.
/// Antialiasing is on because a native polygon has no texture coverage of its
/// own: what a texture would have antialiased at its edges, the engine has to
/// antialias here, or a part that replaced a texture would draw a jagged edge
/// where the texture drew a smooth one.
///
/// A job that carries per-vertex colors and the index lists of several outlines
/// describes one node drawing several rectangles, each with its own fill, which
/// is how a tiling draws the cells of its artwork that are one flat color: the
/// node's own color stays neutral then, because the documented rule makes it the
/// default for the vertices the per-vertex colors do not cover.
fn set_polygon(
    node: &mut Gd<Node>,
    name: &str,
    points: &[[f64; 2]],
    color: [f64; 4],
    vertex_colors: &[[f64; 4]],
    polygons: &[Vec<i32>],
    errors: &mut Vec<String>,
) {
    let mut outline = PackedVector2Array::new();
    for [x, y] in points {
        outline.push(Vector2::new(*x as real, *y as real));
    }
    let Ok(mut polygon) = node.clone().try_cast::<Polygon2D>() else {
        errors.push(format!(
            "polygon `{name}` is a {} and cannot carry an outline",
            node.get_class()
        ));
        return;
    };
    let fill = godot::builtin::Color::from_rgba(
        color[0] as real,
        color[1] as real,
        color[2] as real,
        color[3] as real,
    );
    polygon.set_polygon(&outline);
    polygon.set_color(fill);
    polygon.set_antialiased(true);
    let value = outline.to_variant();
    verify(node, name, "polygon", &value, errors);
    let value = fill.to_variant();
    verify(node, name, "color", &value, errors);
    set_vertex_colors(&mut polygon, node, name, vertex_colors, errors);
    set_polygon_lists(&mut polygon, node, name, polygons, errors);
}

/// Puts one color per vertex on a polygon node.
fn set_vertex_colors(
    polygon: &mut Gd<Polygon2D>,
    node: &Gd<Node>,
    name: &str,
    colors: &[[f64; 4]],
    errors: &mut Vec<String>,
) {
    if colors.is_empty() {
        return;
    }
    let mut packed = PackedColorArray::new();
    for color in colors {
        packed.push(godot::builtin::Color::from_rgba(
            color[0] as real,
            color[1] as real,
            color[2] as real,
            color[3] as real,
        ));
    }
    polygon.set_vertex_colors(&packed);
    verify(node, name, "vertex_colors", &packed.to_variant(), errors);
}

/// Puts the index lists of one polygon node's separate outlines on it.
fn set_polygon_lists(
    polygon: &mut Gd<Polygon2D>,
    node: &Gd<Node>,
    name: &str,
    lists: &[Vec<i32>],
    errors: &mut Vec<String>,
) {
    if lists.is_empty() {
        return;
    }
    let mut packed = VarArray::new();
    for list in lists {
        let mut indices = PackedInt32Array::new();
        for index in list {
            indices.push(*index);
        }
        packed.push(&indices.to_variant());
    }
    polygon.set_polygons(&packed);
    verify(node, name, "polygons", &packed.to_variant(), errors);
}

/// Builds the material a node carries and puts it on the node.
fn set_material(
    node: &mut Gd<Node>,
    name: &str,
    spec: Option<&MaterialSpec>,
    errors: &mut Vec<String>,
) {
    let Some(spec) = spec else {
        return;
    };
    let Some(material) = build_material(name, spec, errors) else {
        return;
    };
    let value = material.to_variant();
    node.set("material", &value);
    verify(node, name, "material", &value, errors);
}

/// Instantiates one shader material and sets every uniform the job asks for.
///
/// A uniform the shader does not declare, and a value the shader's own type for
/// a uniform cannot hold, are errors: the job is the only description of what
/// the scene draws, and a uniform that silently disappeared would change how it
/// looks at runtime. The one conversion applied here is the one the engine
/// cannot do itself -- a list of four numbers onto a shader's `vec4`, which is
/// how a `NumberList` reaches a vector uniform.
fn build_material(
    name: &str,
    spec: &MaterialSpec,
    errors: &mut Vec<String>,
) -> Option<Gd<ShaderMaterial>> {
    let shader = load::<Shader>(
        &spec.shader,
        &format!("the material shader of node `{name}`"),
        errors,
    )?;
    let declared = declared_uniforms(&shader);
    let mut material = ShaderMaterial::new_gd();
    material.set_shader(&shader);
    if material.get_shader().is_none() {
        errors.push(format!(
            "node `{name}` could not bind the material shader `{}`",
            spec.shader
        ));
        return None;
    }
    for (uniform, scalar) in &spec.uniforms {
        let Some(kind) = declared.get(uniform).copied() else {
            errors.push(format!(
                "the material shader `{}` of node `{name}` declares no uniform `{uniform}`",
                spec.shader
            ));
            continue;
        };
        let Some(value) = uniform_value(kind, uniform, scalar, &spec.shader, errors) else {
            continue;
        };
        material.set_shader_parameter(uniform, &value);
        let stored = material.get_shader_parameter(uniform);
        if !equivalent(&stored, &value) {
            errors.push(format!(
                "the material shader `{}` of node `{name}` stored the uniform `{uniform}` as {stored} where the job asks for {value}",
                spec.shader
            ));
        }
    }
    Some(material)
}

/// The uniforms one shader declares, by name.
fn declared_uniforms(shader: &Gd<Shader>) -> HashMap<String, VariantType> {
    let name_key = "name".to_variant();
    let type_key = "type".to_variant();
    let mut declared = HashMap::new();
    for uniform in shader.get_shader_uniform_list().iter_shared() {
        let Ok(uniform) = uniform.try_to::<VarDictionary>() else {
            continue;
        };
        let Some((name, kind)) = uniform
            .get(&name_key)
            .and_then(|value| value.try_to::<GString>().ok())
            .zip(
                uniform
                    .get(&type_key)
                    .and_then(|value| value.try_to::<VariantType>().ok()),
            )
        else {
            continue;
        };
        declared.insert(name.to_string(), kind);
    }
    declared
}

/// The engine value one uniform takes, reported when the job's value cannot
/// hold its place.
fn uniform_value(
    kind: VariantType,
    uniform: &str,
    scalar: &Scalar,
    shader: &str,
    errors: &mut Vec<String>,
) -> Option<Variant> {
    let value = variant_of(scalar);
    let held = match kind {
        VariantType::BOOL => value.get_type() == VariantType::BOOL,
        VariantType::FLOAT => matches!(value.get_type(), VariantType::FLOAT | VariantType::INT),
        _ => false,
    };
    if held {
        return Some(value);
    }
    if kind == VariantType::VECTOR4
        && let Some(vector) = vector4(scalar)
    {
        return Some(vector.to_variant());
    }
    errors.push(format!(
        "the material shader `{shader}` declares the uniform `{uniform}` as {}, which the job's value {value} cannot be stored as",
        kind.as_str()
    ));
    None
}

/// The vector a shader uniform holds, when the job carries exactly four
/// numbers.
fn vector4(scalar: &Scalar) -> Option<Vector4> {
    let numbers: Vec<f64> = match scalar {
        Scalar::IntegerList(values) => values.iter().map(|value| *value as f64).collect(),
        Scalar::NumberList(values) => values.clone(),
        _ => return None,
    };
    match numbers.as_slice() {
        [x, y, z, w] => Some(Vector4::new(*x as real, *y as real, *z as real, *w as real)),
        _ => None,
    }
}

/// Sets every property and metadata entry one node carries.
fn set_properties<'a>(
    node: &mut Gd<Node>,
    name: &str,
    properties: impl IntoIterator<Item = (&'a String, &'a Scalar)>,
    declared: &HashSet<String>,
    errors: &mut Vec<String>,
) {
    for (key, scalar) in properties {
        match key.strip_prefix(METADATA_PREFIX) {
            Some(meta) => set_meta(node, name, meta, &variant_of(scalar), errors),
            None => {
                if !declared.contains(key) {
                    errors.push(format!(
                        "node `{name}` does not accept the property `{key}`"
                    ));
                    continue;
                }
                set_property(node, name, key, &variant_of(scalar), errors);
            }
        }
    }
}

/// Sets one property, checking first that the node accepts it.
fn set_property(
    node: &mut Gd<Node>,
    name: &str,
    property: &str,
    value: &Variant,
    errors: &mut Vec<String>,
) {
    node.set(property, value);
    verify(node, name, property, value, errors);
}

/// Sets one metadata entry, checking that the node took it.
fn set_meta(
    node: &mut Gd<Node>,
    name: &str,
    meta: &str,
    value: &Variant,
    errors: &mut Vec<String>,
) {
    node.set_meta(meta, value);
    if !node.has_meta(meta) {
        errors.push(format!("node `{name}` refused the meta `{meta}`"));
        return;
    }
    compare(&node.get_meta(meta), value, errors, || {
        format!("node `{name}` set the meta `{meta}`")
    });
}

/// Applies the job transform to a node and checks that it reads back.
fn set_transform(node: &mut Gd<Node>, name: &str, transform: Transform, errors: &mut Vec<String>) {
    let value = transform_of(transform).to_variant();
    node.set("transform", &value);
    verify(node, name, "transform", &value, errors);
}

/// Checks that one property reads back as the value the job asked for.
fn verify(node: &Gd<Node>, name: &str, property: &str, value: &Variant, errors: &mut Vec<String>) {
    compare(&node.get(property), value, errors, || {
        format!("node `{name}` set the property `{property}`")
    });
}

/// Reports a value that did not survive being stored.
fn compare(
    stored: &Variant,
    expected: &Variant,
    errors: &mut Vec<String>,
    describe: impl FnOnce() -> String,
) {
    if !equivalent(stored, expected) {
        errors.push(format!(
            "{} to {expected} but it reads back as {stored}",
            describe()
        ));
    }
}

/// Whether a stored value is the value that was set.
///
/// Numbers are compared with a tolerance, because an engine property stored as a
/// 32-bit float cannot hold every 64-bit value the job carries, and because the
/// engine recomposes a transform it has decomposed; one 32-bit epsilon per
/// magnitude is far below any value that actually changed. A value of another
/// kind is compared with the engine's own notion of equality.
fn equivalent(stored: &Variant, expected: &Variant) -> bool {
    match (number(stored), number(expected)) {
        (Some(left), Some(right)) => {
            left == right
                || (left - right).abs() <= 4.0 * f64::EPSILON * left.abs().max(right.abs())
        }
        _ => stored == expected,
    }
}

/// The number a variant holds, integers included.
fn number(value: &Variant) -> Option<f64> {
    match value.get_type() {
        VariantType::INT => value.try_to::<i64>().ok().map(|value| value as f64),
        VariantType::FLOAT => value.try_to::<f64>().ok(),
        _ => None,
    }
}

/// Loads one resource of an expected class, reporting the path when it does not
/// load or turns out to be something else.
///
/// The load is done without a type hint: Godot skips a format loader whose
/// resource type is not the hinted one, so a hint of `Resource` would refuse
/// every script and shader in the project. The class is checked here instead,
/// which is also what makes the failure name the class that was found.
fn load<T>(path: &str, described: &str, errors: &mut Vec<String>) -> Option<Gd<T>>
where
    T: Inherits<Resource>,
{
    let mut loader = ResourceLoader::singleton();
    let resource = match loader.load_ex(path).done() {
        Some(resource) => resource,
        None => {
            errors.push(format!("could not load {described} `{path}`"));
            return None;
        }
    };
    match resource.try_cast::<T>() {
        Ok(resource) => Some(resource),
        Err(resource) => {
            errors.push(format!(
                "`{path}` is a {} where {described} expects a {}",
                resource.get_class(),
                T::class_id()
            ));
            None
        }
    }
}

/// The property names one node declares, script included.
fn declared_properties(node: &Gd<Node>) -> HashSet<String> {
    let key = "name".to_variant();
    node.get_property_list()
        .iter_shared()
        .filter_map(|property| property.get(&key)?.try_to::<GString>().ok())
        .map(|name| name.to_string())
        .collect()
}

/// The engine transform a job transform describes.
///
/// The job's coefficients are the source's own order: `a` and `b` are the x
/// axis, `c` and `d` the y axis, and `tx`/`ty` the origin.
pub fn transform_of(transform: Transform) -> Transform2D {
    let [a, b, c, d, tx, ty] = transform.0;
    Transform2D::from_cols(
        Vector2::new(a as real, b as real),
        Vector2::new(c as real, d as real),
        Vector2::new(tx as real, ty as real),
    )
}

/// The eight authored color coefficients the runtime reads back.
pub fn authored_color(color: Color) -> VarArray {
    let mut values = VarArray::new();
    for value in color.0 {
        values.push(&value.to_variant());
    }
    values
}

/// The engine value one typed job value describes.
///
/// Lists stay Godot `Array`s: the delivered runtime assigns them to a typed
/// `var values: Array`, so a packed array would not convert.
pub fn variant_of(scalar: &Scalar) -> Variant {
    match scalar {
        Scalar::Bool(value) => value.to_variant(),
        Scalar::Integer(value) => value.to_variant(),
        Scalar::Number(value) => value.to_variant(),
        Scalar::Text(value) => GString::from(value.as_str()).to_variant(),
        Scalar::IntegerList(values) => list(values.iter().map(|value| value.to_variant())),
        Scalar::NumberList(values) => list(values.iter().map(|value| value.to_variant())),
        Scalar::Rect([x, y, width, height]) => Rect2::new(
            Vector2::new(*x as real, *y as real),
            Vector2::new(*width as real, *height as real),
        )
        .to_variant(),
        Scalar::Map(entries) => {
            let mut dictionary = VarDictionary::new();
            for (key, value) in entries {
                let value = variant_of(value);
                dictionary.set(&GString::from(key.as_str()).to_variant(), &value);
            }
            dictionary.to_variant()
        }
    }
}

/// Collects values into a Godot array.
fn list(values: impl Iterator<Item = Variant>) -> Variant {
    let mut array = VarArray::new();
    for value in values {
        array.push(&value);
    }
    array.to_variant()
}
