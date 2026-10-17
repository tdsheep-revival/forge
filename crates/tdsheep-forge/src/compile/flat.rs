//! Baking the placements a map runtime cannot play.
//!
//! The delivered map scene is a tree of nodes, so a placement can carry a
//! transform, a color transform, a compositing group and an authored animation
//! — but not a Flash clip-depth mask, a filter chain or a blend mode. Those are
//! resolved here, exactly where the source asked for them, into one
//! content-addressed asset per authored tick:
//!
//! - a **mask** span becomes one asset holding the mask's filled outlines as an
//!   SVG clip path and the drawings it covers as its clipped content;
//! - a **filter** chain around a subtree becomes one asset whose markup nests
//!   the source's own filters, with the bounds expanded by the filters'
//!   padding so the filtered result cannot be cropped;
//! - a **blend mode** becomes one asset that draws the accumulated backdrop and
//!   the blended source in one group, so the mode applies to exactly the two
//!   layers the source asked for;
//! - a **color matrix chain** on a subtree becomes a compositing group node
//!   whose matrices the runtime applies, one boundary per authored filter.
//!
//! Flattening a pose resolves every nested clip at the time it has been
//! playing: a child starts at its first frame when its placement starts, loops
//! at its own authored rate, and keeps its phase across the parent's frames.
//! Nothing here invents an in-between pose, and no property is dropped: a
//! placement that cannot be represented is rejected with the character, the
//! timeline, the frame and the feature it reached.
//!
//! # What differs from the recorded reference
//!
//! The walk, the grouping, the element order and the translations are the
//! reference's own, but four details are deliberately different and are
//! recorded here rather than silently:
//!
//! - **Clip geometry carries no fill rule.** A `ClipPiece` holds an outline and
//!   the transform it is drawn under, so a generated `<path>` inside a
//!   `clipPath` names no rule. The reference writes `fill-rule="evenodd"
//!   clip-rule="evenodd"` on every clip path, because its mask markup is reused
//!   verbatim as clip geometry. The importer reads the clip path's geometry
//!   either way and the mask's filled outlines are the same; the one case where
//!   the two can differ is a mask outline that needs the even-odd rule.
//! - **Generated identities are content-addressed.** A bake is keyed by the
//!   digest of its own body and bounds, so two equal bakes anywhere in the map
//!   share one asset, and a filtered static character is keyed by its filter
//!   chain. The reference gives every filtered placement a fresh
//!   counter-suffixed id, so its equal bakes stay distinct assets.
//! - **Child clocks are exact.** A nested clip advances on `Time` and
//!   `FramePosition`, which are exact rationals; the reference advances on
//!   floats with an epsilon. A frame boundary therefore cannot fall on the
//!   wrong side through accumulated drift.
//! - **A static symbol keeps the document's geometry.** A clip-bound guide that
//!   the plan's walk omits is omitted where the walk draws the shape itself;
//!   a shape inside a subtree that is baked here has no cloned character to
//!   name, so it is baked as authored. The recorded reference reaches the same
//!   artwork for the delivered corpus, because every guide it reduced is drawn
//!   through the walk and not through a bake.
//!
//! The source model has one authored rate for the whole document, so a nested
//! clip's cycle is exactly its frame count in source frames. The reference
//! derives that count from a float quotient reduced by `limit_denominator`, whose
//! numerator only equals the quotient when it is already whole; the plan takes
//! the exact rational instead.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use framewright::core::color::ColorTransform;
use framewright::core::geometry::{FrameRate, Matrix, Rect};
use framewright::core::ids::{CharacterId, Depth, FrameIndex};
use framewright::render::effects::{self, color_transform_svg, filter_padding, filters_svg};
use framewright::render::symbols::{ClipPiece, StaticSymbols};
use framewright::source::{BlendMode, Document, Error, Filter};
use framewright::timeline::clock::{FramePosition, Time};
use framewright::timeline::placement::{self, Instance};
use sha2::{Digest, Sha256};

/// The depth path of a flattened pose's root.
const ROOT_PATH: &str = "root";

