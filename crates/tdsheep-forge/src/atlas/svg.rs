//! SVG serialization of packed atlas pages.
//!
//! A page is the concatenation of its symbols, each wrapped in the translation
//! that places it, inside one SVG document whose view box is the logical page.
//! Identical leaf paths are interned into shared definitions before the page is
//! written, which keeps a library that reuses limbs or details small without
//! changing a single coordinate or the paint order.

use std::fmt::Write as _;

use indexmap::IndexMap;

use super::{AtlasAsset, AtlasPage, RASTER_SCALE};

/// The attribute prefix of an interned path definition.
const SHARED_PATH_PREFIX: &str = "fw_shared_path_";

/// Renders one page as an SVG document, in placement order.
pub fn render_page(page: &AtlasPage, assets: &[AtlasAsset]) -> String {
    let mut body = String::new();
    for placed in &page.placements {
        let asset = &assets[placed.asset];
        write!(
            body,
            "<g transform=\"translate({} {})\">{}</g>",
            placed.x, placed.y, asset.body
        )
        .expect("writing to a string cannot fail");
    }
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\">\
         {body}</svg>\n",
        page.width * RASTER_SCALE,
        page.height * RASTER_SCALE,
        page.width,
        page.height
    )
}

/// Interns identical leaf paths into shared definitions.
///
/// Only a path that appears more than once, carries no `id`, `class` or `style`
/// of its own, and saves source bytes once its definition and references are
/// counted is interned, so the rewrite never grows a page. Definitions and
/// referenced ids are untouched: each use inherits the same enclosing groups as
/// the path it replaced, including their effects and opacity.
pub fn share_svg_paths(svg: &str) -> String {
    if svg.contains(SHARED_PATH_PREFIX) {
        return svg.to_string();
    }
    let elements = path_elements(svg);
    let mut counts: IndexMap<&str, usize> = IndexMap::new();
    for &(start, end) in &elements {
        *counts.entry(&svg[start..end]).or_insert(0) += 1;
    }

    let mut definitions: Vec<String> = Vec::new();
    let mut replacements: IndexMap<&str, String> = IndexMap::new();
    for (&path, &count) in &counts {
        if count < 2 || carries_own_identity(path) {
            continue;
        }
        let identifier = format!("{SHARED_PATH_PREFIX}{}", definitions.len());
        let reference = format!("<use xlink:href=\"#{identifier}\"/>");
        let definition = path.replacen("<path", &format!("<path id=\"{identifier}\""), 1);
        if characters(&definition) + count * characters(&reference) >= count * characters(path) {
            continue;
        }
        definitions.push(definition);
        replacements.insert(path, reference);
    }
    if definitions.is_empty() {
        return svg.to_string();
    }

    let mut shared = String::with_capacity(svg.len());
    let mut cursor = 0;
    for &(start, end) in &elements {
        shared.push_str(&svg[cursor..start]);
        match replacements.get(&svg[start..end]) {
            Some(reference) => shared.push_str(reference),
            None => shared.push_str(&svg[start..end]),
        }
        cursor = end;
    }
    shared.push_str(&svg[cursor..]);

    if !shared.contains("xmlns:xlink=")
        && let Some(position) = shared.find("<svg ")
    {
        shared.replace_range(
            position..position + "<svg ".len(),
            "<svg xmlns:xlink=\"http://www.w3.org/1999/xlink\" ",
        );
    }
    let end = shared
        .find('>')
        .map_or(shared.len(), |position| position + 1);
    let mut page = String::with_capacity(shared.len() + 64);
    page.push_str(&shared[..end]);
    page.push_str("<defs>");
    for definition in &definitions {
        page.push_str(definition);
    }
    page.push_str("</defs>");
    page.push_str(&shared[end..]);
    page
}

