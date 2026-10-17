//! The deterministic atlas packer: one compact page, with a shelf fallback.
//!
//! Candidate widths are tried in ascending order with both packing orders, and
//! the winner is the smallest page whose aspect ratio stays within
//! [`MAX_PREFERRED_ASPECT_RATIO`]; a page that only fits as a strip still wins
//! when nothing better exists. An unusually large library that no single
//! candidate width can hold falls back to the multi-page shelf packer, which
//! splits pages at the physical limit instead of shrinking them.

use super::{
    AtlasAsset, AtlasPage, LOGICAL_ALIGNMENT, LOGICAL_PAGE_LIMIT, MAX_PREFERRED_ASPECT_RATIO,
    PADDING, PackError, PlacedAsset,
};

/// Packs every distinct symbol into as few pages as the physical limit allows.
///
/// The chosen page, x and y are written back onto each asset, so a caller can
/// read a symbol's region from the asset it came from; the returned pages keep
/// the paint order the page body concatenates in.
pub fn pack_assets(assets: &mut [AtlasAsset]) -> Result<Vec<AtlasPage>, PackError> {
    for asset in assets.iter() {
        if asset.width + PADDING * 2 > LOGICAL_PAGE_LIMIT
            || asset.height + PADDING * 2 > LOGICAL_PAGE_LIMIT
        {
            return Err(too_large(asset));
        }
    }
    if assets.is_empty() {
        return Ok(Vec::new());
    }

    let minimum_width = assets
        .iter()
        .map(|asset| asset.width + PADDING * 2)
        .max()
        .unwrap_or(64)
        .max(64);
    let mut widths: Vec<u32> = Vec::new();
    let mut width = align_up(minimum_width, 8);
    while width <= LOGICAL_PAGE_LIMIT {
        widths.push(width);
        width += 8;
    }
    widths.extend([64, 128, 256, 512, 1024]);
    widths.retain(|value| (minimum_width..=LOGICAL_PAGE_LIMIT).contains(value));
    widths.sort_unstable();
    widths.dedup();

    let mut best: Option<(Score, Layout)> = None;
    let mut fallback: Option<(Score, Layout)> = None;
    for width in widths {
        for area_order in [false, true] {
            let Some(layout) = skyline_layout(assets, width, area_order) else {
                continue;
            };
            let score = Score::new(&layout, area_order);
            let candidate = (score, layout);
            let fits = score.aspect <= f64::from(MAX_PREFERRED_ASPECT_RATIO);
            let better_fallback = fallback.as_ref().is_none_or(|current| score < current.0);
            let better_best = fits && best.as_ref().is_none_or(|current| score < current.0);
            match (better_best, better_fallback) {
                (true, true) => {
                    best = Some(candidate.clone());
                    fallback = Some(candidate);
                }
                (true, false) => best = Some(candidate),
                (false, true) => fallback = Some(candidate),
                (false, false) => {}
            }
        }
    }

    let Some((_, layout)) = best.or(fallback) else {
        // No candidate width held the library, so split it across pages.
        return pack_assets_shelf(assets);
    };
    let page = AtlasPage {
        index: 0,
        width: layout.width,
        height: layout.height,
        placements: layout.placements,
    };
    place(assets, &page);
    Ok(vec![page])
}

/// Writes one page's placements back onto the assets it holds.
fn place(assets: &mut [AtlasAsset], page: &AtlasPage) {
    for placement in &page.placements {
        let asset = &mut assets[placement.asset];
        asset.page = page.index;
        asset.x = placement.x;
        asset.y = placement.y;
    }
}

/// One packed page before it is indexed.
#[derive(Clone)]
struct Layout {
    width: u32,
    height: u32,
    placements: Vec<PlacedAsset>,
}

/// How competitive one packed candidate is; lower is better.
#[derive(Clone, Copy, PartialEq)]
struct Score {
    area: u32,
    aspect: f64,
    width: u32,
    height: u32,
    area_order: u8,
}

impl Score {
    fn new(layout: &Layout, area_order: bool) -> Self {
        let width = f64::from(layout.width);
        let height = f64::from(layout.height);
        Self {
            area: layout.width * layout.height,
            aspect: (width / height).max(height / width),
            width: layout.width,
            height: layout.height,
            area_order: u8::from(area_order),
        }
    }
}