/// Values closer to zero than this are written as zero.
const EPSILON: f32 = 1e-7;

/// One fully static drawing left after offline nested-clip expansion.
///
/// The path is the drawing's own position in the flattened subtree. It names
/// the scene node, so a reader can follow a baked drawing back to the placement
/// it came from; it is deliberately not part of a symbol's identity, because
/// two equal drawings are one symbol wherever they sit.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    /// Depth path of the drawing, from the flattened root.
    pub path: String,
    /// Symbol the drawing paints.
    pub symbol: String,
    /// Transform from the flattened root space.
    pub matrix: Matrix,
    /// Color transform the drawing carries, absent when it changes nothing.
    pub color: Option<ColorTransform>,
}

/// Which bake registered a symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BakeKind {
    /// A static character, which keeps its own authored identity.
    Character,
    /// A clip-depth mask span and the drawings it covers.
    Mask,
    /// A filter chain around a static drawing.
    Filter,
    /// A filtered subtree that is not a mask.
    Group,
    /// A backdrop and the source blended onto it.
    Blend,
}

impl BakeKind {
    /// Returns the name the diagnostics report this bake under.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Character => "character",
            Self::Mask => "mask",
            Self::Filter => "filter",
            Self::Group => "group",
            Self::Blend => "blend",
        }
    }

    /// Whether the bake is rasterised by the delivery.
    ///
    /// A static character is markup the engine's own importer can read; a mask,
    /// a filter, a group or a blend uses an SVG feature it cannot.
    pub(crate) fn is_bake(self) -> bool {
        !matches!(self, Self::Character)
    }
}

/// One registered symbol: its markup, its bounds and its outlines.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Symbol {
    /// Content-addressed identity.
    pub key: String,
    /// Which bake registered the symbol.
    pub kind: BakeKind,
    /// The character a static symbol preserves, for a static character.
    pub character: Option<CharacterId>,
    /// SVG body, translated so its origin is the symbol origin.
    pub body: String,
    /// Logical bounds the body was translated from.
    pub bounds: Rect,
    /// Filled outlines the body draws, in the same space as `body`.
    pub clip: Vec<ClipPiece>,
}

/// The state one flattener builds up.
///
/// The flattener owns the document's static-symbol analysis as well as the
/// bakes, so the plan's walk and its baked poses share one analysis instead of
/// walking the same subtrees twice.
pub(crate) struct Flattener<'a> {
    /// The document every pose is resolved from.
    document: &'a Document,
    /// The document's static-symbol analysis.
    statics: StaticSymbols<'a>,
    /// Registered symbols, in registration order.
    symbols: Vec<Symbol>,
    /// Symbol index per content-addressed key.
    by_key: BTreeMap<String, usize>,
    /// Resolved display lists per character.
    frames: BTreeMap<CharacterId, Rc<Vec<Vec<Instance>>>>,
    /// Symbol index of each static character's own symbol.
    statics_by_character: BTreeMap<CharacterId, usize>,
    /// Symbol key of each filtered static character, by filter chain.
    filtered_statics: BTreeMap<String, String>,
}

impl<'a> Flattener<'a> {
    /// Creates the flattener of one document.
    pub(crate) fn new(document: &'a Document) -> Self {
        Self {
            document,
            statics: StaticSymbols::new(document),
            symbols: Vec::new(),
            by_key: BTreeMap::new(),
            frames: BTreeMap::new(),
            statics_by_character: BTreeMap::new(),
            filtered_statics: BTreeMap::new(),
        }
    }

    /// The rate the source authors its timelines with.
    pub(crate) fn rate(&self) -> FrameRate {
        self.document.header.frame_rate
    }

    /// Whether a character's whole subtree is text, which the scene omits.
    pub(crate) fn is_text_only(&mut self, character: CharacterId) -> Result<bool, Error> {
        self.statics.is_text_only(character)
    }

