//! Generic composition of nested timelines into static symbols and posed
//! drawings.
//!
//! Every consumer resolves a source the same way: a nested timeline is walked in
//! paint order, an instance's age decides the frame its child clip shows, colors
//! compose down the chain, and the three source features the delivered schemas
//! have no field for — a clip-depth mask span, a filter chain, and a blend mode
//! — are baked into a symbol of their own, exactly where the source asked for
//! them. Clip geometry travels beside a symbol's markup, and equal bakes
//! deduplicate under a canonical signature.
//!
//! What a consumer owns is the policy. Its four decisions are the ones this
//! module cannot derive from the source, because each describes the consumer's
//! runtime rather than the artwork:
//!
//! - [`Policy::rate`] — which clock a character's pose is measured in. An
//!   export may override one character's rate; a map plays every character at
//!   the document's single authored rate.
//! - [`Policy::key`] — what makes two symbols one symbol. An export enumerates
//!   symbols under the identities the source authored; a scene addresses
//!   artwork by content and stores it under content-addressed names.
//! - [`Policy::identifier`] — how a bake's generated SVG elements are named.
//!   Those names are part of the markup, so a consumer that delivers the markup
//!   must own them.
//! - [`Policy::names_entries`] — whether the drawings of a pose carry the road
//!   they were reached through. A consumer that names scene nodes needs it; a
//!   consumer that addresses drawings by symbol index must not pay for it.
//!
//! Everything else is shared, so one fix to the walk, a bake or a signature
//! helper reaches every consumer at once.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::clock::{FramePosition, Time};
use super::placement::{self, Instance};
use crate::core::color::ColorTransform;
use crate::core::geometry::{FrameRate, Matrix, Rect};
use crate::core::ids::{CharacterId, Depth, FrameIndex};
use crate::render::effects;
use crate::render::svg::{number, transform_attribute};
use crate::render::symbols::{ClipPiece, StaticSymbols, clip_piece_element};
use crate::source::{BlendMode, Document, Error, Filter, Timeline};

/// Which bake registered a symbol.
///
/// The kind says what a consumer has to do to draw the symbol: a static
/// character is artwork the source itself authored, while every other kind is a
/// bake that resolves a feature the delivered schemas cannot place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bake {
    /// A static character, drawn as authored.
    Character,
    /// A clip-depth mask span and the drawings it covers.
    Mask,
    /// A filter chain around a static character's own symbol.
    Filter,
    /// A filtered subtree that is not a mask.
    Group,
    /// A backdrop and the source blended onto it.
    Blend,
}

impl Bake {
    /// Returns the name the key scheme and the generated identities are built
    /// from.
    pub fn name(self) -> &'static str {
        match self {
            Self::Character => "character",
            Self::Mask => "mask",
            Self::Filter => "filter",
            Self::Group => "group",
            Self::Blend => "blend",
        }
    }

    /// Whether the bake resolves a source feature a plain placement cannot
    /// carry.
    ///
    /// A consumer whose schema has no field for a mask, a filter or a blend
    /// reads this to decide which symbols it has to resolve itself.
    pub fn is_bake(self) -> bool {
        !matches!(self, Self::Character)
    }
}

/// One registered symbol: the artwork a pose draws.
#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    /// Stable identity, from [`Policy::key`].
    pub key: String,
    /// Which bake registered the symbol.
    pub kind: Bake,
    /// The character a static symbol preserves.
    ///
    /// It is set for a character symbol and absent for every bake: a bake is
    /// not the character's own artwork even when a character's shape is what it
    /// filters, so a consumer that delivers a character's artwork verbatim must
    /// not read a bake as one.
    pub character: Option<CharacterId>,
    /// The SVG body, translated so the symbol's origin is the origin of the
    /// space its placements are drawn in.
    pub body: String,
    /// Logical bounds the body was translated from.
    pub bounds: Rect,
    /// The filled outlines the body draws, in the same translated space.
    ///
    /// A mask clips with geometry, independent of paint, so this is what a
    /// later bake uses as a clip path; it is kept alongside the body instead of
    /// being recovered from the markup.
    pub clip: Vec<ClipPiece>,
}

