//! `02-shared`: merge assets that deliver the same bytes.
//!
//! The compiler addresses an asset by the digest of its own markup, so two equal
//! drawings are already one asset. What content addressing cannot see is a
//! *materialized* duplicate: two different documents that the rasterizer renders
//! to the same bytes, which the delivery would publish twice. This pass compares
//! what the baseline staged — the very bytes the delivery writes — and merges
//! what is equal into the first asset of the plan, repointing the nodes and the
//! readable definitions at the survivor.
//!
//! Merging is only sound when the two assets are also drawn identically. A
//! sprite takes its scale from the asset's raster scale and its position from the
//! asset's view rect, so two assets with equal bytes but a different scale or
//! view would move the artwork when one replaces the other. Those are refused
//! and counted as rejected candidates instead of being merged, because a size
//! pass never trades placement for a smaller delivery.

use std::collections::BTreeMap;

use super::OptimizeError;
use super::pipeline::{Change, Outcome, State, remap_definitions};
use crate::build::fingerprint::sha256_bytes;
use crate::compile::map::{MapAsset, MapAssetFormat};
use crate::wire;

/// Merges assets that deliver the same bytes at the same geometry.
pub(super) fn merge(state: &mut State<'_>) -> Result<Outcome, OptimizeError> {
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, asset) in state.plan.assets.iter().enumerate() {
        let bytes = state.staged_bytes(&state.path_of(asset))?;
        groups.entry(sha256_bytes(&bytes)).or_default().push(index);
    }
    let mut into: Vec<Option<usize>> = vec![None; state.plan.assets.len()];
    let mut merged: Vec<(String, String)> = Vec::new();
    let mut rejected = 0_u64;
    for group in groups.values() {
        let Some((canonical, duplicates)) = group.split_first() else {
            continue;
        };
        let geometry = geometry_of(&state.plan.assets[*canonical]);
        for index in duplicates {
            if geometry_of(&state.plan.assets[*index]) != geometry {
                rejected += 1;
                continue;
            }
            into[*index] = Some(*canonical);
            merged.push((
                state.path_of(&state.plan.assets[*index]),
                state.path_of(&state.plan.assets[*canonical]),
            ));
        }
    }
    if merged.is_empty() {
        return Ok(Outcome {
            changed_assets: 0,
            accepted: 0,
            rejected,
        });
    }
    let mapping: BTreeMap<String, Option<String>> = into
        .iter()
        .enumerate()
        .filter_map(|(index, canonical)| {
            let canonical = (*canonical)?;
            Some((
                state.plan.assets[index].key.clone(),
                Some(state.plan.assets[canonical].key.clone()),
            ))
        })
        .collect();
    for node in &mut state.plan.nodes {
        if let Some(asset) = node.asset
            && let Some(canonical) = into[asset]
        {
            node.asset = Some(canonical);
        }
    }
    remap_definitions(state.plan, &mapping);
    let mut assets = Vec::with_capacity(state.plan.assets.len());
    for (index, asset) in std::mem::take(&mut state.plan.assets)
        .into_iter()
        .enumerate()
    {
        if into[index].is_none() {
            assets.push(asset);
        }
    }
    state.plan.assets = assets;
    state.retain_plan_assets();
    let changed = merged.len() as u64;
    for (asset, survivor) in merged {
        state.changes.push(Change::Merged {
            asset,
            into: survivor,
        });
    }
    Ok(Outcome {
        changed_assets: changed,
        accepted: 0,
        rejected,
    })
}

/// The geometry a sprite derives from one asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Geometry {
    /// The asset's format, as a comparable number.
    format: u8,
    /// The asset's raster scale.
    scale: u64,
    /// The asset's view rect, as the delivery writes it.
    view: [u64; 4],
}

/// Returns the geometry a sprite derives from one asset.
fn geometry_of(asset: &MapAsset) -> Geometry {
    Geometry {
        format: match asset.format {
            MapAssetFormat::Svg => 0,
            MapAssetFormat::Png => 1,
            MapAssetFormat::Webp => 2,
        },
        scale: asset.raster_scale.to_bits(),
        view: [
            wire::round6(asset.bounds.x_min).to_bits(),
            wire::round6(asset.bounds.y_min).to_bits(),
            wire::round6(asset.bounds.width()).to_bits(),
            wire::round6(asset.bounds.height()).to_bits(),
        ],
    }
}