    /// Returns the resolved display lists of one timeline.
    pub(crate) fn frames(
        &mut self,
        character: CharacterId,
    ) -> Result<Rc<Vec<Vec<Instance>>>, Error> {
        if let Some(frames) = self.frames.get(&character) {
            return Ok(Rc::clone(frames));
        }
        let timeline = self.document.timeline(character).ok_or_else(|| {
            Error::unsupported(
                format!("a sprite {character} without an authored timeline"),
                Some(character),
                None,
            )
        })?;
        let frames = Rc::new(placement::evaluate(timeline, character)?);
        self.frames.insert(character, Rc::clone(&frames));
        Ok(frames)
    }

    /// Returns every symbol registered so far, in registration order.
    pub(crate) fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    /// Returns one registered symbol.
    pub(crate) fn symbol(&self, key: &str) -> Option<&Symbol> {
        self.by_key.get(key).map(|index| &self.symbols[*index])
    }

    /// Expands one looping pose of a character at an exact elapsed time.
    pub(crate) fn flatten_pose(
        &mut self,
        character: CharacterId,
        elapsed: Time,
    ) -> Result<Vec<Entry>, Error> {
        let rate = self.rate();
        let frames = self.frames(character)?;
        if frames.is_empty() {
            return Ok(Vec::new());
        }
        let position = FramePosition::at(elapsed, rate)?;
        let index = position.wrap(frames.len())?;
        // The cycles before this frame are replayed as elapsed time, so a
        // placement inside a nested clip keeps the phase it was authored with.
        let whole = position.frame - index as u64;
        let subframe = Time::from_frames(whole, rate)?.checked_add(position.fraction)?;
        let instances = frames[index].clone();
        let mut ancestry = Vec::new();
        self.flatten_frame(
            character,
            &instances,
            index as u64,
            rate,
            subframe,
            ROOT_PATH,
            Matrix::IDENTITY,
            None,
            &mut ancestry,
        )
    }

    /// Bakes a filter chain around one static character's own symbol.
    ///
    /// The symbol is shifted by the filters' padding, so the filtered artwork's
    /// origin stays the origin the plan charges to its extent, and its outlines
    /// travel with it.
    pub(crate) fn static_asset(
        &mut self,
        character: CharacterId,
        filters: &[Filter],
    ) -> Result<String, Error> {
        let base = match self.statics_by_character.get(&character) {
            Some(index) => *index,
            None => {
                let rendered = self
                    .statics
                    .body(character, &format!("static_{character}"))?;
                let index = self.register(
                    format!("character:{character}"),
                    BakeKind::Character,
                    Some(character),
                    rendered.body,
                    rendered.bounds,
                    rendered.clip,
                );
                self.statics_by_character.insert(character, index);
                index
            }
        };
        if filters.is_empty() {
            return Ok(self.symbols[base].key.clone());
        }
        let signature = format!("{character}|{}", filter_signature(filters));
        if let Some(key) = self.filtered_statics.get(&signature) {
            return Ok(key.clone());
        }
        let (body, bounds) = (self.symbols[base].body.clone(), self.symbols[base].bounds);
        let (horizontal, vertical) = filter_padding(filters);
        let shifted = format!(
            "<g transform=\"translate({} {})\">{body}</g>",
            number(horizontal),
            number(vertical),
        );
        let filtered = filters_svg(&shifted, filters, &identifier("filter", &signature))?;
        let expanded = bounds.expanded(horizontal, vertical);
        let clip = self.symbols[base]
            .clip
            .iter()
            .map(|piece| ClipPiece {
                transform: Matrix::translation(horizontal, vertical).multiply(piece.transform),
                data: piece.data.clone(),
            })
            .collect();
        let index = self.register(
            String::new(),
            BakeKind::Filter,
            None,
            filtered,
            expanded,
            clip,
        );
        let key = self.symbols[index].key.clone();
        self.filtered_statics.insert(signature, key.clone());
        Ok(key)
    }

    /// Bakes mask geometry and the drawings it covers into one symbol.
    pub(crate) fn bake_mask_group(
        &mut self,
        masks: &[Entry],
        targets: &[Entry],
    ) -> Result<String, Error> {
        self.bake_group(masks, targets, &[], BakeKind::Mask)
    }

