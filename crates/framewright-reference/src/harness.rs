//! Selection of one authored pose from a library source, and the harness movie
//! that shows it.
//!
//! The source files are libraries: their root timelines place nothing, so a
//! player that just runs the movie draws an empty stage. The oracle therefore
//! rewrites the tag stream into a one-frame movie whose only root placement is
//! the requested character at the accumulated placement matrix, and leaves every
//! definition exactly as authored.
//!
//! Direction selection looks for the wrapper sprite that carries the four
//! direction labels, descending only through single-frame containers so a
//! wrapper that merely holds the selector is never mistaken for it.

use std::collections::BTreeMap;

use swf::{CharacterId, Compression, Depth, Matrix, SwfStr, Tag, Twips};

/// The frame labels a four-direction selector sprite carries.
const DIRECTION_LABELS: [&str; 4] = ["d", "l", "u", "r"];

/// One sprite reduced to the per-frame placements pose selection needs.
pub struct Sprite {
    /// Lowercased frame label and the zero-based frame it names.
    pub labels: Vec<(String, usize)>,
    /// Per-frame placements as `(depth, character, matrix)` in source order.
    pub frames: Vec<Vec<(Depth, CharacterId, Matrix)>>,
}

/// The sprites and exports of one source file.
pub struct Library {
    sprites: BTreeMap<CharacterId, Sprite>,
    exports: BTreeMap<String, CharacterId>,
}

/// A character and the matrix that places it in stage coordinates.
pub struct Pose {
    /// Library character to draw.
    pub character: CharacterId,
    /// Placement transform in stage coordinates.
    pub matrix: Matrix,
}