/// Which authored step one level of a road names.
///
/// Every kind here can be read from an entry a consumer receives. The mask's
/// own geometry and the drawings a span covers are steps of the walk too, but
/// their entries exist only long enough to be baked, so a road never names
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    /// The root a road starts at.
    Root,
    /// A placement at a display-list depth.
    Depth,
    /// The mask instance that opens a clip-depth span.
    Mask,
    /// The group one blend mode baked.
    Blend,
}

/// One level of an entry's road through the nesting.
///
/// A road is the structured path a drawing was reached through: it names the
/// step, the display-list depth it sat at, and the identity of the instance that
/// placed it. A consumer formats its own labels from it, and tracing a drawing
/// back to the source needs no string archaeology. It is one small value per
/// level — no text is built per level, so naming costs nothing on a hot path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoadStep {
    /// Which authored step this level names.
    pub kind: StepKind,
    /// Display-list depth the step was authored at, when it has one.
    pub depth: Option<Depth>,
    /// Identity of the instance the step placed, when it has one.
    pub instance: Option<u64>,
}

impl RoadStep {
    /// The root every road starts at.
    fn root() -> Self {
        Self {
            kind: StepKind::Root,
            depth: None,
            instance: None,
        }
    }

    /// The level one placement adds to the road.
    fn placement(kind: StepKind, instance: &Instance) -> Self {
        Self {
            kind,
            depth: Some(instance.depth),
            instance: Some(instance.instance),
        }
    }
}

/// One drawing produced by flattening, before a consumer places it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Index of the symbol the drawing paints, in [`Composer::symbols`].
    pub symbol: usize,
    /// Transform from the space the pose was flattened in.
    pub matrix: Matrix,
    /// Color transform the drawing carries, absent when it changes nothing.
    pub color: Option<ColorTransform>,
    /// The steps the drawing was reached through, root first.
    ///
    /// Empty when the policy does not name entries (see
    /// [`Policy::names_entries`]).
    pub road: Vec<RoadStep>,
}

/// What one bake was made from, for the identity decisions a policy owns.
///
/// The composer hands this to [`Policy::key`] and [`Policy::identifier`], and
/// composes `signature` from the other fields so a policy that keys symbols by
/// identity has nothing to canonicalize itself. A policy whose identity text
/// differs — a content-addressed key over the finished body, a signature that
/// names the character a filtered static came from — reads the structured
/// fields instead, and renders its own text with [`entry_signature`],
/// [`filter_signature`] and [`bounds_signature`].
#[derive(Clone, Copy, Debug)]
pub struct BakeSource<'a> {
    /// Which bake the identity is for.
    pub kind: Bake,
    /// The character the identity is about: the one a character symbol
    /// preserves, or the one a filter bake derives from.
    ///
    /// It is absent for a mask, group or blend bake, which can hold entries
    /// from many characters.
    pub character: Option<CharacterId>,
    /// The clip geometry a mask clips with, in the group's own space.
    pub masks: &'a [Entry],
    /// The drawings the bake holds, in paint order.
    pub targets: &'a [Entry],
    /// The filter chain the bake applies, empty when it applies none.
    pub filters: &'a [Filter],
    /// The SVG `mix-blend-mode` a blend bake applies, absent for every other
    /// kind.
    pub mode: Option<&'a str>,
    /// The composer's canonical signature of every input above.
    ///
    /// A mask or group bake signs its kind, both entry lists and its filters; a
    /// blend bake signs its mode in place of the filters; a filter over a
    /// static character signs the chain alone, so a filtered character stays
    /// distinct from its unfiltered symbol; and a character symbol signs
    /// `character|<id>`, which is its own identity.
    pub signature: &'a str,
}

/// The decisions a consumer owns when it composes a document.
///
/// The composer resolves a document the same way for every consumer. These four
/// decisions cannot be derived from the source, because each describes the
/// consumer's runtime: the clock its clips play on, what counts as the same
/// symbol, how generated element names read, and whether drawings are named.
/// A consumer that leaves one of them implicit gets the wrong resource, not a
/// compile error, which is why each method says what varies and why.
pub trait Policy {
    /// Returns the rate one character's clock runs at.
    ///
    /// The rate is not always the document's: an export may override a single
    /// character's rate, and a caller may play every character at the one rate
    /// the document was authored with. The composer asks per character, because
    /// a nested clip's frame is decided by that clip's own rate, not by its
    /// parent's.
    fn rate(&self, document: &Document, character: CharacterId) -> FrameRate;

