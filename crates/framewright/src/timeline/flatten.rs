//! Offline flattening of nested timelines into static symbols and stepped poses.
//!
//! Every authored tick of every action is evaluated here, once, so a runtime
//! only has to place static artwork. The module reads the semantics recorded in
//! the reference implementation's `flatten.py`: instance age decides a child
//! clip's frame, masks, filters and blend modes become symbols of their own, and
//! drawing order is the source's own.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use super::clock::{FramePosition, Time};
use super::placement::{self, Instance};
use super::selection::{self, DIRECTION_LABELS};
use super::{
    Action, Animation, Direction, Export, FrameRange, PlacedSymbol, RootTransform, Step, Symbol,
};
use crate::core::color::ColorTransform;
use crate::core::geometry::{FrameRate, Matrix, Rect};
use crate::core::ids::{CharacterId, Depth, FrameIndex};
use crate::render::effects;
use crate::render::svg::transform_attribute;
use crate::render::symbols::{ClipPiece, StaticSymbols};
use crate::source::{BlendMode, Document, Error, Filter, Timeline};

/// Compiles the export of a document into an animation resource.
pub fn compile(document: &Document, export: &Export) -> Result<Animation, Error> {
    let (selector, selector_matrix) = selection::find_selector(document, export.root)?;
    let sampling = selection::sampling_rate(document, &export.sprite_fps);
    let mut flattener = Flattener::new(document, &export.sprite_fps);

    let labels: Vec<&str> = DIRECTION_LABELS
        .iter()
        .copied()
        .filter(|label| has_label(document, selector, label))
        .collect();
    if labels.len() < 3 {
        return Err(Error::unsupported(
            format!(
                "an export without at least three labeled directions (found {})",
                labels.len()
            ),
            Some(export.root),
            None,
        ));
    }

    let mut actions: Vec<Action> = Vec::new();
    let mut actions_by_clip: HashMap<CharacterId, Vec<(String, usize)>> = HashMap::new();
    let mut directions = Vec::new();
    for label in labels {
        let (clip, direction_matrix) = selection::direction_sprite(document, selector, label)?;
        let references = match actions_by_clip.get(&clip) {
            Some(references) => references.clone(),
            None => {
                let built = flattener.build_actions(clip, sampling)?;
                let base = actions.len();
                let references: Vec<(String, usize)> = built
                    .iter()
                    .enumerate()
                    .map(|(offset, action)| (action.name.clone(), base + offset))
                    .collect();
                actions.extend(built);
                actions_by_clip.insert(clip, references.clone());
                references
            }
        };
        directions.push(Direction {
            name: selection::named_direction(label),
            matrix: direction_matrix,
            actions: references,
        });
    }

    let root = RootTransform {
        authored: selector_matrix,
        unit_scale: selector_matrix.without_scale(),
    };
    let mut bounds: Option<Rect> = None;
    let mut bounds_without_root_scale: Option<Rect> = None;
    for direction in &directions {
        for (_, action) in &direction.actions {
            for step in &actions[*action].steps {
                for placement in &step.placements {
                    let symbol_bounds = flattener.symbols.symbols[placement.symbol].bounds;
                    let authored = root
                        .authored
                        .multiply(direction.matrix)
                        .multiply(placement.matrix)
                        .transform_rect(symbol_bounds);
                    let unit_scale = root
                        .unit_scale
                        .multiply(direction.matrix)
                        .multiply(placement.matrix)
                        .transform_rect(symbol_bounds);
                    bounds = Some(match bounds {
                        Some(current) => current.union(authored),
                        None => authored,
                    });
                    bounds_without_root_scale = Some(match bounds_without_root_scale {
                        Some(current) => current.union(unit_scale),
                        None => unit_scale,
                    });
                }
            }
        }
    }

    Ok(Animation {
        fps: sampling,
        root,
        directions,
        actions,
        symbols: flattener.symbols.symbols,
        bounds: bounds.unwrap_or_default(),
        bounds_without_root_scale: bounds_without_root_scale.unwrap_or_default(),
    })
}

/// Whether a selector sprite carries one direction label.
fn has_label(document: &Document, selector: CharacterId, label: &str) -> bool {
    document.timeline(selector).is_some_and(|timeline| {
        timeline
            .labels
            .iter()
            .any(|(name, _)| name.to_lowercase() == label)
    })
}

/// One drawing produced by flattening, before it becomes a placement.
#[derive(Clone, Debug)]
struct Entry {
    symbol: usize,
    matrix: Matrix,
    color: Option<ColorTransform>,
}