/// Returns the byte ranges of the self-closing `<path …/>` elements.
///
/// The scanner is equivalent to `<path\b(?:[^>"']|"[^"]*"|'[^']*')*/>` matched
/// greedily from each leftmost position: quoted attribute values may contain
/// `>`, a bare `>` ends the element, and the match reaches the last `/>` that
/// starts at an attribute-value boundary.
fn path_elements(svg: &str) -> Vec<(usize, usize)> {
    let bytes = svg.as_bytes();
    let mut elements = Vec::new();
    let mut search = 0;
    while let Some(found) = find(bytes, b"<path", search) {
        let start = found;
        let after = start + "<path".len();
        let bounded = match svg[after..].chars().next() {
            Some(character) => !is_word(character),
            None => true,
        };
        let end = if bounded {
            element_end(bytes, after)
        } else {
            None
        };
        match end {
            Some(end) => {
                elements.push((start, end));
                search = end;
            }
            None => search = start + 1,
        }
    }
    elements
}

/// Returns the end of the element that starts consuming at `after`.
///
/// The repetition that makes up the element cannot consume a bare `>`, so the
/// scan stops there; the closing `/>` is the literal that follows the
/// backtracked repetition, which is why it may end exactly on the character that
/// stopped the scan.
fn element_end(bytes: &[u8], after: usize) -> Option<usize> {
    let mut boundaries = vec![after];
    let mut cursor = after;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'>' => break,
            quote @ (b'"' | b'\'') => {
                let Some(close) = find(bytes, &[quote], cursor + 1) else {
                    break;
                };
                cursor = close + 1;
                boundaries.push(cursor);
            }
            _ => {
                cursor += 1;
                boundaries.push(cursor);
            }
        }
    }
    boundaries
        .iter()
        .rev()
        .find(|&&position| {
            position + 1 < bytes.len() && bytes[position] == b'/' && bytes[position + 1] == b'>'
        })
        .map(|position| position + 2)
}

/// Whether a path element carries an identity of its own.
fn carries_own_identity(path: &str) -> bool {
    let bytes = path.as_bytes();
    (0..bytes.len()).any(|position| {
        bytes[position].is_ascii_whitespace() && {
            let rest = &path[position + 1..];
            rest.starts_with("id=") || rest.starts_with("class=") || rest.starts_with("style=")
        }
    })
}

/// Returns the character count, which is what "saves source bytes" compares.
fn characters(text: &str) -> usize {
    text.chars().count()
}

/// Whether a character continues a word, the way `\b` sees it.
fn is_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Finds the first occurrence of `needle` at or after `from`.
fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| position + from)
}

#[cfg(test)]
mod tests {
    use framewright::core::geometry::Rect;

    use super::*;
    use crate::atlas::{AtlasAsset, AtlasPage, PlacedAsset};

    /// Wraps a body the way the page renderer does.
    fn page_of(paths: &[&str]) -> String {
        let mut svg = String::from(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\" \
             viewBox=\"0 0 32 32\">",
        );
        for path in paths {
            svg.push_str(&format!("<g transform=\"translate(3 3)\">{path}</g>"));
        }
        svg.push_str("</svg>\n");
        svg
    }

    /// A path long enough that interning it saves bytes, as generated markup is.
    const LONG_PATH: &str = "<path d=\"M9.3 9.55 L5 13.5 L3.3 15 Q-1.55 8.05 0.7 0.05 Q4.4 -0.6 11.4 7.7 L9.3 9.55 Z\" fill-rule=\"evenodd\" clip-rule=\"evenodd\"/>";

    #[test]
    fn repeated_paths_become_one_shared_definition() {
        let path = LONG_PATH;
        let shared = share_svg_paths(&page_of(&[path, path, path]));
        assert_eq!(
            shared
                .matches("<use xlink:href=\"#fw_shared_path_0\"/>")
                .count(),
            3
        );
        assert_eq!(
            shared.matches("<path").count(),
            1,
            "only the definition keeps a path"
        );
        assert!(
            shared.contains("<defs><path id=\"fw_shared_path_0\""),
            "{shared}"
        );
        assert!(
            shared.contains("xmlns:xlink="),
            "the use element needs the namespace"
        );
        // The header comes before the definitions and the body after them.
        let head = shared.find(">").expect("the header ends");
        assert!(shared[head..].starts_with("><defs>"));
    }