    /// Bakes a filtered subtree into one symbol.
    pub(crate) fn bake_visual_group(
        &mut self,
        entries: &[Entry],
        filters: &[Filter],
    ) -> Result<String, Error> {
        self.bake_group(&[], entries, filters, BakeKind::Group)
    }

    /// Bakes a backdrop and the source blended onto it into one symbol.
    pub(crate) fn bake_blend_group(
        &mut self,
        backdrop: &[Entry],
        source: &[Entry],
        mode: &str,
    ) -> Result<String, Error> {
        let entries: Vec<Entry> = backdrop.iter().chain(source).cloned().collect();
        let signature = format!(
            "blend|{mode}|{}|{}",
            entry_signature(backdrop),
            entry_signature(source)
        );
        if entries.is_empty() {
            return Ok(self.bake_symbol(
                BakeKind::Blend,
                String::from("<g/>"),
                unit_rect(),
                Vec::new(),
            ));
        }
        let name = identifier("blend", &signature);
        let bounds = group_bounds(&entries, |entry| self.entry_bounds(entry));
        let backdrop_markup: String = backdrop
            .iter()
            .enumerate()
            .map(|(index, entry)| self.entry_markup(entry, &format!("{name}_backdrop{index}")))
            .collect();
        let source_markup: String = source
            .iter()
            .enumerate()
            .map(|(index, entry)| self.entry_markup(entry, &format!("{name}_source{index}")))
            .collect();
        let body = format!(
            "<g transform=\"translate({} {})\">{backdrop_markup}\
             <g style=\"mix-blend-mode:{mode}\">{source_markup}</g></g>",
            number(-bounds.x_min),
            number(-bounds.y_min),
        );
        let clip = self.rebased_clip(&entries, Matrix::translation(-bounds.x_min, -bounds.y_min));
        Ok(self.bake_symbol(BakeKind::Blend, body, bounds, clip))
    }

