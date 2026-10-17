//! Direction and action selection over a decoded document.
//!
//! An exported animated symbol is wrapped: a single-frame container holds one
//! four-direction selector sprite, and each labeled frame of that selector
//! holds the animated clip for one direction. Inside a directional clip the
//! frame labels split the timeline into one action per label — walk and death in
//! the recorded sources — and each action is exposed as its own timeline.

use std::collections::BTreeMap;

use super::{FrameRange, placement};
use crate::core::geometry::{FrameRate, Matrix};
use crate::core::ids::{CharacterId, FrameIndex};
use crate::source::{Document, Error};

/// The four labels a direction selector sprite carries.
pub const DIRECTION_LABELS: [&str; 4] = ["d", "l", "u", "r"];

/// One labeled action span of a directional timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRange {
    /// Action name the label denotes (`walk`, `die`, or the label itself).
    pub action: String,
    /// Authored label the range came from.
    pub source_label: String,
    /// The frames the action holds.
    pub range: FrameRange,
}

/// Returns the user-facing name of a direction label.
pub fn named_direction(label: &str) -> String {
    match label.to_lowercase().as_str() {
        "d" => "down".to_string(),
        "l" => "left".to_string(),
        "u" => "up".to_string(),
        "r" => "right".to_string(),
        other => other.to_string(),
    }
}

/// Returns the user-facing name of an action label.
pub fn named_action(label: &str) -> String {
    match label.to_lowercase().as_str() {
        "move" | "walk" => "walk".to_string(),
        "dead" | "death" | "die" => "die".to_string(),
        other => other.to_string(),
    }
}

/// Returns the frame rate a character runs at, honoring an override.
pub fn effective_rate(
    document: &Document,
    character: CharacterId,
    overrides: &BTreeMap<CharacterId, FrameRate>,
) -> FrameRate {
    overrides
        .get(&character)
        .copied()
        .unwrap_or(document.header.frame_rate)
}

/// Returns the rate a resource's poses are sampled at.
///
/// Sampling has to cover every clock the resource was authored with, so the
/// fastest one decides; a slower parent would otherwise fold two authored poses
/// into one step.
pub fn sampling_rate(
    document: &Document,
    overrides: &BTreeMap<CharacterId, FrameRate>,
) -> FrameRate {
    let mut rate = document.header.frame_rate;
    for character in document.timelines.keys() {
        rate = rate.max(effective_rate(document, *character, overrides));
    }
    rate
}

/// Walks from an export to the single four-direction selector below it.
///
/// Returns the selector's character and the matrix that places it, composed
/// from the single-frame containers the walk descended through.
pub fn find_selector(
    document: &Document,
    root: CharacterId,
) -> Result<(CharacterId, Matrix), Error> {
    let mut candidates = Vec::new();
    let mut ancestry = Vec::new();
    visit(
        document,
        root,
        Matrix::IDENTITY,
        &mut ancestry,
        &mut candidates,
    )?;
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        count => Err(Error::unsupported(
            format!("an export without exactly one four-direction selector (found {count})"),
            Some(root),
            None,
        )),
    }
}

/// Returns the animated clip one direction label selects, and its placement.
pub fn direction_sprite(
    document: &Document,
    selector: CharacterId,
    label: &str,
) -> Result<(CharacterId, Matrix), Error> {
    let timeline = document.timeline(selector).ok_or_else(|| {
        Error::unsupported(
            format!("a selector sprite (character {selector} is not a timeline)"),
            Some(selector),
            None,
        )
    })?;
    let frame_index = timeline
        .labels
        .iter()
        .find(|(name, _)| name.to_lowercase() == label.to_lowercase())
        .map(|(_, index)| *index)
        .ok_or_else(|| {
            Error::unsupported(
                format!("a selector without a {label:?} frame label"),
                Some(selector),
                None,
            )
        })?;
    let frames = placement::evaluate(timeline, selector)?;
    let frame = frames
        .get(frame_index.get() as usize)
        .ok_or_else(|| {
            Error::unsupported(
                format!("a selector labeling frame {frame_index}, past its timeline"),
                Some(selector),
                Some(frame_index),
            )
        })?
        .clone();
    let mut animated: Vec<_> = frame
        .into_iter()
        .filter(|instance| {
            document
                .timeline(instance.character)
                .is_some_and(|timeline| timeline.frames.len() > 1)
        })
        .collect();
    if animated.len() != 1 {
        return Err(Error::unsupported(
            format!(
                "a direction without exactly one animated child (direction {label:?} holds {})",
                animated.len()
            ),
            Some(selector),
            Some(frame_index),
        ));
    }
    let instance = animated.remove(0);
    Ok((instance.character, instance.matrix))
}

/// Returns the actions a directional timeline declares, in frame order.
pub fn action_ranges(document: &Document, sprite: CharacterId) -> Result<Vec<ActionRange>, Error> {
    let timeline = document.timeline(sprite).ok_or_else(|| {
        Error::unsupported(
            format!("a directional timeline (character {sprite} is not a timeline)"),
            Some(sprite),
            None,
        )
    })?;
    if timeline.labels.is_empty() {
        return Err(Error::unsupported(
            "a directional sprite without action labels",
            Some(sprite),
            None,
        ));
    }
    let mut labels: Vec<(String, FrameIndex)> = timeline.labels.clone();
    labels.sort_by_key(|(_, index)| *index);
    let mut ranges = Vec::with_capacity(labels.len());
    for (position, (label, start)) in labels.iter().enumerate() {
        let end = labels
            .get(position + 1)
            .map(|(_, next)| *next)
            .unwrap_or(FrameIndex::new(timeline.frames.len() as u32));
        if end.get() <= start.get() {
            continue;
        }
        ranges.push(ActionRange {
            action: named_action(label),
            source_label: label.clone(),
            range: FrameRange { start: *start, end },
        });
    }
    Ok(ranges)
}

/// Whether a character is a four-direction selector sprite.
fn is_selector(document: &Document, character: CharacterId) -> bool {
    let Some(timeline) = document.timeline(character) else {
        return false;
    };
    DIRECTION_LABELS.iter().all(|direction| {
        timeline
            .labels
            .iter()
            .any(|(label, _)| label.to_lowercase() == *direction)
    })
}

/// Descends one container looking for a selector.
fn visit(
    document: &Document,
    character: CharacterId,
    matrix: Matrix,
    ancestry: &mut Vec<CharacterId>,
    candidates: &mut Vec<(CharacterId, Matrix)>,
) -> Result<(), Error> {
    if ancestry.contains(&character) {
        return Err(Error::unsupported(
            "a recursive sprite hierarchy",
            Some(character),
            None,
        ));
    }
    if is_selector(document, character) {
        candidates.push((character, matrix));
        return Ok(());
    }
    let Some(timeline) = document.timeline(character) else {
        return Ok(());
    };
    let frames = placement::evaluate(timeline, character)?;
    if frames.len() != 1 {
        return Ok(());
    }
    ancestry.push(character);
    for instance in &frames[0] {
        visit(
            document,
            instance.character,
            matrix.multiply(instance.matrix),
            ancestry,
            candidates,
        )?;
    }
    ancestry.pop();
    Ok(())
}
