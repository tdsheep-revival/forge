"""Schema and atlas-reference validation for generated packages."""

import json
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..exporters.names import ANIMATION_ARCHIVE_NAME, ANIMATION_MEMBER_NAME

ATLAS_PADDING = 3
PHYSICAL_BLOCK_ALIGNMENT = 4
EXPECTED_RASTER_SCALE = 2
ANIMATION_MEMBER = ANIMATION_MEMBER_NAME

@dataclass(frozen=True)
class Bundle:
    name: str
    archive_path: Path
    raw_json: bytes
    data: dict[str, Any]


def load_bundles(generated_dir: Path) -> list[Bundle]:
    bundles: list[Bundle] = []
    for archive_path in sorted(generated_dir.glob(f"*/{ANIMATION_ARCHIVE_NAME}")):
        with zipfile.ZipFile(archive_path) as archive:
            raw_json = archive.read(ANIMATION_MEMBER)
        data = json.loads(raw_json)
        bundles.append(Bundle(archive_path.parent.name, archive_path, raw_json, data))
    if not bundles:
        raise RuntimeError(f"No {ANIMATION_ARCHIVE_NAME} packages found below {generated_dir}.")
    return bundles


def validate_runtime_bundle(bundle: Bundle, godot_root: Path) -> None:
    """Audit schema-4 references and atlas regions before benchmarking them."""
    data = bundle.data
    if int(data.get("schema_version", 0)) != 4:
        return
    if float(data.get("fps", 0.0)) <= 0.0:
        raise RuntimeError(f"{bundle.name}: invalid runtime FPS.")
    pages = data.get("atlas_pages")
    symbols = data.get("symbols")
    colors = data.get("colors")
    animations = data.get("animations")
    directions = data.get("directions")
    if not all(isinstance(value, list) for value in (pages, symbols, colors, animations, directions)):
        raise RuntimeError(f"{bundle.name}: malformed schema-4 tables.")

    physical_padding = ATLAS_PADDING * EXPECTED_RASTER_SCALE
    page_rectangles: list[list[tuple[int, int, int, int]]] = [[] for _ in pages]
    for page_index, page in enumerate(pages):
        if len(page) < 4 or int(page[3]) != EXPECTED_RASTER_SCALE:
            raise RuntimeError(f"{bundle.name}: invalid atlas page {page_index}.")
        width, height = int(page[1]), int(page[2])
        if (
            width <= 0
            or height <= 0
            or width % PHYSICAL_BLOCK_ALIGNMENT
            or height % PHYSICAL_BLOCK_ALIGNMENT
        ):
            raise RuntimeError(f"{bundle.name}: unaligned atlas page {page_index}.")
        page_path = str(page[0])
        if page_path.startswith("res://") and not (godot_root / page_path[6:]).is_file():
            raise RuntimeError(f"{bundle.name}: missing atlas {page_path}.")

    for symbol_index, symbol in enumerate(symbols):
        if len(symbol) < 7:
            raise RuntimeError(f"{bundle.name}: malformed symbol {symbol_index}.")
        page_index = int(symbol[0])
        if page_index < 0 or page_index >= len(pages):
            raise RuntimeError(f"{bundle.name}: symbol {symbol_index} has an invalid page.")
        x, y, width, height = map(int, symbol[1:5])
        page_width, page_height = int(pages[page_index][1]), int(pages[page_index][2])
        if (
            x < physical_padding
            or y < physical_padding
            or width <= 0
            or height <= 0
            or x + width + physical_padding > page_width
            or y + height + physical_padding > page_height
        ):
            raise RuntimeError(f"{bundle.name}: symbol {symbol_index} exceeds its page.")
        rectangle = (x, y, width, height)
        for other in page_rectangles[page_index]:
            ox, oy, other_width, other_height = other
            separated = (
                x + width + physical_padding <= ox
                or ox + other_width + physical_padding <= x
                or y + height + physical_padding <= oy
                or oy + other_height + physical_padding <= y
            )
            if not separated:
                raise RuntimeError(
                    f"{bundle.name}: symbols overlap or lose padding on page {page_index}."
                )
        page_rectangles[page_index].append(rectangle)

    maximum_visible = 0
    for animation_index, animation in enumerate(animations):
        if len(animation) < 3 or not isinstance(animation[1], list) or not isinstance(animation[2], list):
            raise RuntimeError(f"{bundle.name}: malformed animation {animation_index}.")
        matrices, frames = animation[1], animation[2]
        if not frames:
            raise RuntimeError(f"{bundle.name}: empty animation {animation_index}.")
        for frame in frames:
            maximum_visible = max(maximum_visible, len(frame))
            for item in frame:
                if len(item) not in (2, 3):
                    raise RuntimeError(f"{bundle.name}: malformed placement row.")
                if not 0 <= int(item[0]) < len(symbols):
                    raise RuntimeError(f"{bundle.name}: invalid placement symbol reference.")
                if not 0 <= int(item[1]) < len(matrices):
                    raise RuntimeError(f"{bundle.name}: invalid placement matrix reference.")
                if len(item) == 3 and not 0 <= int(item[2]) < len(colors):
                    raise RuntimeError(f"{bundle.name}: invalid placement color reference.")
    if maximum_visible != int(data.get("max_visible_slots", -1)):
        raise RuntimeError(f"{bundle.name}: stale max_visible_slots.")

    for direction in directions:
        if len(direction) < 3:
            raise RuntimeError(f"{bundle.name}: malformed direction row.")
        for action in direction[2]:
            if len(action) < 2 or not 0 <= int(action[1]) < len(animations):
                raise RuntimeError(f"{bundle.name}: invalid direction/action reference.")




__all__ = ["Bundle", "load_bundles", "validate_runtime_bundle"]