impl Library {
    /// Reads the sprites and exports out of a source file.
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let buffer = swf::decompress_swf(bytes).map_err(|error| format!("{error}"))?;
        let movie = swf::parse_swf(&buffer).map_err(|error| format!("{error}"))?;
        let encoding = SwfStr::encoding_for_version(movie.header.version());
        let mut sprites = BTreeMap::new();
        let mut exports: BTreeMap<String, CharacterId> = BTreeMap::new();
        for tag in &movie.tags {
            match tag {
                Tag::DefineSprite(definition) => {
                    sprites.insert(definition.id, read_sprite(definition, encoding));
                }
                Tag::ExportAssets(assets) => {
                    for asset in assets {
                        exports
                            .entry(asset.name.to_str_lossy(encoding).into_owned())
                            .or_insert(asset.id);
                    }
                }
                Tag::SymbolClass(classes) => {
                    // `SymbolClass` is what an AVM2 export actually is, so it
                    // wins over an `ExportAssets` entry with the same name.
                    for class in classes {
                        exports.insert(
                            class.class_name.to_str_lossy(encoding).into_owned(),
                            class.id,
                        );
                    }
                }
                _ => {}
            }
        }
        Ok(Self { sprites, exports })
    }

    /// Resolves an export name to its character.
    pub fn resolve_export(&self, name: &str) -> Result<CharacterId, String> {
        if let Some(character) = self.exports.get(name) {
            return Ok(*character);
        }
        let available: Vec<&str> = self.exports.keys().map(String::as_str).collect();
        Err(format!(
            "no exported symbol named {name:?}; exports: {}",
            available
                .iter()
                .map(|name| format!("{name:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }

    /// Walks from an export to the single four-direction selector below it.
    ///
    /// `Ok(None)` means the export holds no selector, which is a plain symbol
    /// rather than an error.
    pub fn find_selector(&self, root: CharacterId) -> Result<Option<Pose>, String> {
        let mut candidates = Vec::new();
        let mut ancestry = Vec::new();
        self.visit(root, Matrix::IDENTITY, &mut ancestry, &mut candidates)?;
        match candidates.len() {
            0 => Ok(None),
            1 => Ok(Some(candidates.remove(0))),
            count => Err(format!(
                "expected one four-direction selector below export {root}, found {count}"
            )),
        }
    }

    /// Resolves one direction's animated child and its placement matrix.
    pub fn direction_pose(&self, selector: &Pose, direction: &str) -> Result<Pose, String> {
        let sprite = self
            .sprites
            .get(&selector.character)
            .ok_or_else(|| format!("character {} is not a sprite", selector.character))?;
        let frame_index = sprite
            .labels
            .iter()
            .find(|(label, _)| label == direction)
            .map(|(_, index)| *index)
            .ok_or_else(|| {
                format!(
                    "selector {} has no {direction:?} frame label",
                    selector.character
                )
            })?;
        let frame = sprite.frames.get(frame_index).ok_or_else(|| {
            format!(
                "selector {} labels frame {frame_index}, past its {} frames",
                selector.character,
                sprite.frames.len()
            )
        })?;
        let mut animated: Vec<&(Depth, CharacterId, Matrix)> = frame
            .iter()
            .filter(|(_, character, _)| self.animates(*character))
            .collect();
        if animated.len() != 1 {
            return Err(format!(
                "direction {direction:?} should hold one animated child, found {} in frame {frame_index}",
                animated.len()
            ));
        }
        let (_, child, placement) = animated.remove(0);
        Ok(Pose {
            character: *child,
            matrix: selector.matrix * *placement,
        })
    }

    fn animates(&self, character: CharacterId) -> bool {
        self.sprites
            .get(&character)
            .is_some_and(|sprite| sprite.frames.len() > 1)
    }

    fn is_selector(&self, character: CharacterId) -> bool {
        let Some(sprite) = self.sprites.get(&character) else {
            return false;
        };
        DIRECTION_LABELS
            .iter()
            .all(|direction| sprite.labels.iter().any(|(label, _)| label == direction))
    }

    fn visit(
        &self,
        character: CharacterId,
        matrix: Matrix,
        ancestry: &mut Vec<CharacterId>,
        candidates: &mut Vec<Pose>,
    ) -> Result<(), String> {
        if ancestry.contains(&character) {
            return Err(format!("recursive sprite hierarchy at {character}"));
        }
        if self.is_selector(character) {
            candidates.push(Pose { character, matrix });
            return Ok(());
        }
        let Some(sprite) = self.sprites.get(&character) else {
            return Ok(());
        };
        if sprite.frames.len() != 1 {
            return Ok(());
        }
        ancestry.push(character);
        for (_, child, placement) in &sprite.frames[0] {
            self.visit(*child, matrix * *placement, ancestry, candidates)?;
        }
        ancestry.pop();
        Ok(())
    }
}

/// Reduces a sprite definition to the per-frame placements it shows.
fn read_sprite(definition: &swf::Sprite<'_>, encoding: &'static swf::Encoding) -> Sprite {
    let mut labels: Vec<(String, usize)> = Vec::new();
    let mut frames: Vec<Vec<(Depth, CharacterId, Matrix)>> = vec![Vec::new()];
    for tag in &definition.tags {
        match tag {
            Tag::FrameLabel(label) => {
                // A label belongs to the frame being built, whose `ShowFrame`
                // has not been seen yet.
                labels.push((
                    label.label.to_str_lossy(encoding).to_lowercase(),
                    frames.len() - 1,
                ));
            }
            Tag::PlaceObject(place) => {
                let depth = place.depth;
                let frame = frames.last_mut().expect("the frame list is never empty");
                match place.action {
                    swf::PlaceObjectAction::Modify | swf::PlaceObjectAction::Replace(_) => {
                        if let Some(entry) = frame.iter_mut().find(|(at, _, _)| *at == depth) {
                            if let swf::PlaceObjectAction::Replace(character) = place.action {
                                entry.1 = character;
                            }
                            if let Some(matrix) = place.matrix {
                                entry.2 = matrix;
                            }
                        }
                    }
                    swf::PlaceObjectAction::Place(character) => {
                        frame.push((depth, character, place.matrix.unwrap_or(Matrix::IDENTITY)))
                    }
                }
            }
            Tag::RemoveObject(remove) => {
                if let Some(frame) = frames.last_mut() {
                    frame.retain(|(depth, _, _)| *depth != remove.depth);
                }
            }
            Tag::ShowFrame => frames.push(Vec::new()),
            _ => {}
        }
    }
    // The frame opened by the last `ShowFrame` belongs to the next frame, not to
    // one of its own.
    frames.truncate(usize::from(definition.num_frames));
    Sprite { labels, frames }
}

/// Builds a one-frame movie whose root shows `pose`.
pub fn build_harness(bytes: &[u8], pose: &Pose) -> Result<Vec<u8>, String> {
    let buffer = swf::decompress_swf(bytes).map_err(|error| format!("{error}"))?;
    let movie = swf::parse_swf(&buffer).map_err(|error| format!("{error}"))?;

    let mut harness: Vec<Tag<'_>> = movie
        .tags
        .into_iter()
        .filter(|tag| !is_root_timeline(tag))
        .collect();
    harness.push(Tag::PlaceObject(Box::new(swf::PlaceObject {
        version: 2,
        action: swf::PlaceObjectAction::Place(pose.character),
        depth: 1,
        matrix: Some(pose.matrix),
        color_transform: None,
        ratio: None,
        name: None,
        clip_depth: None,
        class_name: None,
        filters: None,
        background_color: None,
        blend_mode: None,
        clip_actions: None,
        has_image: false,
        is_bitmap_cached: None,
        is_visible: None,
        amf_data: None,
    })));
    harness.push(Tag::ShowFrame);
    harness.push(Tag::End);

    let mut header = movie.header.swf_header().clone();
    // Uncompressed, so the harness bytes are a pure function of the pose, and
    // one frame, because only one pose is ever drawn.
    header.compression = Compression::None;
    header.num_frames = 1;

    let mut harness_bytes = Vec::new();
    swf::write::write_swf(&header, &harness, &mut harness_bytes)
        .map_err(|error| format!("could not write the harness movie: {error}"))?;
    Ok(harness_bytes)
}

/// Whether a tag belongs to the root timeline the harness replaces.
fn is_root_timeline(tag: &Tag<'_>) -> bool {
    matches!(
        tag,
        Tag::End
            | Tag::ShowFrame
            | Tag::PlaceObject(_)
            | Tag::RemoveObject(_)
            | Tag::FrameLabel(_)
            | Tag::DoAction(_)
            | Tag::DefineSceneAndFrameLabelData(_)
    )
}

/// Rounds a stage dimension up to the even pixel count a viewport uses.
pub fn even_viewport_dimension(twips: Twips) -> u32 {
    let pixels = twips.to_pixels().ceil().max(1.0) as u32;
    pixels + (pixels % 2)
}