    /// Returns the key one symbol is registered under.
    ///
    /// Registration is deduplication: when a key was taken by an equal symbol,
    /// that symbol is reused and the new body is dropped. A key that merges two
    /// different bodies, or that separates two equal ones, is visible in the
    /// delivered resource, so the choice belongs here. A consumer that
    /// addresses artwork by content keys the digest of `body` and `bounds`; a
    /// consumer that preserves the source's own identities keys
    /// `source.signature`.
    fn key(&self, source: &BakeSource<'_>, body: &str, bounds: Rect) -> String;

    /// Returns the generated SVG identity one symbol's own elements are named
    /// with.
    ///
    /// A symbol names the elements it generates (`clipPath`, `filter`, and the
    /// gradients inside a character's own body) after this text, so it is called
    /// once per symbol before the body exists and may only use `source`. It must
    /// be deterministic: equal bakes are one symbol, and the body registered
    /// first already embeds the identity this call returns for the second one.
    fn identifier(&self, source: &BakeSource<'_>) -> String;

    /// Whether the entries of a pose carry the road they were reached through.
    ///
    /// A road costs one value per nesting level and one copy per entry, so a
    /// consumer that addresses drawings by symbol index answers `false` and
    /// reads an empty [`Entry::road`]; a consumer that names the node a drawing
    /// becomes answers `true` and reads the full path.
    fn names_entries(&self) -> bool;
}

/// The state one composition builds up.
///
/// The composer owns the document borrow, the registered symbols, the resolved
/// frame lists of every character it has walked, and the document's static
/// analysis, so one analysis and one resolution serve every pose a consumer
/// asks for. Every method that evaluates a pose shares the same walk, so a
/// consumer cannot accidentally resolve a document differently from another.
pub struct Composer<'a, P: Policy> {
    document: &'a Document,
    policy: P,
    statics: StaticSymbols<'a>,
    symbols: Vec<Symbol>,
    by_key: BTreeMap<String, usize>,
    frames: BTreeMap<CharacterId, Rc<Vec<Vec<Instance>>>>,
    static_symbols: BTreeMap<CharacterId, usize>,
}

impl<'a, P: Policy> Composer<'a, P> {
    /// Creates the composer of one document under one policy.
    pub fn new(document: &'a Document, policy: P) -> Self {
        Self {
            document,
            policy,
            statics: StaticSymbols::new(document),
            symbols: Vec::new(),
            by_key: BTreeMap::new(),
            frames: BTreeMap::new(),
            static_symbols: BTreeMap::new(),
        }
    }

    /// The policy the composer decides with.
    pub fn policy(&self) -> &P {
        &self.policy
    }

    /// Every symbol registered so far, in registration order.
    pub fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    /// One registered symbol, by index.
    pub fn symbol(&self, index: usize) -> Option<&Symbol> {
        self.symbols.get(index)
    }

    /// The index of a registered symbol, by key.
    pub fn index_of(&self, key: &str) -> Option<usize> {
        self.by_key.get(key).copied()
    }

    /// Returns whether a character's whole subtree is text, which a consumer
    /// omits.
    pub fn is_text_only(&mut self, character: CharacterId) -> Result<bool, Error> {
        self.statics.is_text_only(character)
    }

    /// Returns the rate one character's clock runs at.
    pub fn rate(&self, character: CharacterId) -> FrameRate {
        self.policy.rate(self.document, character)
    }

    /// Returns the resolved display lists of one character's timeline.
    ///
    /// A consumer that walks a subtree itself — to report its frames, or to find
    /// the cycle of an effect group — reads them from here, so its own walk sees
    /// exactly the instances the composer's poses place.
    pub fn frames(&mut self, character: CharacterId) -> Result<Rc<Vec<Vec<Instance>>>, Error> {
        self.frame_list(character)
    }

