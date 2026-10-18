//! The animation consumer of the generic composition.
//!
//! [`super::compose`] resolves a document into static symbols and posed
//! drawings the same way for every consumer. What is left here is what an
//! animated export needs on top of that, and nothing else:
//!
//! - the direction labels a selector carries and the action spans a
//!   directional clip declares, which turn one composition into the export's
//!   named directions and actions;
//! - the sampling clock: a resource is sampled at its fastest clock, and every
//!   authored tick of every action is evaluated once, so a runtime places
//!   authored poses instead of interpreting MovieClips;
//! - the identity scheme animated symbols are compiled under, which is the
//!   policy the composer composes with.
//!
//! The scheme keys a symbol by the character it preserves or by the signature
//! of the bake it resolves, and names the elements a bake generates after an
//! FNV-1a hash of the same signature. The hash is written out rather than taken
//! from the standard library so a toolchain upgrade cannot change the
//! identities a delivery was recorded with. A pose's drawings are addressed by
//! symbol index, so the export does not pay for naming the road each drawing
//! was reached through.

use std::collections::{BTreeMap, HashMap};

use super::clock::FramePosition;
use super::compose::{Bake, BakeSource, Composer, Policy};
use super::selection::{self, DIRECTION_LABELS};
use super::{Action, Animation, Direction, Export, FrameRange, PlacedSymbol, RootTransform, Step};
use crate::core::geometry::{FrameRate, Rect};
use crate::core::ids::{CharacterId, FrameIndex};
use crate::source::{Document, Error};

/// Compiles the export of a document into an animation resource.
pub fn compile(document: &Document, export: &Export) -> Result<Animation, Error> {
    let (selector, selector_matrix) = selection::find_selector(document, export.root)?;
    let sampling = selection::sampling_rate(document, &export.sprite_fps);
    let mut composer = Composer::new(
        document,
        AnimationPolicy {
            overrides: &export.sprite_fps,
        },
    );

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
                let built = build_actions(document, &mut composer, clip, sampling)?;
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
                    let symbol_bounds = composer
                        .symbol(placement.symbol)
                        .expect("a placement names a registered symbol")
                        .bounds;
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
        symbols: composer.symbols().to_vec(),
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

/// Compiles every action of one directional clip.
fn build_actions(
    document: &Document,
    composer: &mut Composer<'_, AnimationPolicy<'_>>,
    clip: CharacterId,
    sampling: FrameRate,
) -> Result<Vec<Action>, Error> {
    let rate = composer.rate(clip);
    let mut actions = Vec::new();
    for declared in selection::action_ranges(document, clip)? {
        let range = declared.range;
        let looping = declared.action == "walk";
        // A walk that ends in Animate's generated control frame has no pose
        // of its own there: the frame only loops the clip, so it is not
        // presented. The authored span is kept either way, because it is
        // what the source declares.
        let omitted = looping
            && crate::script::terminal_walk_control(
                document,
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
            steps.push(sample_pose(
                composer,
                clip,
                presentable,
                sample,
                rate,
                sampling,
            )?);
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
fn sample_pose(
    composer: &mut Composer<'_, AnimationPolicy<'_>>,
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
    let entries = composer.flatten_frame(clip, position.frame, rate, position.fraction)?;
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

/// The clock and identity scheme an animated export compiles under.
///
/// The clock honors the export's rate overrides, because a resource may declare
/// a clip's rate when the source's header disagrees with the authored timing.
/// The identity scheme is the recorded one: a character symbol keeps its
/// character, a filtered symbol keeps its filter chain, and a bake keeps the
/// signature of what it was made from. A pose addresses drawings by symbol
/// index, so no road is built for them.
struct AnimationPolicy<'a> {
    /// Frame rates that override a directional clip's authored rate.
    overrides: &'a BTreeMap<CharacterId, FrameRate>,
}

impl Policy for AnimationPolicy<'_> {
    fn rate(&self, document: &Document, character: CharacterId) -> FrameRate {
        selection::effective_rate(document, character, self.overrides)
    }

    fn identifier(&self, source: &BakeSource<'_>) -> String {
        match source.kind {
            // A character's own body names itself after the character.
            Bake::Character => format!("static_{}", character_of(source)),
            kind => format!("{}_{}", kind.name(), hash(source.signature)),
        }
    }

    fn key(&self, source: &BakeSource<'_>, _body: &str, _bounds: Rect) -> String {
        match source.kind {
            // A character symbol keeps the identity the source authored.
            Bake::Character => format!("character:{}", character_of(source)),
            // A filtered character is keyed by its filter chain, so two equal
            // chains are one symbol whichever character they filter.
            Bake::Filter => format!("filter:{}", hash(source.signature)),
            // A bake's key names its kind twice; a bake with nothing to show
            // keeps the empty-bake identity instead of one derived from an
            // entry list that is empty either way.
            kind if source.targets.is_empty() => {
                format!(
                    "{}:{}",
                    kind.name(),
                    hash(&format!("{}:empty", kind.name()))
                )
            }
            kind => format!("{}:{}_{}", kind.name(), kind.name(), hash(source.signature)),
        }
    }

    fn names_entries(&self) -> bool {
        false
    }
}

/// Returns the character a character symbol preserves.
fn character_of(source: &BakeSource<'_>) -> CharacterId {
    source
        .character
        .expect("a character symbol preserves its character")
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