/// The symbols one compilation registers.
#[derive(Default)]
struct SymbolTable {
    symbols: Vec<Symbol>,
    by_key: BTreeMap<String, usize>,
}

impl SymbolTable {
    /// Registers a symbol, reusing the one an equal body already produced.
    fn register(&mut self, key: String, body: String, bounds: Rect, clip: Vec<ClipPiece>) -> usize {
        if let Some(index) = self.by_key.get(&key) {
            return *index;
        }
        let index = self.symbols.len();
        self.symbols.push(Symbol {
            key: key.clone(),
            body,
            bounds,
            clip,
        });
        self.by_key.insert(key, index);
        index
    }
}

/// The state one compilation builds up.
struct Flattener<'a> {
    document: &'a Document,
    overrides: &'a BTreeMap<CharacterId, FrameRate>,
    statics: StaticSymbols<'a>,
    symbols: SymbolTable,
    frames: HashMap<CharacterId, Rc<Vec<Vec<Instance>>>>,
    static_symbols: HashMap<CharacterId, usize>,
}

impl<'a> Flattener<'a> {
    fn new(document: &'a Document, overrides: &'a BTreeMap<CharacterId, FrameRate>) -> Self {
        Self {
            document,
            overrides,
            statics: StaticSymbols::new(document),
            symbols: SymbolTable::default(),
            frames: HashMap::new(),
            static_symbols: HashMap::new(),
        }
    }

    /// Compiles every action of one directional clip.
    fn build_actions(
        &mut self,
        clip: CharacterId,
        sampling: FrameRate,
    ) -> Result<Vec<Action>, Error> {
        let rate = selection::effective_rate(self.document, clip, self.overrides);
        let mut actions = Vec::new();
        for declared in selection::action_ranges(self.document, clip)? {
            let range = declared.range;
            let looping = declared.action == "walk";
            // A walk that ends in Animate's generated control frame has no pose
            // of its own there: the frame only loops the clip, so it is not
            // presented. The authored span is kept either way, because it is
            // what the source declares.
            let omitted = looping
                && crate::script::terminal_walk_control(
                    self.document,
                    clip,
                    range.end,
                    range.start,
                    &declared.source_label,
                )?;
            let presentable = FrameRange {
                start: range.start,
                end: if omitted {
                    FrameIndex::new(range.end.get() - 1)
                } else {
                    range.end
                },
            };
            if presentable.is_empty() {
                return Err(Error::unsupported(
                    format!(
                        "an action without presentable frames ({} of character {clip})",
                        declared.action
                    ),
                    Some(clip),
                    Some(range.start),
                ));
            }
            let samples = sample_count(presentable, rate, sampling)?;
            let mut steps = Vec::with_capacity(samples as usize);
            for sample in 0..samples {
                steps.push(self.sample(clip, presentable, sample, rate, sampling)?);
            }
            actions.push(Action {
                name: declared.action.clone(),
                source_label: declared.source_label,
                range,
                presentable,
                looping,
                terminal_control_omitted: omitted,
                frame_rate: rate,
                steps,
            });
        }
        Ok(actions)
    }