    /// Evaluates one exact authored pose of a character at an elapsed time in
    /// that character's own clock.
    ///
    /// The pose is the frame the clock has reached an integer number of times;
    /// the cycles already played are kept in the sub-frame, so a placement
    /// inside this character keeps the phase it was authored with. Nothing is
    /// interpolated: one authored frame is selected, at the rate
    /// [`Policy::rate`] gives this character.
    pub fn flatten_pose(
        &mut self,
        character: CharacterId,
        elapsed: Time,
    ) -> Result<Vec<Entry>, Error> {
        let rate = self.rate(character);
        let frames = self.frame_list(character)?;
        if frames.is_empty() {
            // A clip that authors no frame draws nothing; a consumer sampling its
            // whole cycle gets an empty pose instead of a failure.
            return Ok(Vec::new());
        }
        let position = FramePosition::at(elapsed, rate)?;
        let index = position.wrap(frames.len())?;
        // The cycles before this frame are replayed as elapsed time, so a
        // placement inside a nested clip keeps the phase it was authored with.
        let whole = position.frame - index as u64;
        let subframe = Time::from_frames(whole, rate)?.checked_add(position.fraction)?;
        let instances = frames[index].clone();
        let mut road = self.road();
        let mut ancestry = Vec::new();
        self.flatten_level(
            character,
            &instances,
            index as u64,
            rate,
            subframe,
            &mut road,
            Matrix::IDENTITY,
            None,
            &mut ancestry,
        )
    }

    /// Evaluates one exact authored frame of a character, at a rate and
    /// sub-frame fraction the caller decides.
    ///
    /// This is the entry point for a consumer that plays authored frames itself
    /// — a compiled action's poses are the frames of its own timeline, in order,
    /// and loop or clamp at runtime. The frame is not wrapped, so the caller
    /// owns the clock; the fraction carries how far into that frame the sample
    /// sits, which is what a nested clip's phase is measured from.
    pub fn flatten_frame(
        &mut self,
        character: CharacterId,
        frame: u64,
        rate: FrameRate,
        subframe: Time,
    ) -> Result<Vec<Entry>, Error> {
        let index = usize::try_from(frame).map_err(|_| {
            Error::malformed(
                format!("frame {frame} is outside the timeline of character {character}"),
                None,
            )
        })?;
        let instances = self.frame(character, index)?;
        let mut road = self.road();
        let mut ancestry = Vec::new();
        self.flatten_level(
            character,
            &instances,
            frame,
            rate,
            subframe,
            &mut road,
            Matrix::IDENTITY,
            None,
            &mut ancestry,
        )
    }

    /// Returns the symbol of a static character, with its filters baked in.
    ///
    /// The character's own symbol is registered once; a filter chain produces
    /// one more symbol whose body nests the source's own filters and whose
    /// bounds grow by the filters' padding, so the filtered origin stays the
    /// origin a consumer charges to the placement.
    pub fn static_symbol(
        &mut self,
        character: CharacterId,
        filters: &[Filter],
    ) -> Result<usize, Error> {
        let base = match self.static_symbols.get(&character) {
            Some(index) => *index,
            None => {
                let signature = format!("character|{character}");
                let source = BakeSource {
                    kind: Bake::Character,
                    character: Some(character),
                    masks: &[],
                    targets: &[],
                    filters: &[],
                    mode: None,
                    signature: &signature,
                };
                let prefix = self.policy.identifier(&source);
                let rendered = self.statics.body(character, &prefix)?;
                let index = self.register(&source, rendered.body, rendered.bounds, rendered.clip);
                self.static_symbols.insert(character, index);
                index
            }
        };
        if filters.is_empty() {
            return Ok(base);
        }

        let signature = filter_signature(filters);
        let source = BakeSource {
            kind: Bake::Filter,
            character: Some(character),
            masks: &[],
            targets: &[],
            filters,
            mode: None,
            signature: &signature,
        };
        let identifier = self.policy.identifier(&source);
        let (body, bounds, clip) = {
            let symbol = &self.symbols[base];
            (symbol.body.clone(), symbol.bounds, symbol.clip.clone())
        };
        let (horizontal, vertical) = effects::filter_padding(filters);
        let shifted = format!(
            "<g transform=\"translate({} {})\">{body}</g>",
            number(horizontal),
            number(vertical),
        );
        let filtered = effects::filters_svg(&shifted, filters, &identifier)?;
        let clip = clip
            .into_iter()
            .map(|piece| ClipPiece {
                transform: Matrix::translation(horizontal, vertical).multiply(piece.transform),
                data: piece.data,
                winding: piece.winding,
            })
            .collect();
        Ok(self.register(
            &source,
            filtered,
            bounds.expanded(horizontal, vertical),
            clip,
        ))
    }

