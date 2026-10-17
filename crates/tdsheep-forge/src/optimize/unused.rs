//! `01-unused-prune`: remove the assets no node draws.
//!
//! The compiler registers an asset where a drawing needs one, but the flattened
//! symbol table it walks can hold entries no emitted frame ever reaches, so a
//! plan can carry artwork the scene never draws. The pass removes exactly those
//! assets, renumbers the references the nodes and the readable definitions hold,
//! and records what it removed together with the bytes and the texture size the
//! baseline measurement attributed to them.
//!
//! A definition that named a removed asset stops naming one: the readable
//! manifest describes the source structure, and a shape whose artwork is not
//! delivered has no asset to point at. The definition itself is kept, because a
//! reader still has to see that the source holds a shape there.

use super::OptimizeError;
use super::pipeline::{Change, Outcome, State};
use crate::compile::map::PlanDefinition;

/// Removes every asset no node draws.
pub(super) fn prune(state: &mut State<'_>) -> Result<Outcome, OptimizeError> {
    let mut drawn = vec![false; state.plan.assets.len()];
    for node in &state.plan.nodes {
        if let Some(asset) = node.asset
            && asset < drawn.len()
        {
            drawn[asset] = true;
        }
    }
    if !drawn.iter().any(|live| !live) {
        return Ok(Outcome::default());
    }
    let removed: Vec<String> = state
        .plan
        .assets
        .iter()
        .enumerate()
        .filter(|(index, _)| !drawn[*index])
        .map(|(_, asset)| state.path_of(asset))
        .collect();
    let mut mapping: Vec<Option<usize>> = vec![None; drawn.len()];
    let mut next = 0;
    for (index, live) in drawn.iter().enumerate() {
        if *live {
            mapping[index] = Some(next);
            next += 1;
        }
    }
    for node in &mut state.plan.nodes {
        if let Some(asset) = node.asset {
            node.asset = mapping[asset];
        }
    }
    let mut keys: Vec<String> = Vec::with_capacity(next);
    let mut assets = Vec::with_capacity(next);
    for (index, asset) in std::mem::take(&mut state.plan.assets)
        .into_iter()
        .enumerate()
    {
        if drawn[index] {
            keys.push(asset.key.clone());
            assets.push(asset);
        }
    }
    state.plan.assets = assets;
    for definition in state.plan.definitions.values_mut() {
        if let PlanDefinition::Shape { asset } = definition
            && let Some(key) = asset
            && !keys.contains(key)
        {
            *asset = None;
        }
    }
    state.retain_plan_assets();
    for asset in &removed {
        state.changes.push(Change::Pruned {
            asset: asset.clone(),
        });
    }
    Ok(Outcome {
        changed_assets: removed.len() as u64,
        accepted: 0,
        rejected: 0,
    })
}
