"""Deterministic atlas allocation metrics."""

import math
from collections.abc import Iterable
from typing import Any

ATLAS_PADDING = 3
MAX_LOGICAL_ATLAS_SIZE = 1024
MAX_ASPECT_RATIO = 4.0
PHYSICAL_BLOCK_ALIGNMENT = 4
EXPECTED_RASTER_SCALE = 2

def align_up(value: int, alignment: int) -> int:
    return ((value + alignment - 1) // alignment) * alignment


def unique_symbol_rectangles(data: dict[str, Any]) -> tuple[list[tuple[int, int]], int]:
    pages = data["atlas_pages"]
    if int(data.get("schema_version", 0)) >= 4:
        scales = {int(page[3]) for page in pages}
    else:
        scales = {int(page.get("raster_scale", 1)) for page in pages}
    if len(scales) != 1:
        raise RuntimeError("The layout benchmark expects one raster scale per package.")
    scale = scales.pop()
    if scale != EXPECTED_RASTER_SCALE:
        raise RuntimeError(
            f"The layout benchmark models the current {EXPECTED_RASTER_SCALE}x atlas tier, "
            f"not raster scale {scale}."
        )
    if int(data.get("schema_version", 0)) >= 4:
        return [
            (math.ceil(float(symbol[3]) / scale), math.ceil(float(symbol[4]) / scale))
            for symbol in data["symbols"]
        ], scale
    unique: dict[str, tuple[int, int]] = {}
    for symbol in data["symbols"].values():
        width = math.ceil(float(symbol["region"][2]) / scale)
        height = math.ceil(float(symbol["region"][3]) / scale)
        unique.setdefault(str(symbol["hash"]), (width, height))
    return list(unique.values()), scale


def current_atlas_area(data: dict[str, Any]) -> int:
    if int(data.get("schema_version", 0)) >= 4:
        return sum(int(page[1]) * int(page[2]) for page in data["atlas_pages"])
    return sum(int(page["width"]) * int(page["height"]) for page in data["atlas_pages"])


def cropped_shelf_area(data: dict[str, Any]) -> int:
    total = 0
    for page_index, page in enumerate(data["atlas_pages"]):
        if int(data.get("schema_version", 0)) >= 4:
            scale = int(page[3])
            symbols = [symbol for symbol in data["symbols"] if int(symbol[0]) == page_index]
            width = max(int(symbol[1]) + int(symbol[3]) for symbol in symbols)
            height = max(int(symbol[2]) + int(symbol[4]) for symbol in symbols)
        else:
            scale = int(page.get("raster_scale", 1))
            unique: dict[str, dict[str, Any]] = {}
            for symbol in data["symbols"].values():
                if int(symbol["page"]) == page_index:
                    unique.setdefault(str(symbol["hash"]), symbol)
            width = max(
                int(symbol["region"][0]) + int(symbol["region"][2])
                for symbol in unique.values()
            )
            height = max(
                int(symbol["region"][1]) + int(symbol["region"][3])
                for symbol in unique.values()
            )
        width += ATLAS_PADDING * scale
        height += ATLAS_PADDING * scale
        width = align_up(width, PHYSICAL_BLOCK_ALIGNMENT)
        height = align_up(height, PHYSICAL_BLOCK_ALIGNMENT)
        total += width * height
    return total


def skyline_pack(
    rectangles: Iterable[tuple[int, int]], atlas_width: int, area_order: bool
) -> tuple[int, int] | None:
    """Pack one logical page and return its tight, block-aligned dimensions."""
    usable_width = atlas_width - ATLAS_PADDING
    skyline = [[0, usable_width, 0]]  # x, width, height
    used_width = 0
    used_height = 0
    if area_order:
        ordered = sorted(rectangles, key=lambda item: (-item[0] * item[1], -max(item)))
    else:
        ordered = sorted(rectangles, key=lambda item: (-item[1], -item[0]))

    for asset_width, asset_height in ordered:
        width = asset_width + ATLAS_PADDING
        height = asset_height + ATLAS_PADDING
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
            if cursor < end or y + height > MAX_LOGICAL_ATLAS_SIZE - ATLAS_PADDING:
                continue
            score = (y + height, y, x)
            if best is None or score < best[0]:
                best = (score, x, y)
        if best is None:
            return None

        _, x, y = best
        end = x + width
        updated = []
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
        used_width = max(used_width, end)
        used_height = max(used_height, y + height)

    # The corpus uses 2x rasterization, so two logical pixels align the final
    # texture to a four-pixel compression block.
    logical_alignment = max(1, PHYSICAL_BLOCK_ALIGNMENT // 2)
    return (
        max(64, align_up(used_width + ATLAS_PADDING, logical_alignment)),
        max(64, align_up(used_height + ATLAS_PADDING, logical_alignment)),
    )


def compact_atlas_area(data: dict[str, Any]) -> int:
    rectangles, scale = unique_symbol_rectangles(data)
    minimum_width = max(
        64, max(width + ATLAS_PADDING * 2 for width, _height in rectangles)
    )
    candidate_widths = set(
        range(align_up(minimum_width, 8), MAX_LOGICAL_ATLAS_SIZE + 1, 8)
    )
    candidate_widths.update((64, 128, 256, 512, 1024))
    best: tuple[int, float, int, int] | None = None
    fallback: tuple[int, float, int, int] | None = None
    for width in sorted(candidate for candidate in candidate_widths if candidate >= minimum_width):
        for area_order in (False, True):
            packed = skyline_pack(rectangles, width, area_order)
            if packed is None:
                continue
            packed_width, packed_height = packed
            aspect = max(packed_width / packed_height, packed_height / packed_width)
            candidate = (packed_width * packed_height, aspect, packed_width, packed_height)
            if fallback is None or candidate < fallback:
                fallback = candidate
            if aspect <= MAX_ASPECT_RATIO and (best is None or candidate < best):
                best = candidate
    if best is None:
        best = fallback
    if best is None:
        raise RuntimeError("Could not fit package into one atlas page.")
    return best[0] * scale * scale


__all__ = [
    "align_up",
    "compact_atlas_area",
    "cropped_shelf_area",
    "current_atlas_area",
    "skyline_pack",
    "unique_symbol_rectangles",
]
