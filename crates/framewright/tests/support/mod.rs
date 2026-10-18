//! A minimal SVG-subset rasterizer for the crate's integration tests.
//!
//! The static-symbol walker and the timeline bake step write a small, fixed
//! subset of SVG: nested `<g>` groups with a `transform`, `<path>` fills with a
//! `fill-rule`, `<defs><clipPath>` geometry, and `<g clip-path>` references to
//! it. A test rasterizes that subset by sampling pixel centers, so a winding
//! rule or a hidden placement is asserted as the pixels a renderer would draw
//! instead of as markup an assertion happens to match.

use std::collections::HashMap;

use framewright::shape::Winding;

/// A straight-alpha raster: alpha is either fully painted or untouched.
pub struct Raster {
    width: u32,
    height: u32,
    pixels: Vec<[u8; 4]>,
}

impl Raster {
    /// Pixel width.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Pixel height.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Whether the pixel at `(x, y)` was painted.
    pub fn opaque(&self, x: u32, y: u32) -> bool {
        assert!(
            x < self.width && y < self.height,
            "pixel is inside the raster"
        );
        self.pixels[(y * self.width + x) as usize][3] > 0
    }
}

/// Rasterizes `body` over a `width`×`height` user-unit view at `scale` pixels
/// per unit, sampling the center of each pixel.
pub fn rasterize(body: &str, width: f32, height: f32, scale: f32) -> Raster {
    let width_px = (width * scale).ceil().max(1.0) as u32;
    let height_px = (height * scale).ceil().max(1.0) as u32;
    let scene = Scene::parse(body);
    let mut pixels = vec![[0u8; 4]; (width_px * height_px) as usize];
    for py in 0..height_px {
        for px in 0..width_px {
            let x = (f64::from(px) + 0.5) / f64::from(scale);
            let y = (f64::from(py) + 0.5) / f64::from(scale);
            if scene.painted(x, y) {
                pixels[(py * width_px + px) as usize] = [255, 255, 255, 255];
            }
        }
    }
    Raster {
        width: width_px,
        height: height_px,
        pixels,
    }
}

/// One parsed SVF element.
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Element>,
}

impl Element {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The element's own `transform`, or the identity.
    fn transform(&self) -> Affine {
        self.attr("transform")
            .map(parse_transform)
            .unwrap_or(Affine::IDENTITY)
    }

    /// The id a `clip-path="url(#id)"` attribute names.
    fn clip_id(&self) -> Option<&str> {
        let value = self.attr("clip-path")?;
        let start = value.find('#')? + 1;
        let end = value[start..]
            .find(')')
            .map_or(value.len(), |offset| start + offset);
        Some(&value[start..end])
    }

    /// The contours of one `d` attribute.
    fn contours(&self) -> Vec<Vec<(f64, f64)>> {
        self.attr("d").map(parse_contours).unwrap_or_default()
    }

    /// The winding rule of a fill, from `fill-rule` (default non-zero).
    fn fill_rule(&self) -> Winding {
        rule(self.attr("fill-rule"))
    }

    /// The winding rule of a clip outline, from `clip-rule` (default non-zero).
    fn clip_rule(&self) -> Winding {
        rule(self.attr("clip-rule").or_else(|| self.attr("fill-rule")))
    }

    /// Whether a `path` paints a filled region.
    fn paints(&self) -> bool {
        matches!(self.attr("fill"), Some(fill) if fill != "none")
    }
}

/// Returns the winding rule one attribute value names.
fn rule(value: Option<&str>) -> Winding {
    match value {
        Some("evenodd") => Winding::EvenOdd,
        _ => Winding::NonZero,
    }
}

/// One clip outline, in the coordinate space of the element referencing it.
#[derive(Clone)]
struct ClipShape {
    to_local: Affine,
    contours: Vec<Vec<(f64, f64)>>,
    winding: Winding,
}

/// A parsed document: its paint tree and its clip definitions.
struct Scene {
    root: Element,
    clips: HashMap<String, Vec<ClipShape>>,
}