    #[test]
    fn a_path_that_appears_once_is_left_alone() {
        let page = page_of(&["<path d=\"M0 0 L10 0 Z\"/>", "<path d=\"M1 1 L11 1 Z\"/>"]);
        assert_eq!(share_svg_paths(&page), page);
    }

    #[test]
    fn a_path_carrying_its_own_identity_is_left_alone() {
        let page = page_of(&["<path id=\"mine\" d=\"M0 0 L10 0 Z\"/>"; 2]);
        assert_eq!(share_svg_paths(&page), page);
        let page = page_of(&["<path class=\"x\" d=\"M0 0 L10 0 Z\"/>"; 2]);
        assert_eq!(share_svg_paths(&page), page);
        let page = page_of(&["<path style=\"fill:red\" d=\"M0 0 L10 0 Z\"/>"; 2]);
        assert_eq!(share_svg_paths(&page), page);
    }

    #[test]
    fn interning_only_happens_when_it_saves_bytes() {
        let page = page_of(&["<path d=\"a\"/>"; 2]);
        assert_eq!(
            share_svg_paths(&page),
            page,
            "a definition costs more than it saves"
        );
    }

    #[test]
    fn a_quoted_greater_than_does_not_end_an_element() {
        let path = "<path d=\"M0 0 L10 0 L10 10 L0 10 Z\" marker=\"a>b\" fill-rule=\"evenodd\" clip-rule=\"evenodd\" opacity=\"0.5\"/>";
        let shared = share_svg_paths(&page_of(&[path, path]));
        assert_eq!(
            shared
                .matches("<use xlink:href=\"#fw_shared_path_0\"/>")
                .count(),
            2
        );
        assert_eq!(shared.matches("<path").count(), 1);
    }

    #[test]
    fn a_different_element_named_path_ish_is_not_a_path() {
        let page = page_of(&["<pathing d=\"M0 0 L1 1 Z\"/>"; 2]);
        assert_eq!(share_svg_paths(&page), page);
    }

    #[test]
    fn an_already_shared_page_is_returned_unchanged() {
        let page = page_of(&["<use xlink:href=\"#fw_shared_path_0\"/>"; 2]);
        assert_eq!(share_svg_paths(&page), page);
    }

    #[test]
    fn a_page_places_its_assets_in_order() {
        let assets = [
            AtlasAsset::new(
                "character:1".to_string(),
                "a".to_string(),
                "<path d=\"M0 0 L1 1 Z\"/>".to_string(),
                Rect::new(0.0, 0.0, 4.0, 4.0),
            ),
            AtlasAsset::new(
                "character:2".to_string(),
                "b".to_string(),
                "<path d=\"M0 0 L2 2 Z\"/>".to_string(),
                Rect::new(0.0, 0.0, 6.0, 6.0),
            ),
        ];
        let page = AtlasPage {
            index: 0,
            width: 32,
            height: 16,
            placements: vec![
                PlacedAsset {
                    asset: 1,
                    x: 3,
                    y: 3,
                },
                PlacedAsset {
                    asset: 0,
                    x: 12,
                    y: 3,
                },
            ],
        };
        let svg = render_page(&page, &assets);
        assert!(svg.starts_with(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"32\" \
             viewBox=\"0 0 32 16\">"
        ));
        assert!(svg.ends_with("</svg>\n"));
        let first = svg
            .find("translate(3 3)")
            .expect("the first asset is placed");
        let second = svg
            .find("translate(12 3)")
            .expect("the second asset is placed");
        assert!(first < second, "placement order is paint order");
        assert!(svg.contains("<path d=\"M0 0 L2 2 Z\"/>"));
    }
}