    /// Bakes mask geometry and the drawings it covers into one symbol.
    pub fn bake_mask_group(&mut self, masks: &[Entry], targets: &[Entry]) -> Result<usize, Error> {
        self.bake_group(masks, targets, &[], Bake::Mask)
    }

    /// Bakes a filtered subtree into one symbol.
    pub fn bake_visual_group(
        &mut self,
        entries: &[Entry],
        filters: &[Filter],
    ) -> Result<usize, Error> {
        self.bake_group(&[], entries, filters, Bake::Group)
    }

    /// Bakes a backdrop and the source blended onto it into one symbol.
    ///
    /// The mode is the SVG `mix-blend-mode` to apply; it is part of the bake's
    /// identity, so two different modes over equal entries stay two symbols.
    pub fn bake_blend_group(
        &mut self,
        backdrop: &[Entry],
        source: &[Entry],
        mode: &str,
    ) -> Result<usize, Error> {
        let signature = BakeSource::blend_signature(backdrop, source, mode);
        let baked = BakeSource {
            kind: Bake::Blend,
            character: None,
            masks: backdrop,
            targets: source,
            filters: &[],
            mode: Some(mode),
            signature: &signature,
        };
        let entries: Vec<Entry> = backdrop.iter().chain(source).cloned().collect();
        if entries.is_empty() {
            return Ok(self.register(&baked, String::from("<g/>"), unit_rect(), Vec::new()));
        }
        let identifier = self.policy.identifier(&baked);
        let bounds = group_bounds(&entries, |entry| self.entry_bounds(entry));
        let backdrop_markup: String = backdrop
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                self.entry_markup(entry, &format!("{identifier}_backdrop{index}"))
            })
            .collect();
        let source_markup: String = source
            .iter()
            .enumerate()
            .map(|(index, entry)| self.entry_markup(entry, &format!("{identifier}_source{index}")))
            .collect();
        let body = format!(
            "<g transform=\"translate({} {})\">{backdrop_markup}<g style=\"mix-blend-mode:{mode}\">{source_markup}</g></g>",
            number(-bounds.x_min),
            number(-bounds.y_min),
        );
        let clip = self.rebased_clip(&entries, Matrix::translation(-bounds.x_min, -bounds.y_min));
        Ok(self.register(&baked, body, bounds, clip))
    }

    /// The road a pose starts at.
    fn road(&self) -> Vec<RoadStep> {
        let mut road = Vec::new();
        self.push_step(&mut road, RoadStep::root());
        road
    }

    /// Pushes one road level, when the policy names entries.
    fn push_step(&self, road: &mut Vec<RoadStep>, step: RoadStep) {
        if self.policy.names_entries() {
            road.push(step);
        }
    }

    /// Pops the level [`Composer::push_step`] pushed.
    fn pop_step(&self, road: &mut Vec<RoadStep>) {
        if self.policy.names_entries() {
            road.pop();
        }
    }

    /// One drawing, with the road it was reached through.
    fn entry(
        &self,
        symbol: usize,
        matrix: Matrix,
        color: Option<ColorTransform>,
        road: &[RoadStep],
    ) -> Entry {
        Entry {
            symbol,
            matrix,
            color,
            road: if self.policy.names_entries() {
                road.to_vec()
            } else {
                Vec::new()
            },
        }
    }

    /// Returns the resolved display lists of a character's timeline.
    fn frame_list(&mut self, character: CharacterId) -> Result<Rc<Vec<Vec<Instance>>>, Error> {
        if let Some(frames) = self.frames.get(&character) {
            return Ok(Rc::clone(frames));
        }
        let timeline: &Timeline = self.document.timeline(character).ok_or_else(|| {
            Error::unsupported(
                format!("a timeline (character {character} has none)"),
                Some(character),
                None,
            )
        })?;
        let frames = Rc::new(placement::evaluate(timeline, character)?);
        self.frames.insert(character, Rc::clone(&frames));
        Ok(frames)
    }

    /// Returns the instances of one frame of a character's timeline.
    fn frame(&mut self, character: CharacterId, frame: usize) -> Result<Vec<Instance>, Error> {
        let frames = self.frame_list(character)?;
        frames.get(frame).cloned().ok_or_else(|| {
            Error::malformed(
                format!("frame {frame} is outside the timeline of character {character}"),
                None,
            )
        })
    }

    /// Returns how many frames a placement has been present for.
    ///
    /// The age is bounded by the run of frames whose instance at that depth is
    /// the same one, which is what makes a replaced instance restart its clock.
    fn placement_age(
        &mut self,
        character: CharacterId,
        frame: u64,
        instance: &Instance,
    ) -> Result<u64, Error> {
        let frames = self.frame_list(character)?;
        let mut age = 0;
        let mut cursor = frame;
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

    /// Flattens one resolved frame.
    ///
    /// The parameters are the frame being flattened, the clock its children are
    /// placed on, the road they were reached through, the parent's transform and
    /// color, and the ancestry that guards against a recursive hierarchy;
    /// grouping them into a struct would only rename the same values.
    #[allow(clippy::too_many_arguments)]
    fn flatten_level(
        &mut self,
        character: CharacterId,
        instances: &[Instance],
        progress: u64,
        rate: FrameRate,
        subframe: Time,
        road: &mut Vec<RoadStep>,
        parent_matrix: Matrix,
        parent_color: Option<ColorTransform>,
        ancestry: &mut Vec<CharacterId>,
    ) -> Result<Vec<Entry>, Error> {
        let frame = FrameIndex::new(progress as u32);
        if ancestry.contains(&character) {
            return Err(Error::unsupported(
                "a recursive animated sprite hierarchy",
                Some(character),
                Some(frame),
            ));
        }
        ancestry.push(character);

        let mut visible = Vec::new();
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
                self.push_step(road, RoadStep::placement(StepKind::Mask, instance));
                let mask_entries = self.flatten_mask(
                    character,
                    progress,
                    rate,
                    subframe,
                    instance,
                    road,
                    parent_matrix,
                    parent_color,
                    ancestry,
                )?;
                let mut targets = Vec::new();
                for target in visible
                    .iter()
                    .filter(|other| other.depth.get() > instance.depth.get() && other.depth <= end)
                {
                    let age = self.placement_age(character, progress, target)?;
                    let elapsed = Time::from_frames(age, rate)?.checked_add(subframe)?;
                    targets.extend(self.flatten_placement(
                        target,
                        elapsed,
                        road,
                        parent_matrix,
                        parent_color,
                        ancestry,
                    )?);
                }
                if !mask_entries.is_empty() && !targets.is_empty() {
                    let symbol = self.bake_mask_group(&mask_entries, &targets)?;
                    result.push(self.entry(symbol, Matrix::IDENTITY, None, road));
                }
                self.pop_step(road);
                continue;
            }

            let age = self.placement_age(character, progress, instance)?;
            let elapsed = Time::from_frames(age, rate)?.checked_add(subframe)?;
            self.push_step(road, RoadStep::placement(StepKind::Depth, instance));
            let entries = self.flatten_placement(
                instance,
                elapsed,
                road,
                parent_matrix,
                parent_color,
                ancestry,
            )?;
            self.pop_step(road);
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
                    self.push_step(road, RoadStep::placement(StepKind::Blend, instance));
                    result = vec![self.entry(symbol, Matrix::IDENTITY, None, road)];
                    self.pop_step(road);
                }
            }
        }

        ancestry.pop();
        Ok(result)
    }

    /// Flattens a mask instance without its clipping, for use as clip geometry.
    #[allow(clippy::too_many_arguments)]
    fn flatten_mask(
        &mut self,
        character: CharacterId,
        progress: u64,
        rate: FrameRate,
        subframe: Time,
        instance: &Instance,
        road: &mut Vec<RoadStep>,
        parent_matrix: Matrix,
        parent_color: Option<ColorTransform>,
        ancestry: &mut Vec<CharacterId>,
    ) -> Result<Vec<Entry>, Error> {
        let age = self.placement_age(character, progress, instance)?;
        let elapsed = Time::from_frames(age, rate)?.checked_add(subframe)?;
        let mut bare = instance.clone();
        bare.clip_depth = None;
        self.flatten_placement(&bare, elapsed, road, parent_matrix, parent_color, ancestry)
    }

    /// Flattens one instance into the drawings it contributes.
    fn flatten_placement(
        &mut self,
        instance: &Instance,
        elapsed: Time,
        road: &mut Vec<RoadStep>,
        parent_matrix: Matrix,
        parent_color: Option<ColorTransform>,
        ancestry: &mut Vec<CharacterId>,
    ) -> Result<Vec<Entry>, Error> {
        let matrix = parent_matrix.multiply(instance.matrix);
        let inner = (!effects::is_neutral(&instance.color)).then_some(instance.color);
        let color = effects::compose(parent_color.as_ref(), inner.as_ref());

        if self.statics.is_static(instance.character)? {
            let symbol = self.static_symbol(instance.character, &instance.filters)?;
            return Ok(vec![self.entry(symbol, matrix, color, road)]);
        }
        if !instance.filters.is_empty() {
            // A filter around an animated subtree becomes a symbol of that
            // subtree in this pose, never a filter over the whole character.
            let mut bare = instance.clone();
            let filters = std::mem::take(&mut bare.filters);
            let leaves = self.flatten_placement(
                &bare,
                elapsed,
                road,
                parent_matrix,
                parent_color,
                ancestry,
            )?;
            let symbol = self.bake_visual_group(&leaves, &filters)?;
            return Ok(vec![self.entry(symbol, Matrix::IDENTITY, None, road)]);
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

        let child_rate = self.rate(instance.character);
        let position = FramePosition::at(elapsed, child_rate)?;
        let frames = self.frame_list(instance.character)?;
        let index = position.wrap(frames.len())?;
        let instances = frames[index].clone();
        self.flatten_level(
            instance.character,
            &instances,
            index as u64,
            child_rate,
            position.fraction,
            road,
            matrix,
            color,
            ancestry,
        )
    }

    /// Bakes one group: optional mask geometry, its targets, and optional
    /// filters over the result.
    fn bake_group(
        &mut self,
        masks: &[Entry],
        targets: &[Entry],
        filters: &[Filter],
        kind: Bake,
    ) -> Result<usize, Error> {
        let signature = BakeSource::group_signature(kind, masks, targets, filters);
        let source = BakeSource {
            kind,
            character: None,
            masks,
            targets,
            filters,
            mode: None,
            signature: &signature,
        };
        if targets.is_empty() {
            // A zero-size transparent symbol keeps every caller simple when a
            // mask span has nothing to show.
            return Ok(self.register(&source, String::from("<g/>"), unit_rect(), Vec::new()));
        }
        let identifier = self.policy.identifier(&source);
        let bounds = group_bounds(targets, |entry| self.entry_bounds(entry));
        let target_markup: String = targets
            .iter()
            .enumerate()
            .map(|(index, entry)| self.entry_markup(entry, &format!("{identifier}_target{index}")))
            .collect();
        let content = if masks.is_empty() {
            target_markup
        } else {
            let pieces: Vec<ClipPiece> = masks
                .iter()
                .flat_map(|entry| self.entry_clip(entry))
                .collect();
            format!(
                "<defs><clipPath id=\"{identifier}_clip\" clipPathUnits=\"userSpaceOnUse\">{}</clipPath></defs><g clip-path=\"url(#{identifier}_clip)\">{target_markup}</g>",
                clip_markup(&pieces),
            )
        };
        let mut bounds = bounds;
        let mut body = format!(
            "<g transform=\"translate({} {})\">{content}</g>",
            number(-bounds.x_min),
            number(-bounds.y_min),
        );
        let mut offset = Matrix::translation(-bounds.x_min, -bounds.y_min);
        if !filters.is_empty() {
            body = effects::filters_svg(&body, filters, &identifier)?;
            let (horizontal, vertical) = effects::filter_padding(filters);
            bounds = bounds.expanded(horizontal, vertical);
            body = format!(
                "<g transform=\"translate({} {})\">{body}</g>",
                number(horizontal),
                number(vertical),
            );
            offset = Matrix::translation(horizontal, vertical).multiply(offset);
        }
        let clip = self.rebased_clip(targets, offset);
        Ok(self.register(&source, body, bounds, clip))
    }

    /// Registers one symbol under the policy's key, reusing an equal one.
    fn register(
        &mut self,
        source: &BakeSource<'_>,
        body: String,
        bounds: Rect,
        clip: Vec<ClipPiece>,
    ) -> usize {
        let key = self.policy.key(source, &body, bounds);
        if let Some(index) = self.by_key.get(&key) {
            return *index;
        }
        let index = self.symbols.len();
        self.symbols.push(Symbol {
            key: key.clone(),
            kind: source.kind,
            // Only a character symbol preserves artwork a consumer can draw on
            // its own; a bake derived from a character is still a bake.
            character: match source.kind {
                Bake::Character => source.character,
                Bake::Filter | Bake::Mask | Bake::Group | Bake::Blend => None,
            },
            body,
            bounds,
            clip,
        });
        self.by_key.insert(key, index);
        index
    }

    /// Composes one entry's markup, in the space of the group baking it.
    fn entry_markup(&self, entry: &Entry, prefix: &str) -> String {
        let symbol = &self.symbols[entry.symbol];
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
        effects::color_transform_svg(&markup, entry.color.as_ref(), prefix)
    }

    /// Bounds of one entry in the space of the group baking it.
    fn entry_bounds(&self, entry: &Entry) -> Rect {
        let symbol = &self.symbols[entry.symbol];
        entry.matrix.transform_rect(symbol.bounds)
    }

    /// Returns an entry's filled outlines, in the group's own space.
    fn entry_clip(&self, entry: &Entry) -> Vec<ClipPiece> {
        let symbol = &self.symbols[entry.symbol];
        let offset = Matrix::translation(symbol.bounds.x_min, symbol.bounds.y_min);
        let transform = entry.matrix.multiply(offset);
        symbol
            .clip
            .iter()
            .map(|piece| ClipPiece {
                transform: transform.multiply(piece.transform),
                data: piece.data.clone(),
                winding: piece.winding,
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
                winding: piece.winding,
            })
            .collect()
    }
}