impl Scene {
    fn parse(body: &str) -> Self {
        let root = parse(body);
        let mut clips = HashMap::new();
        collect_clips(&root, &mut clips);
        Self { root, clips }
    }

    /// Whether any fill covers the sample point.
    fn painted(&self, x: f64, y: f64) -> bool {
        let active: Vec<Vec<ClipShape>> = Vec::new();
        self.paint(&self.root.children, Affine::IDENTITY, &active, x, y)
    }

    fn paint(
        &self,
        children: &[Element],
        transform: Affine,
        active: &[Vec<ClipShape>],
        x: f64,
        y: f64,
    ) -> bool {
        for child in children {
            match child.name.as_str() {
                // Definitions are clip geometry or filter bodies, never paint.
                "defs" => {}
                "g" => {
                    let local = transform.then(child.transform());
                    let mut nested: Vec<ClipShape> = Vec::new();
                    if let Some(id) = child.clip_id()
                        && let Some(shapes) = self.clips.get(id)
                    {
                        nested = shapes
                            .iter()
                            .map(|shape| ClipShape {
                                to_local: local.then(shape.to_local),
                                contours: shape.contours.clone(),
                                winding: shape.winding,
                            })
                            .collect();
                    }
                    let mut stack = active.to_vec();
                    if !nested.is_empty() {
                        stack.push(nested);
                    }
                    if self.paint(&child.children, local, &stack, x, y) {
                        return true;
                    }
                }
                "path" if child.paints() => {
                    if !active
                        .iter()
                        .all(|group| group.iter().any(|shape| shape.contains(x, y)))
                    {
                        continue;
                    }
                    let local = transform.then(child.transform());
                    let Some((px, py)) = local.inverse_point(x, y) else {
                        continue;
                    };
                    if contains(&child.contours(), child.fill_rule(), px, py) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }
}

impl ClipShape {
    fn contains(&self, x: f64, y: f64) -> bool {
        let Some((px, py)) = self.to_local.inverse_point(x, y) else {
            return false;
        };
        contains(&self.contours, self.winding, px, py)
    }
}

/// Collects every `clipPath` definition of the tree by id.
fn collect_clips(element: &Element, clips: &mut HashMap<String, Vec<ClipShape>>) {
    if let ("clipPath", Some(id)) = (element.name.as_str(), element.attr("id")) {
        let base = element.transform();
        let shapes: Vec<ClipShape> = element
            .children
            .iter()
            .filter(|child| child.name == "path")
            .map(|child| ClipShape {
                to_local: base.then(child.transform()),
                contours: child.contours(),
                winding: child.clip_rule(),
            })
            .collect();
        clips.insert(id.to_string(), shapes);
    }
    for child in &element.children {
        collect_clips(child, clips);
    }
}

/// Whether `(x, y)` is inside a set of closed contours under a winding rule.
fn contains(contours: &[Vec<(f64, f64)>], winding: Winding, x: f64, y: f64) -> bool {
    let mut crossings = 0i64;
    let mut winding_number = 0i64;
    for contour in contours {
        if contour.len() < 2 {
            continue;
        }
        // The contour is closed, so the last vertex also begins the first edge.
        let mut previous = contour[contour.len() - 1];
        for &current in contour {
            let (x0, y0) = previous;
            let (x1, y1) = current;
            previous = current;
            if (y0 <= y) == (y1 <= y) {
                continue;
            }
            let intersection = x0 + (y - y0) / (y1 - y0) * (x1 - x0);
            if intersection > x {
                crossings += 1;
                winding_number += if y1 > y0 { 1 } else { -1 };
            }
        }
    }
    match winding {
        Winding::EvenOdd => crossings % 2 != 0,
        Winding::NonZero => winding_number != 0,
    }
}

/// An affine transform `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy)]
struct Affine {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

impl Affine {
    const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    /// Returns `self(inner(point))`.
    fn then(&self, inner: Affine) -> Affine {
        Affine {
            a: self.a * inner.a + self.c * inner.b,
            b: self.b * inner.a + self.d * inner.b,
            c: self.a * inner.c + self.c * inner.d,
            d: self.b * inner.c + self.d * inner.d,
            e: self.a * inner.e + self.c * inner.f + self.e,
            f: self.b * inner.e + self.d * inner.f + self.f,
        }
    }

    /// Maps a point back through this transform, when it is invertible.
    fn inverse_point(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let determinant = self.a * self.d - self.b * self.c;
        if determinant.abs() < f64::EPSILON {
            return None;
        }
        let dx = x - self.e;
        let dy = y - self.f;
        Some((
            (self.d * dx - self.c * dy) / determinant,
            (self.a * dy - self.b * dx) / determinant,
        ))
    }
}

/// Parses one `transform` attribute, supporting the `matrix` and `translate`
/// forms the symbol walker writes.
fn parse_transform(value: &str) -> Affine {
    let numbers = numbers(value);
    if value.starts_with("translate") {
        return Affine {
            e: numbers.first().copied().unwrap_or(0.0),
            f: numbers.get(1).copied().unwrap_or(0.0),
            ..Affine::IDENTITY
        };
    }
    if numbers.len() >= 6 {
        return Affine {
            a: numbers[0],
            b: numbers[1],
            c: numbers[2],
            d: numbers[3],
            e: numbers[4],
            f: numbers[5],
        };
    }
    Affine::IDENTITY
}

/// Parses a path `d` attribute into closed contours, flattening curves.
fn parse_contours(data: &str) -> Vec<Vec<(f64, f64)>> {
    let tokens = path_tokens(data);
    let mut contours = Vec::new();
    let mut current: Vec<(f64, f64)> = Vec::new();
    let mut pen = (0.0, 0.0);
    let mut command = 'Z';
    let mut index = 0;
    while index < tokens.len() {
        match tokens[index] {
            Token::Command(next) => {
                if next == 'Z' && current.len() >= 2 {
                    contours.push(std::mem::take(&mut current));
                }
                command = next;
                index += 1;
            }
            Token::Number(_) => {
                let Some(values) = numbers_at(&tokens, index, command) else {
                    break;
                };
                match command {
                    'M' | 'L' => {
                        let point = (values[0], values[1]);
                        if command == 'M' && !current.is_empty() {
                            contours.push(std::mem::take(&mut current));
                        }
                        current.push(point);
                        pen = point;
                        command = 'L';
                        index += 2;
                    }
                    'Q' => {
                        let control = (values[0], values[1]);
                        let to = (values[2], values[3]);
                        flatten_quadratic(&mut current, pen, control, to);
                        pen = to;
                        index += 4;
                    }
                    'C' => {
                        let control_a = (values[0], values[1]);
                        let control_b = (values[2], values[3]);
                        let to = (values[4], values[5]);
                        flatten_cubic(&mut current, pen, control_a, control_b, to);
                        pen = to;
                        index += 6;
                    }
                    _ => index += 1,
                }
            }
        }
    }
    if current.len() >= 2 {
        contours.push(current);
    }
    contours
}

/// Reads the numbers one path command consumes.
fn numbers_at(tokens: &[Token], index: usize, command: char) -> Option<Vec<f64>> {
    let count = match command {
        'M' | 'L' => 2,
        'Q' => 4,
        'C' => 6,
        _ => return None,
    };
    let mut values = Vec::with_capacity(count);
    for token in tokens.iter().skip(index).take(count) {
        match token {
            Token::Number(value) => values.push(*value),
            Token::Command(_) => return None,
        }
    }
    (values.len() == count).then_some(values)
}

fn flatten_quadratic(
    contour: &mut Vec<(f64, f64)>,
    from: (f64, f64),
    control: (f64, f64),
    to: (f64, f64),
) {
    const STEPS: u32 = 16;
    for step in 1..=STEPS {
        let t = f64::from(step) / f64::from(STEPS);
        let u = 1.0 - t;
        contour.push((
            u * u * from.0 + 2.0 * u * t * control.0 + t * t * to.0,
            u * u * from.1 + 2.0 * u * t * control.1 + t * t * to.1,
        ));
    }
}

fn flatten_cubic(
    contour: &mut Vec<(f64, f64)>,
    from: (f64, f64),
    control_a: (f64, f64),
    control_b: (f64, f64),
    to: (f64, f64),
) {
    const STEPS: u32 = 16;
    for step in 1..=STEPS {
        let t = f64::from(step) / f64::from(STEPS);
        let u = 1.0 - t;
        contour.push((
            u * u * u * from.0
                + 3.0 * u * u * t * control_a.0
                + 3.0 * u * t * t * control_b.0
                + t * t * t * to.0,
            u * u * u * from.1
                + 3.0 * u * u * t * control_a.1
                + 3.0 * u * t * t * control_b.1
                + t * t * t * to.1,
        ));
    }
}

/// One path-data token.
enum Token {
    Command(char),
    Number(f64),
}

/// Splits a path `d` attribute into command and number tokens.
fn path_tokens(data: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut number = String::new();
    for character in data.chars() {
        if character.is_ascii_alphabetic() {
            flush_number(&mut tokens, &mut number);
            tokens.push(Token::Command(character));
        } else if character.is_ascii_digit()
            || character == '.'
            || character == '-'
            || character == '+'
        {
            number.push(character);
        } else {
            flush_number(&mut tokens, &mut number);
        }
    }
    flush_number(&mut tokens, &mut number);
    tokens
}

fn flush_number(tokens: &mut Vec<Token>, number: &mut String) {
    if let Ok(value) = number.parse::<f64>() {
        tokens.push(Token::Number(value));
    }
    number.clear();
}

/// Extracts the numbers of an attribute value such as a transform or a `d`.
fn numbers(value: &str) -> Vec<f64> {
    let mut values = Vec::new();
    for token in path_tokens(value) {
        if let Token::Number(number) = token {
            values.push(number);
        }
    }
    values
}

/// Parses an SVG fragment into an element tree without text content.
fn parse(body: &str) -> Element {
    let mut root = Element {
        name: String::from("root"),
        attrs: Vec::new(),
        children: Vec::new(),
    };
    let mut stack: Vec<Element> = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find('<') {
        let end = rest[start..]
            .find('>')
            .map(|offset| start + offset)
            .expect("every tag closes");
        let tag = &rest[start + 1..end];
        rest = &rest[end + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            let closed = stack.pop().expect("a close tag matches an open tag");
            assert_eq!(closed.name, name.trim(), "close tag names its element");
            push(&mut root, &mut stack, closed);
        } else if let Some(name) = tag.strip_suffix('/') {
            let (name, attrs) = split_tag(name);
            push(
                &mut root,
                &mut stack,
                Element {
                    name,
                    attrs,
                    children: Vec::new(),
                },
            );
        } else {
            let (name, attrs) = split_tag(tag);
            stack.push(Element {
                name,
                attrs,
                children: Vec::new(),
            });
        }
    }
    assert!(stack.is_empty(), "every open tag closes");
    root
}

fn push(root: &mut Element, stack: &mut [Element], element: Element) {
    match stack.last_mut() {
        Some(parent) => parent.children.push(element),
        None => root.children.push(element),
    }
}

/// Splits one tag body into its name and `key="value"` attributes.
fn split_tag(tag: &str) -> (String, Vec<(String, String)>) {
    let name_end = tag.find(char::is_whitespace).unwrap_or(tag.len());
    let name = tag[..name_end].to_string();
    let mut attrs = Vec::new();
    let mut rest = &tag[name_end..];
    while let Some(equals) = rest.find('=') {
        let key = rest[..equals]
            .split_whitespace()
            .last()
            .unwrap_or("")
            .to_string();
        let after = &rest[equals + 1..];
        let quote = after.chars().next().expect("an attribute value is quoted");
        let value_end = after[1..].find(quote).expect("the value is closed") + 1;
        attrs.push((key, after[1..value_end].to_string()));
        rest = &after[value_end + 1..];
    }
    (name, attrs)
}