    /// Flattens one resolved frame.
    ///
    /// `progress` is the frame's index inside its own loop, which is what a
    /// placement's age is measured against: a placement that is replaced starts
    /// its clock again, and a placement that survives keeps it.
    #[allow(clippy::too_many_arguments)]
    fn flatten_frame(
        &mut self,
        character: CharacterId,
        instances: &[Instance],
        progress: u64,
        rate: FrameRate,
        subframe: Time,
        path: &str,
        parent_matrix: Matrix,
        parent_color: Option<ColorTransform>,
        ancestry: &mut Vec<CharacterId>,
    ) -> Result<Vec<Entry>, Error> {
        let frame = FrameIndex::new(progress as u32);
        if ancestry.contains(&character) {
            return Err(Error::unsupported(
                format!("a recursive animated sprite hierarchy at character {character}"),
                Some(character),
                Some(frame),
            ));
        }
        ancestry.push(character);

        let mut visible: Vec<Instance> = Vec::new();
        for instance in instances {
            if instance.visible && !self.statics.is_text_only(instance.character)? {
                visible.push(instance.clone());
            }
        }
        let masks: Vec<(Depth, Depth)> = visible
            .iter()
            .filter_map(|instance| instance.clip_depth.map(|end| (instance.depth, end)))
            .collect();
        let mut covered: BTreeSet<Depth> = BTreeSet::new();
        for (start, end) in &masks {
            if end.get() <= start.get() {
                return Err(Error::unsupported(
                    format!(
                        "a clip depth {end} at or above its mask depth {start} (character {character})"
                    ),
                    Some(character),
                    Some(frame),
                ));
            }
            if covered.range(*start..=*end).next().is_some() {
                return Err(Error::unsupported(
                    format!(
                        "overlapping dynamic clip-depth masks (character {character}, depth {start})"
                    ),
                    Some(character),
                    Some(frame),
                ));
            }
            covered.insert(*start);
            covered.extend(((start.get() + 1)..=end.get()).map(Depth::new));
        }

        let mut result: Vec<Entry> = Vec::new();
        for instance in &visible {
            if covered.contains(&instance.depth) {
                let Some(end) = instance.clip_depth else {
                    continue;
                };
                // A mask span is emitted at the mask's own display position, so
                // the scene draws the covered artwork where the source put it.
                let span = format!("{path}/mask{}#{}", instance.depth, instance.instance);
                let age = self.placement_age(character, progress, instance)?;
                let elapsed = Time::from_frames(age, rate)?.checked_add(subframe)?;
                let mut bare = instance.clone();
                bare.clip_depth = None;
                let mask_entries = self.flatten_placement(
                    &bare,
                    elapsed,
                    &format!("{span}/shape"),
                    parent_matrix,
                    parent_color,
                    ancestry,
                )?;
                let mut targets: Vec<Entry> = Vec::new();
                for target in visible
                    .iter()
                    .filter(|other| other.depth.get() > instance.depth.get() && other.depth <= end)
                {
                    let age = self.placement_age(character, progress, target)?;
                    let elapsed = Time::from_frames(age, rate)?.checked_add(subframe)?;
                    targets.extend(self.flatten_placement(
                        target,
                        elapsed,
                        &format!("{span}/target{}#{}", target.depth, target.instance),
                        parent_matrix,
                        parent_color,
                        ancestry,
                    )?);
                }
                if !mask_entries.is_empty() && !targets.is_empty() {
                    let symbol = self.bake_mask_group(&mask_entries, &targets)?;
                    result.push(Entry {
                        path: span,
                        symbol,
                        matrix: Matrix::IDENTITY,
                        color: None,
                    });
                }
                continue;
            }

            let age = self.placement_age(character, progress, instance)?;
            let elapsed = Time::from_frames(age, rate)?.checked_add(subframe)?;
            let entries = self.flatten_placement(
                instance,
                elapsed,
                &format!("{path}/depth{}#{}", instance.depth, instance.instance),
                parent_matrix,
                parent_color,
                ancestry,
            )?;
            match blend_mode(instance.blend) {
                Blend::None => result.extend(entries),
                Blend::Unsupported => {
                    return Err(Error::unsupported(
                        format!("a Flash blend mode (code {})", instance.blend.code()),
                        Some(character),
                        Some(frame),
                    ));
                }
                Blend::Svg(mode) => {
                    if result.is_empty() || entries.is_empty() {
                        result.extend(entries);
                        continue;
                    }
                    let symbol = self.bake_blend_group(&result, &entries, mode)?;
                    result = vec![Entry {
                        path: format!("{path}/blend{}#{}", instance.depth, instance.instance),
                        symbol,
                        matrix: Matrix::IDENTITY,
                        color: None,
                    }];
                }
            }
        }

        ancestry.pop();
        Ok(result)
    }

    /// Flattens one instance into the drawings it contributes.
    fn flatten_placement(
        &mut self,
        instance: &Instance,
        elapsed: Time,
        path: &str,
        parent_matrix: Matrix,
        parent_color: Option<ColorTransform>,
        ancestry: &mut Vec<CharacterId>,
    ) -> Result<Vec<Entry>, Error> {
        let matrix = parent_matrix.multiply(instance.matrix);
        let inner = (!effects::is_neutral(&instance.color)).then_some(instance.color);
        let color = effects::compose(parent_color.as_ref(), inner.as_ref());
        if self.statics.is_text_only(instance.character)? {
            return Ok(Vec::new());
        }
        if self.statics.is_static(instance.character)? {
            let symbol = self.static_asset(instance.character, &instance.filters)?;
            return Ok(vec![Entry {
                path: path.to_string(),
                symbol,
                matrix,
                color,
            }]);
        }
        if !instance.filters.is_empty() {
            // A filter around an animated subtree becomes a symbol of that
            // subtree in this pose, never a filter over the whole character.
            let mut bare = instance.clone();
            let filters = std::mem::take(&mut bare.filters);
            let leaves = self.flatten_placement(
                &bare,
                elapsed,
                path,
                parent_matrix,
                parent_color,
                ancestry,
            )?;
            let symbol = self.bake_visual_group(&leaves, &filters)?;
            return Ok(vec![Entry {
                path: path.to_string(),
                symbol,
                matrix: Matrix::IDENTITY,
                color: None,
            }]);
        }
        if self.document.timeline(instance.character).is_none() {
            return Err(Error::unsupported(
                format!(
                    "a placement of a character that is neither a shape nor a sprite (character {})",
                    instance.character
                ),
                Some(instance.character),
                None,
            ));
        }
        let rate = self.rate();
        let position = FramePosition::at(elapsed, rate)?;
        let frames = self.frames(instance.character)?;
        if frames.is_empty() {
            return Ok(Vec::new());
        }
        let index = position.wrap(frames.len())?;
        let instances = frames[index].clone();
        self.flatten_frame(
            instance.character,
            &instances,
            index as u64,
            rate,
            position.fraction,
            path,
            matrix,
            color,
            ancestry,
        )
    }