impl PartialOrd for Score {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Eq for Score {}

impl Ord for Score {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.area
            .cmp(&other.area)
            .then(self.aspect.total_cmp(&other.aspect))
            .then(self.width.cmp(&other.width))
            .then(self.height.cmp(&other.height))
            .then(self.area_order.cmp(&other.area_order))
    }
}

/// Packs one non-power-of-two page with a deterministic bottom-left skyline.
///
/// Each box reserves its leading padding for the symbol and its trailing edge
/// for the next one; the tight final size carries an extra trailing margin and
/// is aligned up, so a region never touches the page edge.
fn skyline_layout(assets: &[AtlasAsset], atlas_width: u32, area_order: bool) -> Option<Layout> {
    let usable_width = atlas_width.checked_sub(PADDING)?;
    let mut skyline: Vec<[u32; 3]> = vec![[0, usable_width, 0]];
    let mut order: Vec<usize> = (0..assets.len()).collect();
    order.sort_by(|left, right| compare(assets, *left, *right, area_order));

    let mut placements: Vec<PlacedAsset> = Vec::with_capacity(order.len());
    let mut used_width = 0;
    let mut used_height = 0;

    for index in order {
        let asset = &assets[index];
        let width = asset.width + PADDING;
        let height = asset.height + PADDING;
        let mut best: Option<((u32, u32, u32), u32, u32)> = None;
        for (start, segment) in skyline.iter().enumerate() {
            let x = segment[0];
            if x + width > usable_width {
                continue;
            }
            let end = x + width;
            let mut y = 0u32;
            let mut cursor = x;
            let mut cursor_segment = start;
            while cursor < end && cursor_segment < skyline.len() {
                let [segment_x, segment_width, segment_height] = skyline[cursor_segment];
                let covered = end.min(segment_x + segment_width);
                if covered <= cursor {
                    break;
                }
                y = y.max(segment_height);
                cursor = covered;
                cursor_segment += 1;
            }
            if cursor < end || y + height > LOGICAL_PAGE_LIMIT - PADDING {
                continue;
            }
            let score = (y + height, y, x);
            if best.as_ref().is_none_or(|current| score < current.0) {
                best = Some((score, x, y));
            }
        }
        let (_, x, y) = best?;
        let end = x + width;

        let mut updated: Vec<[u32; 3]> = Vec::with_capacity(skyline.len() + 1);
        for [segment_x, segment_width, segment_height] in &skyline {
            let segment_end = segment_x + segment_width;
            if segment_end <= x || *segment_x >= end {
                updated.push([*segment_x, *segment_width, *segment_height]);
                continue;
            }
            if *segment_x < x {
                updated.push([*segment_x, x - *segment_x, *segment_height]);
            }
            if segment_end > end {
                updated.push([end, segment_end - end, *segment_height]);
            }
        }
        updated.push([x, width, y + height]);
        updated.sort_unstable();
        let mut merged: Vec<[u32; 3]> = Vec::with_capacity(updated.len());
        for node in updated {
            match merged.last_mut() {
                Some(last) if last[0] + last[1] == node[0] && last[2] == node[2] => {
                    last[1] += node[1]
                }
                _ => merged.push(node),
            }
        }
        skyline = merged;

        placements.push(PlacedAsset {
            asset: index,
            x: x + PADDING,
            y: y + PADDING,
        });
        used_width = used_width.max(end);
        used_height = used_height.max(y + height);
    }

    Some(Layout {
        width: 64.max(align_up(used_width + PADDING, LOGICAL_ALIGNMENT)),
        height: 64.max(align_up(used_height + PADDING, LOGICAL_ALIGNMENT)),
        placements,
    })
}

/// Orders two assets the way one packing pass expects.
fn compare(
    assets: &[AtlasAsset],
    left: usize,
    right: usize,
    area_order: bool,
) -> std::cmp::Ordering {
    let (first, second) = (&assets[left], &assets[right]);
    if area_order {
        return (second.width * second.height)
            .cmp(&(first.width * first.height))
            .then(
                second
                    .width
                    .max(second.height)
                    .cmp(&first.width.max(first.height)),
            )
            .then(first.digest.cmp(&second.digest));
    }
    second
        .height
        .cmp(&first.height)
        .then(second.width.cmp(&first.width))
        .then(first.digest.cmp(&second.digest))
}

