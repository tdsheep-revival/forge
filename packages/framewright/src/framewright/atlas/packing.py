"""Deterministic atlas packing for shared static symbols."""

import math
from collections.abc import Iterable

from ..core.errors import ConversionError
from .models import AtlasAsset, AtlasPage

ATLAS_RASTER_SCALE = 2
MAX_ATLAS_TEXTURE_SIZE = 2048
MAX_ATLAS_SIZE = MAX_ATLAS_TEXTURE_SIZE // ATLAS_RASTER_SCALE
ATLAS_PADDING = 3
MAX_PREFERRED_ATLAS_ASPECT_RATIO = 4
ATLAS_PHYSICAL_BLOCK_ALIGNMENT = 4
ATLAS_LOGICAL_ALIGNMENT = max(1, math.ceil(ATLAS_PHYSICAL_BLOCK_ALIGNMENT / ATLAS_RASTER_SCALE))

def next_power_of_two(value: int) -> int:
    result = 1
    while result < value:
        result *= 2
    return result


def preferred_atlas_row_width(assets: list[AtlasAsset]) -> int:
    """Choose a compact shelf width before packing a symbol library.

    Static symbols are already cropped to their local visual bounds; their
    original Flash registration point is stored separately in ``origin``.  In
    particular, a flying character placed around y=55 must not reserve a 55px
    transparent band in the atlas.  The old packer nevertheless always used a
    1024px logical row, which made many small libraries into very wide strips.

    Estimate a square-ish page from padded symbol area, respecting the widest
    asset and keeping a lone tall asset within a reasonable aspect ratio.
    Pages still split at the physical texture-size limit below.
    """
    padded_area = sum(
        (asset.width + ATLAS_PADDING) * (asset.height + ATLAS_PADDING)
        for asset in assets
    )
    widest = max(asset.width + ATLAS_PADDING * 2 for asset in assets)
    tallest = max(asset.height + ATLAS_PADDING * 2 for asset in assets)
    square_estimate = math.ceil(math.sqrt(padded_area))
    aspect_floor = math.ceil(tallest / MAX_PREFERRED_ATLAS_ASPECT_RATIO)
    return min(
        MAX_ATLAS_SIZE,
        next_power_of_two(max(64, widest, aspect_floor, square_estimate)),
    )


def pack_assets_shelf(assets: Iterable[AtlasAsset]) -> list[AtlasPage]:
    """Deterministic multi-page fallback for an unusually large library."""
    ordered = sorted(assets, key=lambda item: (-item.height, -item.width, item.digest))
    for asset in ordered:
        if asset.width + ATLAS_PADDING * 2 > MAX_ATLAS_SIZE or asset.height + ATLAS_PADDING * 2 > MAX_ATLAS_SIZE:
            raise ConversionError(
                f"Static symbol {asset.digest[:12]} exceeds the {MAX_ATLAS_TEXTURE_SIZE}px physical atlas-page limit."
            )
    if not ordered:
        return []
    row_width = preferred_atlas_row_width(ordered)
    pages: list[tuple[int, int, list[AtlasAsset]]] = []
    current: list[AtlasAsset] = []
    x = ATLAS_PADDING
    y = ATLAS_PADDING
    row_height = 0
    max_x = 0
    max_y = 0

    def finish_page() -> None:
        nonlocal current, max_x, max_y
        if not current:
            return
        pages.append(
            AtlasPage(
                len(pages),
                next_power_of_two(max(64, max_x + ATLAS_PADDING)),
                next_power_of_two(max(64, max_y + ATLAS_PADDING)),
                tuple(current),
            )
        )
        current = []
        max_x = 0
        max_y = 0

    for asset in ordered:
        if x + asset.width + ATLAS_PADDING > row_width:
            x = ATLAS_PADDING
            y += row_height + ATLAS_PADDING
            row_height = 0
        if y + asset.height + ATLAS_PADDING > MAX_ATLAS_SIZE:
            finish_page()
            x = ATLAS_PADDING
            y = ATLAS_PADDING
            row_height = 0
        asset.page = len(pages)
        asset.x = x
        asset.y = y
        current.append(asset)
        x += asset.width + ATLAS_PADDING
        row_height = max(row_height, asset.height)
        max_x = max(max_x, asset.x + asset.width)
        max_y = max(max_y, asset.y + asset.height)
    finish_page()
    return pages