    /// Returns how long one placement has been playing.
    ///
    /// The age is bounded by the run of frames whose instance at that depth is
    /// the same one, which is what makes a replaced instance restart its clock.
    fn placement_age(
        &mut self,
        character: CharacterId,
        progress: u64,
        instance: &Instance,
    ) -> Result<u64, Error> {
        let frames = self.frames(character)?;
        let mut age = 0;
        let mut cursor = progress;
        while cursor > 0 {
            let previous = frames
                .get((cursor - 1) as usize)
                .and_then(|list| list.iter().find(|other| other.depth == instance.depth));
            match previous {
                Some(previous) if previous.instance == instance.instance => {
                    age += 1;
                    cursor -= 1;
                }
                _ => break,
            }
        }
        Ok(age)
    }

    /// Bakes one group: optional mask geometry, its targets, and optional
    /// filters over the result.
    fn bake_group(
        &mut self,
        masks: &[Entry],
        targets: &[Entry],
        filters: &[Filter],
        kind: BakeKind,
    ) -> Result<String, Error> {
        let signature = format!(
            "{}|{}|{}|{}",
            kind.name(),
            entry_signature(masks),
            entry_signature(targets),
            filter_signature(filters),
        );
        if targets.is_empty() {
            // A zero-size transparent symbol keeps every caller simple when a
            // mask span has nothing to show.
            return Ok(self.bake_symbol(kind, String::from("<g/>"), unit_rect(), Vec::new()));
        }
        let name = identifier(kind.name(), &signature);
        let bounds = group_bounds(targets, |entry| self.entry_bounds(entry));
        let target_markup: String = targets
            .iter()
            .enumerate()
            .map(|(index, entry)| self.entry_markup(entry, &format!("{name}_target{index}")))
            .collect();
        let content = if masks.is_empty() {
            target_markup
        } else {
            // The generated ids are deterministic, so two equal mask states at
            // different source frames stay one asset.
            let pieces = self.rebased_clip(masks, Matrix::IDENTITY);
            format!(
                "<defs><clipPath id=\"{name}_clip\" clipPathUnits=\"userSpaceOnUse\">{}</clipPath></defs>\
                 <g clip-path=\"url(#{name}_clip)\">{target_markup}</g>",
                clip_markup(&pieces),
            )
        };
        let mut bounds = bounds;
        // The clip geometry and the targets receive the same local translation,
        // so a user-space clip path stays aligned with its animated group.
        let mut body = format!(
            "<g transform=\"translate({} {})\">{content}</g>",
            number(-bounds.x_min),
            number(-bounds.y_min),
        );
        let mut offset = Matrix::translation(-bounds.x_min, -bounds.y_min);
        if !filters.is_empty() {
            body = filters_svg(&body, filters, &name)?;
            let (horizontal, vertical) = filter_padding(filters);
            bounds = bounds.expanded(horizontal, vertical);
            body = format!(
                "<g transform=\"translate({} {})\">{body}</g>",
                number(horizontal),
                number(vertical),
            );
            offset = Matrix::translation(horizontal, vertical).multiply(offset);
        }
        let clip = self.rebased_clip(targets, offset);
        Ok(self.bake_symbol(kind, body, bounds, clip))
    }

