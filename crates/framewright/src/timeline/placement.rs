//! Display-list resolution: what a timeline actually shows on each frame.
//!
//! A timeline is a stream of operations. Resolving it applies those operations
//! in authored order and records the instances that are present on each frame,
//! in depth order — the order drawings paint in.
//!
//! Identity matters as much as position here. An operation that changes a
//! property keeps the instance it addressed, so its clock keeps running, while
//! a replacement starts a fresh instance even when it names the character that
//! was already there. Every instance therefore carries an identity that is
//! unique within one evaluation and stable across the frames it survives.

use crate::core::color::ColorTransform;
use crate::core::geometry::Matrix;
use crate::core::ids::{CharacterId, Depth};
use crate::source::{
    BlendMode, DisplayRecord, Error, Filter, Placement, PlacementUpdate, Timeline,
};

/// One instance present on a resolved frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    /// Display-list depth the instance occupies.
    pub depth: Depth,
    /// Library character the instance draws.
    pub character: CharacterId,
    /// Transform from the parent coordinate space, composed by the flattener.
    pub matrix: Matrix,
    /// Color transform applied to the instance.
    pub color: ColorTransform,
    /// Authored instance name.
    pub name: Option<String>,
    /// Whether the instance renders. A hidden instance keeps its clock.
    pub visible: bool,
    /// Depth of the mask instance that clips this one, when it is masked.
    pub clip_depth: Option<Depth>,
    /// Blend mode the instance asks for.
    pub blend: BlendMode,
    /// Filters applied to the instance.
    pub filters: Vec<Filter>,
    /// Identity of this instance within the evaluation.
    pub instance: u64,
}

/// Resolves a timeline into the instances present on each of its frames.
pub fn evaluate(timeline: &Timeline, character: CharacterId) -> Result<Vec<Vec<Instance>>, Error> {
    let mut state = Evaluator::default();
    let mut frames = Vec::with_capacity(timeline.frames.len());
    for (index, frame) in timeline.frames.iter().enumerate() {
        let frame_index = crate::core::ids::FrameIndex::new(index as u32);
        for record in &frame.records {
            state.apply(record, character, frame_index)?;
        }
        frames.push(state.sorted());
    }
    Ok(frames)
}

/// The display list one evaluation is building.
#[derive(Default)]
struct Evaluator {
    instances: std::collections::BTreeMap<Depth, Instance>,
    next_identity: u64,
}

impl Evaluator {
    fn allocate(&mut self) -> u64 {
        self.next_identity += 1;
        self.next_identity
    }

    /// Returns the instances of the current frame in depth and paint order.
    fn sorted(&self) -> Vec<Instance> {
        self.instances.values().cloned().collect()
    }

    fn apply(
        &mut self,
        record: &DisplayRecord,
        character: CharacterId,
        frame: crate::core::ids::FrameIndex,
    ) -> Result<(), Error> {
        match record {
            DisplayRecord::Place(placement) => {
                let instance = self.fresh(placement);
                self.instances.insert(placement.depth, instance);
            }
            DisplayRecord::Update(update) => self.update(update, character, frame)?,
            DisplayRecord::Remove { depth } => {
                self.instances.remove(depth);
            }
        }
        Ok(())
    }

    /// Creates the instance a placement describes.
    fn fresh(&mut self, placement: &Placement) -> Instance {
        Instance {
            depth: placement.depth,
            character: placement.character,
            matrix: placement.matrix,
            color: placement.color,
            name: placement.name.clone(),
            visible: placement.visible,
            clip_depth: placement.clip_depth.filter(|depth| depth.get() != 0),
            blend: placement.blend,
            filters: placement.filters.clone(),
            instance: self.allocate(),
        }
    }

    /// Applies a property update, which either keeps the addressed instance or
    /// replaces it with a new one.
    fn update(
        &mut self,
        update: &PlacementUpdate,
        character: CharacterId,
        frame: crate::core::ids::FrameIndex,
    ) -> Result<(), Error> {
        let mut instance = match self.instances.get(&update.depth) {
            Some(instance) => instance.clone(),
            None => {
                let Some(new_character) = update.character else {
                    return Err(Error::malformed(
                        format!(
                            "a placement moves depth {}, which holds nothing",
                            update.depth
                        ),
                        None,
                    )
                    .at(character, frame));
                };
                // A replacement with nothing to replace still starts an
                // instance, with the properties the record carries.
                Instance {
                    depth: update.depth,
                    character: new_character,
                    matrix: update.matrix.unwrap_or(Matrix::IDENTITY),
                    color: update.color.unwrap_or(ColorTransform::IDENTITY),
                    name: update.name.clone().filter(|name| !name.is_empty()),
                    visible: update.visible.unwrap_or(true),
                    clip_depth: update.clip_depth.filter(|depth| depth.get() != 0),
                    blend: update.blend.unwrap_or(BlendMode::Normal),
                    filters: update.filters.clone().unwrap_or_default(),
                    instance: self.allocate(),
                }
            }
        };
        if let Some(new_character) = update.character {
            instance.character = new_character;
            instance.instance = self.allocate();
        }
        if let Some(matrix) = update.matrix {
            instance.matrix = matrix;
        }
        if let Some(color) = update.color {
            instance.color = color;
        }
        if let Some(visible) = update.visible {
            instance.visible = visible;
        }
        if let Some(clip_depth) = update.clip_depth {
            instance.clip_depth = (clip_depth.get() != 0).then_some(clip_depth);
        }
        if let Some(blend) = update.blend {
            instance.blend = blend;
        }
        if let Some(filters) = &update.filters {
            instance.filters = filters.clone();
        }
        if let Some(name) = &update.name {
            instance.name = (!name.is_empty()).then(|| name.clone());
        }
        self.instances.insert(update.depth, instance);
        Ok(())
    }
}