    /// Evaluates one sampled tick of an action.
    fn sample(
        &mut self,
        clip: CharacterId,
        range: FrameRange,
        sample: u32,
        rate: FrameRate,
        sampling: FrameRate,
    ) -> Result<Step, Error> {
        let position = FramePosition::from_sample(range.start.get(), sample, rate, sampling)?;
        let last = u64::from(range.end.get());
        if position.frame < u64::from(range.start.get()) || position.frame >= last {
            return Err(Error::malformed(
                format!(
                    "sample {sample} of character {clip} falls outside frames {}..{last}",
                    range.start
                ),
                Some(sample as usize),
            ));
        }
        let frame = position.frame as usize;
        let instances = self.frame(clip, frame)?;
        let mut ancestry = Vec::new();
        let entries = self.flatten_frame(
            clip,
            &instances,
            position.frame,
            rate,
            position.fraction,
            Matrix::IDENTITY,
            None,
            &mut ancestry,
        )?;
        Ok(Step {
            frame: FrameIndex::new(frame as u32),
            placements: entries
                .into_iter()
                .map(|entry| PlacedSymbol {
                    symbol: entry.symbol,
                    matrix: entry.matrix,
                    color: entry.color,
                })
                .collect(),
        })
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
    /// placed on, the parent's transform and color, and the ancestry that
    /// guards against a recursive hierarchy; grouping them into a struct would
    /// only rename the same values.
    #[allow(clippy::too_many_arguments)]
    fn flatten_frame(
        &mut self,
        character: CharacterId,
        instances: &[Instance],
        frame: u64,
        rate: FrameRate,
        subframe: Time,
        parent_matrix: Matrix,
        parent_color: Option<ColorTransform>,
        ancestry: &mut Vec<CharacterId>,
    ) -> Result<Vec<Entry>, Error> {
        if ancestry.contains(&character) {
            return Err(Error::unsupported(
                "a recursive animated sprite hierarchy",
                Some(character),
                Some(FrameIndex::new(frame as u32)),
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
                    Some(FrameIndex::new(frame as u32)),
                ));
            }
            if covered.range(*start..=*end).next().is_some() {
                return Err(Error::unsupported(
                    format!(
                        "overlapping dynamic clip-depth masks (character {character}, depth {start})"
                    ),
                    Some(character),
                    Some(FrameIndex::new(frame as u32)),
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
                let mask_entries = self.flatten_mask(
                    character,
                    frame,
                    rate,
                    subframe,
                    instance,
                    parent_matrix,
                    parent_color,
                    ancestry,
                )?;
                let mut targets = Vec::new();
                for target in visible
                    .iter()
                    .filter(|other| other.depth.get() > instance.depth.get() && other.depth <= end)
                {
                    let age = self.placement_age(character, frame, target)?;
                    let elapsed = Time::from_frames(age, rate)?.checked_add(subframe)?;
                    targets.extend(self.flatten_placement(
                        target,
                        elapsed,
                        parent_matrix,
                        parent_color,
                        ancestry,
                    )?);
                }
                if !mask_entries.is_empty() && !targets.is_empty() {
                    let symbol = self.bake_mask_group(&mask_entries, &targets)?;
                    result.push(Entry {
                        symbol,
                        matrix: Matrix::IDENTITY,
                        color: None,
                    });
                }
                continue;
            }

            let age = self.placement_age(character, frame, instance)?;
            let elapsed = Time::from_frames(age, rate)?.checked_add(subframe)?;
            let entries =
                self.flatten_placement(instance, elapsed, parent_matrix, parent_color, ancestry)?;
            match blend_mode(instance.blend) {
                Blend::None => result.extend(entries),
                Blend::Unsupported => {
                    return Err(Error::unsupported(
                        format!("a Flash blend mode (code {})", instance.blend.code()),
                        Some(character),
                        Some(FrameIndex::new(frame as u32)),
                    ));
                }
                Blend::Svg(mode) => {
                    if result.is_empty() || entries.is_empty() {
                        result.extend(entries);
                        continue;
                    }
                    let symbol = self.bake_blend_group(&result, &entries, mode)?;
                    result = vec![Entry {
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

    /// Flattens a mask instance without its clipping, for use as clip geometry.
    #[allow(clippy::too_many_arguments)]
    fn flatten_mask(
        &mut self,
        character: CharacterId,
        frame: u64,
        rate: FrameRate,
        subframe: Time,
        instance: &Instance,
        parent_matrix: Matrix,
        parent_color: Option<ColorTransform>,
        ancestry: &mut Vec<CharacterId>,
    ) -> Result<Vec<Entry>, Error> {
        let age = self.placement_age(character, frame, instance)?;
        let elapsed = Time::from_frames(age, rate)?.checked_add(subframe)?;
        let mut bare = instance.clone();
        bare.clip_depth = None;
        self.flatten_placement(&bare, elapsed, parent_matrix, parent_color, ancestry)
    }

    /// Flattens one instance into the drawings it contributes.
    fn flatten_placement(
        &mut self,
        instance: &Instance,
        elapsed: Time,
        parent_matrix: Matrix,
        parent_color: Option<ColorTransform>,
        ancestry: &mut Vec<CharacterId>,
    ) -> Result<Vec<Entry>, Error> {
        let matrix = parent_matrix.multiply(instance.matrix);
        let inner = (!effects::is_neutral(&instance.color)).then_some(instance.color);
        let color = effects::compose(parent_color.as_ref(), inner.as_ref());

        if self.statics.is_static(instance.character)? {
            let symbol = self.static_symbol(instance.character, &instance.filters)?;
            return Ok(vec![Entry {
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
            let leaves =
                self.flatten_placement(&bare, elapsed, parent_matrix, parent_color, ancestry)?;
            let symbol = self.bake_visual_group(&leaves, &filters)?;
            return Ok(vec![Entry {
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

        let child_rate =
            selection::effective_rate(self.document, instance.character, self.overrides);
        let position = FramePosition::at(elapsed, child_rate)?;
        let frames = self.frame_list(instance.character)?;
        let index = position.wrap(frames.len())?;
        let instances = frames[index].clone();
        self.flatten_frame(
            instance.character,
            &instances,
            index as u64,
            child_rate,
            position.fraction,
            matrix,
            color,
            ancestry,
        )
    }

    /// Returns the symbol of a static character, with its filters baked in.
    fn static_symbol(
        &mut self,
        character: CharacterId,
        filters: &[Filter],
    ) -> Result<usize, Error> {
        let base = match self.static_symbols.get(&character) {
            Some(index) => *index,
            None => {
                let rendered = self
                    .statics
                    .body(character, &format!("static_{character}"))?;
                let index = self.symbols.register(
                    format!("character:{character}"),
                    rendered.body,
                    rendered.bounds,
                    rendered.clip,
                );
                self.static_symbols.insert(character, index);
                index
            }
        };
        if filters.is_empty() {
            return Ok(base);
        }

        let (body, bounds, clip) = {
            let symbol = &self.symbols.symbols[base];
            (symbol.body.clone(), symbol.bounds, symbol.clip.clone())
        };
        let (horizontal, vertical) = effects::filter_padding(filters);
        let signature = filter_signature(filters);
        let prefix = format!("filter_{}", hash(&signature));
        let shifted = format!(
            "<g transform=\"translate({} {})\">{body}</g>",
            crate::render::svg::number(horizontal),
            crate::render::svg::number(vertical),
        );
        let filtered = effects::filters_svg(&shifted, filters, &prefix)?;
        let clip = clip
            .into_iter()
            .map(|piece| ClipPiece {
                transform: Matrix::translation(horizontal, vertical).multiply(piece.transform),
                data: piece.data,
            })
            .collect();
        Ok(self.symbols.register(
            format!("filter:{}", hash(&signature)),
            filtered,
            bounds.expanded(horizontal, vertical),
            clip,
        ))
    }

    /// Composes one entry's markup, in the space of the group baking it.
    fn entry_markup(&self, entry: &Entry, prefix: &str) -> String {
        let symbol = &self.symbols.symbols[entry.symbol];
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
        entry
            .matrix
            .transform_rect(self.symbols.symbols[entry.symbol].bounds)
    }

    /// Bakes mask geometry and its targets into one clipped symbol.
    fn bake_mask_group(&mut self, masks: &[Entry], targets: &[Entry]) -> Result<usize, Error> {
        self.bake_group(masks, targets, &[], "mask")
    }

    /// Bakes a filtered group into one symbol.
    fn bake_visual_group(&mut self, entries: &[Entry], filters: &[Filter]) -> Result<usize, Error> {
        self.bake_group(&[], entries, filters, "group")
    }

    /// Returns a baked group's outlines, rebased into the group's own space.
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

    /// Bakes a backdrop and the source blended onto it into one symbol.
    fn bake_blend_group(
        &mut self,
        backdrop: &[Entry],
        source: &[Entry],
        mode: &str,
    ) -> Result<usize, Error> {
        let entries: Vec<Entry> = backdrop.iter().chain(source).cloned().collect();
        if entries.is_empty() {
            let signature = hash("blend:empty");
            return Ok(self.symbols.register(
                format!("blend:{signature}"),
                String::from("<g/>"),
                unit_rect(),
                Vec::new(),
            ));
        }
        let signature = format!(
            "blend|{mode}|{}|{}",
            entry_signature(backdrop),
            entry_signature(source)
        );
        let identifier = format!("blend_{}", hash(&signature));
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
            crate::render::svg::number(-bounds.x_min),
            crate::render::svg::number(-bounds.y_min),
        );
        let clip = self.rebased_clip(&entries, Matrix::translation(-bounds.x_min, -bounds.y_min));
        Ok(self
            .symbols
            .register(format!("blend:{identifier}"), body, bounds, clip))
    }

    /// Bakes one group: optional mask geometry, its targets, and optional
    /// filters over the result.
    fn bake_group(
        &mut self,
        masks: &[Entry],
        targets: &[Entry],
        filters: &[Filter],
        kind: &str,
    ) -> Result<usize, Error> {
        if targets.is_empty() {
            // A zero-size transparent symbol keeps every caller simple when a
            // mask span has nothing to show.
            let identifier = hash(&format!("{kind}:empty"));
            return Ok(self.symbols.register(
                format!("{kind}:{identifier}"),
                String::from("<g/>"),
                unit_rect(),
                Vec::new(),
            ));
        }
        let signature = format!(
            "{kind}|{}|{}|{}",
            entry_signature(masks),
            entry_signature(targets),
            filter_signature(filters),
        );
        let identifier = format!("{kind}_{}", hash(&signature));
        let bounds = group_bounds(targets, |entry| self.entry_bounds(entry));
        let target_markup: String = targets
            .iter()
            .enumerate()
            .map(|(index, entry)| self.entry_markup(entry, &format!("{identifier}_target{index}")))
            .collect();
        let content = if masks.is_empty() {
            target_markup
        } else {
            let clip_markup = clip_markup(
                &masks
                    .iter()
                    .flat_map(|entry| self.entry_clip(entry))
                    .collect::<Vec<ClipPiece>>(),
            );
            format!(
                "<defs><clipPath id=\"{identifier}_clip\" clipPathUnits=\"userSpaceOnUse\">{clip_markup}</clipPath></defs><g clip-path=\"url(#{identifier}_clip)\">{target_markup}</g>"
            )
        };
        let body = format!(
            "<g transform=\"translate({} {})\">{content}</g>",
            crate::render::svg::number(-bounds.x_min),
            crate::render::svg::number(-bounds.y_min),
        );
        let mut bounds = bounds;
        let mut body = body;
        let mut offset = Matrix::translation(-bounds.x_min, -bounds.y_min);
        if !filters.is_empty() {
            body = effects::filters_svg(&body, filters, &identifier)?;
            let (horizontal, vertical) = effects::filter_padding(filters);
            bounds = bounds.expanded(horizontal, vertical);
            body = format!(
                "<g transform=\"translate({} {})\">{body}</g>",
                crate::render::svg::number(horizontal),
                crate::render::svg::number(vertical),
            );
            offset = Matrix::translation(horizontal, vertical).multiply(offset);
        }
        let clip = self.rebased_clip(targets, offset);
        Ok(self
            .symbols
            .register(format!("{kind}:{identifier}"), body, bounds, clip))
    }

    /// Returns an entry's filled outlines, in the group's own space.
    fn entry_clip(&self, entry: &Entry) -> Vec<ClipPiece> {
        let symbol = &self.symbols.symbols[entry.symbol];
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
}

/// Renders a clip piece as an SVG element.
pub(crate) fn clip_piece_element(piece: &ClipPiece) -> String {
    format!(
        "<path transform=\"{}\" d=\"{}\"/>",
        transform_attribute(&piece.transform),
        piece.data
    )
}

/// Returns the outlines of a clip piece list as SVG elements.
pub(crate) fn clip_markup(pieces: &[ClipPiece]) -> String {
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

/// A short, stable identity for a signature.
///
/// A 64-bit FNV-1a hash is enough here: it only names generated SVG identities,
/// and the content itself is compared before two symbols are merged. It is
/// written out rather than taken from the standard library so a toolchain
/// upgrade cannot change the identities a delivery was recorded with.
fn hash(signature: &str) -> String {
    let mut value: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in signature.as_bytes() {
        value ^= u64::from(*byte);
        value = value.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{value:016x}")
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

/// Returns how many ticks an action is sampled at.
///
/// The count is `ceil(duration * sampling_rate)`, so a faster sampling clock
/// never loses an authored frame and a slower one never pads a pose.
fn sample_count(range: FrameRange, rate: FrameRate, sampling: FrameRate) -> Result<u32, Error> {
    let frames = u128::from(range.len());
    let numerator = frames
        .checked_mul(u128::from(rate.denominator))
        .and_then(|value| value.checked_mul(u128::from(sampling.numerator)))
        .ok_or_else(|| {
            Error::malformed(
                "the action duration is outside the range of exact arithmetic".to_string(),
                None,
            )
        })?;
    let denominator = u128::from(rate.numerator)
        .checked_mul(u128::from(sampling.denominator))
        .ok_or_else(|| {
            Error::malformed(
                "the action duration is outside the range of exact arithmetic".to_string(),
                None,
            )
        })?;
    if denominator == 0 {
        return Err(Error::malformed(
            "a zero frame rate has no samples".to_string(),
            None,
        ));
    }
    let count = numerator.div_ceil(denominator).max(1);
    u32::try_from(count).map_err(|_| {
        Error::malformed(
            format!("an action of {count} samples is too long to compile"),
            None,
        )
    })
}