    /// Registers one content-addressed bake and returns its key.
    fn bake_symbol(
        &mut self,
        kind: BakeKind,
        markup: String,
        bounds: Rect,
        clip: Vec<ClipPiece>,
    ) -> String {
        let index = self.register(String::new(), kind, None, markup, bounds, clip);
        self.symbols[index].key.clone()
    }

    /// Registers one symbol, reusing the one an equal body already produced.
    ///
    /// `key` names a symbol whose identity is the character it preserves; an
    /// empty key asks for a content-addressed one, computed from the body and
    /// the bounds, so equal bakes anywhere in the map are one asset.
    fn register(
        &mut self,
        key: String,
        kind: BakeKind,
        character: Option<CharacterId>,
        body: String,
        bounds: Rect,
        clip: Vec<ClipPiece>,
    ) -> usize {
        let key = if key.is_empty() {
            format!(
                "{}:{}",
                kind.name(),
                digest(&format!("{body}|{}", bounds_signature(bounds)))
            )
        } else {
            key
        };
        if let Some(index) = self.by_key.get(&key) {
            return *index;
        }
        let index = self.symbols.len();
        self.symbols.push(Symbol {
            key: key.clone(),
            kind,
            character,
            body,
            bounds,
            clip,
        });
        self.by_key.insert(key, index);
        index
    }

    /// Composes one entry's markup, in the space of the group baking it.
    fn entry_markup(&self, entry: &Entry, prefix: &str) -> String {
        let symbol = self.symbol_of(entry);
        // A symbol's body is translated to its own origin, so the origin goes
        // back before the composed source-frame transform is applied.
        let transform = entry.matrix.multiply(Matrix::translation(
            symbol.bounds.x_min,
            symbol.bounds.y_min,
        ));
        let markup = format!(
            "<g transform=\"{}\">{}</g>",
            transform_attribute(&transform),
            symbol.body
        );
        color_transform_svg(&markup, entry.color.as_ref(), prefix)
    }

    /// Bounds of one entry in the space of the group baking it.
    fn entry_bounds(&self, entry: &Entry) -> Rect {
        let symbol = self.symbol_of(entry);
        entry.matrix.transform_rect(symbol.bounds)
    }

    /// Returns an entry's filled outlines, in the group's own space.
    fn entry_clip(&self, entry: &Entry) -> Vec<ClipPiece> {
        let symbol = self.symbol_of(entry);
        let offset = Matrix::translation(symbol.bounds.x_min, symbol.bounds.y_min);
        let transform = entry.matrix.multiply(offset);
        symbol
            .clip
            .iter()
            .map(|piece| ClipPiece {
                transform: transform.multiply(piece.transform),
                data: piece.data.clone(),
            })
            .collect()
    }

    /// Returns baked outlines rebased into their group's own space.
    fn rebased_clip(&self, entries: &[Entry], offset: Matrix) -> Vec<ClipPiece> {
        entries
            .iter()
            .flat_map(|entry| self.entry_clip(entry))
            .map(|piece| ClipPiece {
                transform: offset.multiply(piece.transform),
                data: piece.data,
            })
            .collect()
    }

    /// Returns the symbol one entry draws.
    fn symbol_of(&self, entry: &Entry) -> &Symbol {
        &self.symbols[self.by_key[&entry.symbol]]
    }
}