def skyline_layout(
    assets: list[AtlasAsset], atlas_width: int, area_order: bool
) -> tuple[int, int, list[tuple[AtlasAsset, int, int]]] | None:
    """Pack one NPOT page with a deterministic bottom-left skyline.

    Each padded box reserves its leading padding for the symbol and its
    trailing edge for the next symbol. An additional trailing page margin is
    included when the tight final dimensions are calculated.
    """
    usable_width = atlas_width - ATLAS_PADDING
    skyline = [[0, usable_width, 0]]  # x, width, height
    if area_order:
        ordered = sorted(
            assets,
            key=lambda asset: (
                -(asset.width * asset.height),
                -max(asset.width, asset.height),
                asset.digest,
            ),
        )
    else:
        ordered = sorted(assets, key=lambda asset: (-asset.height, -asset.width, asset.digest))
    placements: list[tuple[AtlasAsset, int, int]] = []
    used_width = 0
    used_height = 0

    for asset in ordered:
        width = asset.width + ATLAS_PADDING
        height = asset.height + ATLAS_PADDING
        best: tuple[tuple[int, int, int], int, int] | None = None
        for start_index, (x, _segment_width, _segment_height) in enumerate(skyline):
            if x + width > usable_width:
                continue
            end = x + width
            y = 0
            cursor = x
            segment_index = start_index
            while cursor < end and segment_index < len(skyline):
                segment_x, segment_width, segment_height = skyline[segment_index]
                covered = min(end, segment_x + segment_width) - cursor
                if covered <= 0:
                    break
                y = max(y, segment_height)
                cursor += covered
                segment_index += 1
            if cursor < end or y + height > MAX_ATLAS_SIZE - ATLAS_PADDING:
                continue
            score = (y + height, y, x)
            if best is None or score < best[0]:
                best = (score, x, y)
        if best is None:
            return None

        _, x, y = best
        end = x + width
        updated: list[list[int]] = []
        for segment_x, segment_width, segment_height in skyline:
            segment_end = segment_x + segment_width
            if segment_end <= x or segment_x >= end:
                updated.append([segment_x, segment_width, segment_height])
                continue
            if segment_x < x:
                updated.append([segment_x, x - segment_x, segment_height])
            if segment_end > end:
                updated.append([end, segment_end - end, segment_height])
        updated.append([x, width, y + height])
        updated.sort()
        skyline = []
        for node in updated:
            if (
                skyline
                and skyline[-1][0] + skyline[-1][1] == node[0]
                and skyline[-1][2] == node[2]
            ):
                skyline[-1][1] += node[1]
            else:
                skyline.append(node)

        placements.append((asset, x + ATLAS_PADDING, y + ATLAS_PADDING))
        used_width = max(used_width, end)
        used_height = max(used_height, y + height)

    final_width = max(
        64, align_up(used_width + ATLAS_PADDING, ATLAS_LOGICAL_ALIGNMENT)
    )
    final_height = max(
        64, align_up(used_height + ATLAS_PADDING, ATLAS_LOGICAL_ALIGNMENT)
    )
    return final_width, final_height, placements


def align_up(value: int, alignment: int) -> int:
    return ((value + alignment - 1) // alignment) * alignment


def pack_assets(assets: Iterable[AtlasAsset]) -> list[AtlasPage]:
    """Deterministically pack one compact NPOT page, with a shelf fallback."""
    asset_list = list(assets)
    for asset in asset_list:
        if asset.width + ATLAS_PADDING * 2 > MAX_ATLAS_SIZE or asset.height + ATLAS_PADDING * 2 > MAX_ATLAS_SIZE:
            raise ConversionError(
                f"Static symbol {asset.digest[:12]} exceeds the {MAX_ATLAS_TEXTURE_SIZE}px physical atlas-page limit."
            )
    if not asset_list:
        return []

    minimum_width = max(
        64, max(asset.width + ATLAS_PADDING * 2 for asset in asset_list)
    )
    candidate_widths = set(
        range(align_up(minimum_width, 8), MAX_ATLAS_SIZE + 1, 8)
    )
    candidate_widths.update((64, 128, 256, 512, 1024))
    best: tuple[
        tuple[int, float, int, int, int],
        tuple[int, int, list[tuple[AtlasAsset, int, int]]],
    ] | None = None
    fallback: tuple[
        tuple[int, float, int, int, int],
        tuple[int, int, list[tuple[AtlasAsset, int, int]]],
    ] | None = None
    for width in sorted(value for value in candidate_widths if minimum_width <= value <= MAX_ATLAS_SIZE):
        for area_order in (False, True):
            layout = skyline_layout(asset_list, width, area_order)
            if layout is None:
                continue
            packed_width, packed_height, _placements = layout
            aspect = max(packed_width / packed_height, packed_height / packed_width)
            score = (
                packed_width * packed_height,
                aspect,
                packed_width,
                packed_height,
                int(area_order),
            )
            candidate = (score, layout)
            if fallback is None or score < fallback[0]:
                fallback = candidate
            if aspect <= MAX_PREFERRED_ATLAS_ASPECT_RATIO and (best is None or score < best[0]):
                best = candidate

    selected = best or fallback
    if selected is None:
        # The current catalog fits one page per resource. Preserve robust
        # multi-page behavior for a future oversized symbol library.
        return pack_assets_shelf(asset_list)
    packed_width, packed_height, placements = selected[1]
    for asset, x, y in placements:
        asset.page = 0
        asset.x = x
        asset.y = y
    return [AtlasPage(0, packed_width, packed_height, tuple(placement[0] for placement in placements))]