impl<'a> BakeSource<'a> {
    /// The signature of a mask or group bake.
    fn group_signature(
        kind: Bake,
        masks: &[Entry],
        targets: &[Entry],
        filters: &[Filter],
    ) -> String {
        format!(
            "{}|{}|{}|{}",
            kind.name(),
            entry_signature(masks, index_identity),
            entry_signature(targets, index_identity),
            filter_signature(filters),
        )
    }

    /// The signature of a blend bake, which carries the mode instead of a filter
    /// chain.
    fn blend_signature(backdrop: &[Entry], source: &[Entry], mode: &str) -> String {
        format!(
            "{}|{}|{}|{}",
            Bake::Blend.name(),
            mode,
            entry_signature(backdrop, index_identity),
            entry_signature(source, index_identity),
        )
    }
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

/// A one-unit transparent rectangle, the bounds of an empty group.
fn unit_rect() -> Rect {
    Rect::new(0.0, 0.0, 1.0, 1.0)
}

/// Returns a canonical description of an entry list, for identity decisions.
///
/// The text names each entry's symbol, transform and color in paint order. Two
/// lists describe the same drawings exactly when their signatures are equal, and
/// the entries' bounds are deliberately left out: a canonical clip path covers
/// them, so a bounding rectangle that differs by a hair must not fork a symbol.
/// `identity` names the symbol an entry draws — the index for a consumer that
/// enumerates symbols, the symbol's key for one that addresses artwork by
/// content — because the choice decides which equal bakes merge.
pub fn entry_signature(entries: &[Entry], identity: impl Fn(&Entry) -> String) -> String {
    entries
        .iter()
        .map(|entry| {
            format!(
                "{}|{}|{}",
                identity(entry),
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

/// Returns the composer's own description of an entry list, which names each
/// symbol by its index in the registry.
fn index_identity(entry: &Entry) -> String {
    entry.symbol.to_string()
}

/// A canonical description of a filter list.
pub fn filter_signature(filters: &[Filter]) -> String {
    format!("{filters:?}")
}

/// A canonical description of a matrix.
pub fn matrix_signature(matrix: &Matrix) -> String {
    format!(
        "{:?},{:?},{:?},{:?},{:?},{:?}",
        matrix.a, matrix.b, matrix.c, matrix.d, matrix.tx, matrix.ty
    )
}

/// A canonical description of a color transform.
pub fn color_signature(color: &ColorTransform) -> String {
    format!("{:?}|{:?}", color.multiply, color.offset)
}

/// A canonical description of a rectangle.
///
/// A consumer that keys symbols by content digests the body together with these
/// numbers, so two equal bodies with different bounds stay two symbols.
pub fn bounds_signature(bounds: Rect) -> String {
    format!(
        "{},{},{},{}",
        number(bounds.x_min),
        number(bounds.y_min),
        number(bounds.x_max),
        number(bounds.y_max),
    )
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