/// How a placement's blend mode is honored.
enum Blend {
    /// The mode paints as normal compositing does.
    None,
    /// The mode has an SVG equivalent, so the group it applies to is baked.
    Svg(&'static str),
    /// The mode has no equivalent in the delivered runtime.
    Unsupported,
}

/// Returns how a source blend mode is honored.
fn blend_mode(mode: BlendMode) -> Blend {
    match mode {
        BlendMode::Normal | BlendMode::Layer => Blend::None,
        BlendMode::Multiply => Blend::Svg("multiply"),
        BlendMode::Screen => Blend::Svg("screen"),
        BlendMode::Lighten => Blend::Svg("lighten"),
        BlendMode::Darken => Blend::Svg("darken"),
        BlendMode::Difference => Blend::Svg("difference"),
        BlendMode::Add => Blend::Svg("plus-lighter"),
        BlendMode::Overlay => Blend::Svg("overlay"),
        BlendMode::HardLight => Blend::Svg("hard-light"),
        BlendMode::Subtract | BlendMode::Invert | BlendMode::Alpha | BlendMode::Erase => {
            Blend::Unsupported
        }
    }
}

/// Renders a clip piece as an SVG element.
fn clip_piece_element(piece: &ClipPiece) -> String {
    format!(
        "<path transform=\"{}\" d=\"{}\"/>",
        transform_attribute(&piece.transform),
        piece.data,
    )
}

/// Returns the outlines of a clip piece list as SVG elements.
fn clip_markup(pieces: &[ClipPiece]) -> String {
    pieces.iter().map(clip_piece_element).collect()
}

/// Returns the smallest rectangle containing every entry's bounds.
fn group_bounds(entries: &[Entry], bounds_of: impl Fn(&Entry) -> Rect) -> Rect {
    entries
        .iter()
        .map(bounds_of)
        .reduce(Rect::union)
        .unwrap_or_else(unit_rect)
}

/// A canonical description of an entry list, for content-addressed identities.
fn entry_signature(entries: &[Entry]) -> String {
    entries
        .iter()
        .map(|entry| {
            format!(
                "{}|{}|{}",
                entry.symbol,
                matrix_signature(&entry.matrix),
                match &entry.color {
                    Some(color) => color_signature(color),
                    None => String::from("-"),
                }
            )
        })
        .collect::<Vec<String>>()
        .join(";")
}

/// A canonical description of a filter list.
fn filter_signature(filters: &[Filter]) -> String {
    format!("{filters:?}")
}

/// A canonical description of a matrix.
fn matrix_signature(matrix: &Matrix) -> String {
    format!(
        "{:?},{:?},{:?},{:?},{:?},{:?}",
        matrix.a, matrix.b, matrix.c, matrix.d, matrix.tx, matrix.ty
    )
}

/// A canonical description of a color transform.
fn color_signature(color: &ColorTransform) -> String {
    format!("{:?}|{:?}", color.multiply, color.offset)
}

/// A canonical description of a rectangle, for a content digest.
fn bounds_signature(bounds: Rect) -> String {
    format!(
        "{},{},{},{}",
        number(bounds.x_min),
        number(bounds.y_min),
        number(bounds.x_max),
        number(bounds.y_max),
    )
}

/// Returns a generated SVG identity for one signature.
fn identifier(prefix: &str, signature: &str) -> String {
    format!("{prefix}_{}", digest(signature))
}

/// Returns the short content digest the generated identities use.
///
/// Twenty hexadecimal digits of a SHA-256 keep the keys and the generated SVG
/// ids small while making a collision between two different bodies
/// negligible, which is what lets equal artwork share one symbol.
fn digest(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    let bytes = hasher.finalize();
    let mut text = String::with_capacity(20);
    for byte in bytes.iter().take(10) {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// A one-unit transparent rectangle, the bounds of an empty group.
fn unit_rect() -> Rect {
    Rect::new(0.0, 0.0, 1.0, 1.0)
}

/// Formats an SVG `transform` attribute for an affine matrix.
fn transform_attribute(matrix: &Matrix) -> String {
    format!(
        "matrix({} {} {} {} {} {})",
        number(matrix.a),
        number(matrix.b),
        number(matrix.c),
        number(matrix.d),
        number(matrix.tx),
        number(matrix.ty),
    )
}

/// Formats one SVG coordinate deterministically.
///
/// A finite value is written as the shortest decimal that reads back as the
/// same `f32`, and values within [`EPSILON`] of zero are written as zero. The
/// library's own SVG writer formats numbers this way; it is not reachable from
/// outside that crate, so the rule is repeated here for the markup this module
/// assembles around the bodies the library renders.
pub(crate) fn number(value: f32) -> String {
    if !value.is_finite() || value.abs() < EPSILON {
        return String::from("0");
    }
    format!("{value}")
}