/// Deterministic multi-page fallback for a library no single page can hold.
pub fn pack_assets_shelf(assets: &mut [AtlasAsset]) -> Result<Vec<AtlasPage>, PackError> {
    let mut order: Vec<usize> = (0..assets.len()).collect();
    order.sort_by(|left, right| compare(assets, *left, *right, false));
    for index in &order {
        let asset = &assets[*index];
        if asset.width + PADDING * 2 > LOGICAL_PAGE_LIMIT
            || asset.height + PADDING * 2 > LOGICAL_PAGE_LIMIT
        {
            return Err(too_large(asset));
        }
    }
    if order.is_empty() {
        return Ok(Vec::new());
    }

    let row_width = preferred_row_width(&order, assets);
    let mut pages: Vec<AtlasPage> = Vec::new();
    let mut placements: Vec<PlacedAsset> = Vec::new();
    let mut x = PADDING;
    let mut y = PADDING;
    let mut row_height = 0;
    let mut max_x = 0;
    let mut max_y = 0;
    for index in &order {
        let asset = &assets[*index];
        if x + asset.width + PADDING > row_width {
            x = PADDING;
            y += row_height + PADDING;
            row_height = 0;
        }
        if y + asset.height + PADDING > LOGICAL_PAGE_LIMIT {
            finish_page(&mut pages, &mut placements, max_x, max_y);
            x = PADDING;
            y = PADDING;
            row_height = 0;
            max_x = 0;
            max_y = 0;
        }
        let placed = PlacedAsset {
            asset: *index,
            x,
            y,
        };
        x += asset.width + PADDING;
        row_height = row_height.max(asset.height);
        max_x = max_x.max(placed.x + asset.width);
        max_y = max_y.max(placed.y + asset.height);
        placements.push(placed);
    }
    finish_page(&mut pages, &mut placements, max_x, max_y);
    for page in &pages {
        place(assets, page);
    }
    Ok(pages)
}

/// Emits the page the current shelf pass built, when it holds anything.
fn finish_page(
    pages: &mut Vec<AtlasPage>,
    placements: &mut Vec<PlacedAsset>,
    max_x: u32,
    max_y: u32,
) {
    if placements.is_empty() {
        return;
    }
    pages.push(AtlasPage {
        index: pages.len(),
        width: next_power_of_two(64.max(max_x + PADDING)),
        height: next_power_of_two(64.max(max_y + PADDING)),
        placements: std::mem::take(placements),
    });
}

/// Chooses a compact shelf width before packing a symbol library.
///
/// Static symbols are already cropped to their local visual bounds and their
/// Flash registration point is stored separately, so the row width is estimated
/// from the padded symbol area instead of always reserving a full page width: a
/// small library becomes a square-ish page rather than a very wide strip.
fn preferred_row_width(order: &[usize], assets: &[AtlasAsset]) -> u32 {
    let padded_area: u64 = order
        .iter()
        .map(|index| {
            let asset = &assets[*index];
            u64::from(asset.width + PADDING) * u64::from(asset.height + PADDING)
        })
        .sum();
    let widest = order
        .iter()
        .map(|index| assets[*index].width + PADDING * 2)
        .max()
        .unwrap_or(0);
    let tallest = order
        .iter()
        .map(|index| assets[*index].height + PADDING * 2)
        .max()
        .unwrap_or(0);
    let square_estimate = (padded_area as f64).sqrt().ceil() as u32;
    let aspect_floor = tallest.div_ceil(MAX_PREFERRED_ASPECT_RATIO);
    LOGICAL_PAGE_LIMIT.min(next_power_of_two(
        64.max(widest).max(aspect_floor).max(square_estimate),
    ))
}

/// Returns the smallest power of two that is at least `value`.
fn next_power_of_two(value: u32) -> u32 {
    let mut result = 1u32;
    while result < value {
        result = result.saturating_mul(2);
    }
    result
}

/// Rounds a value up to the next multiple of an alignment.
fn align_up(value: u32, alignment: u32) -> u32 {
    value.div_ceil(alignment) * alignment
}

/// Builds the failure for a symbol no page can hold.
fn too_large(asset: &AtlasAsset) -> PackError {
    PackError::TooLarge {
        key: asset.key.clone(),
        digest: asset.digest.chars().take(12).collect(),
    }
}
