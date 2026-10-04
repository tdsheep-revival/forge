"""Schema-4 runtime packaging for compiled symbol timelines."""

import zipfile

from framewright.core.errors import ConversionError

from ..core.json import compact_json_bytes

EPSILON = 1e-7


def runtime_package_data(data: dict) -> dict:
    """Compile verbose schema-3 diagnostics into stepped schema-4 data."""
    if int(data.get("schema_version", 0)) != 3:
        raise ConversionError("Runtime package compiler expects schema-3 conversion data.")

    symbol_specs: list[list[int | float]] = []
    symbol_indices: dict[tuple[int | float, ...], int] = {}
    logical_symbol_indices: dict[str, int] = {}
    for symbol_name, symbol in data["symbols"].items():
        key = (
            int(symbol["page"]),
            *[int(value) for value in symbol["region"]],
            *[float(value) for value in symbol["origin"]],
        )
        symbol_index = symbol_indices.get(key)
        if symbol_index is None:
            symbol_index = len(symbol_specs)
            symbol_indices[key] = symbol_index
            symbol_specs.append(list(key))
        logical_symbol_indices[symbol_name] = symbol_index

    animation_names = list(data["animations"])
    animation_indices = {name: index for index, name in enumerate(animation_names)}
    color_specs: list[list[float]] = []
    color_indices: dict[tuple[float, ...], int] = {}
    animations: list[list] = []
    maximum_visible_slots = 0
    animation_fps: float | None = None
    for animation_name in animation_names:
        source_animation = data["animations"][animation_name]
        fps = float(source_animation["fps"])
        if animation_fps is None:
            animation_fps = fps
        elif abs(animation_fps - fps) > EPSILON:
            raise ConversionError("Schema-4 package requires one sampling FPS per character.")

        matrix_specs: list[list[float]] = []
        matrix_indices: dict[tuple[float, ...], int] = {}
        frames: list[list[list[int]]] = []
        for source_frame in source_animation["frames"]:
            output_frame: list[list[int]] = []
            for item in source_frame:
                matrix_key = tuple(float(value) for value in item["matrix"])
                matrix_index = matrix_indices.get(matrix_key)
                if matrix_index is None:
                    matrix_index = len(matrix_specs)
                    matrix_indices[matrix_key] = matrix_index
                    matrix_specs.append(list(matrix_key))
                output_item = [logical_symbol_indices[str(item["symbol"])], matrix_index]
                if "color" in item:
                    color_key = tuple(float(value) for value in item["color"])
                    color_index = color_indices.get(color_key)
                    if color_index is None:
                        color_index = len(color_specs)
                        color_indices[color_key] = color_index
                        color_specs.append(list(color_key))
                    output_item.append(color_index)
                output_frame.append(output_item)
            frames.append(output_frame)
            maximum_visible_slots = max(maximum_visible_slots, len(output_frame))
        animations.append([bool(source_animation["loop"]), matrix_specs, frames])

    assert animation_fps is not None
    root = data["root_transform"]
    return {
        "schema_version": 4,
        "fps": animation_fps,
        "atlas_pages": [
            [
                page["path"],
                int(page["width"]),
                int(page["height"]),
                int(page.get("raster_scale", 1)),
            ]
            for page in data["atlas_pages"]
        ],
        "symbols": symbol_specs,
        "colors": color_specs,
        "root_transform": [root["authored_matrix"], root["unit_scale_matrix"]],
        "directions": [
            [
                direction_name,
                direction["matrix"],
                [
                    [action, animation_indices[animation_name]]
                    for action, animation_name in direction["actions"].items()
                ],
            ]
            for direction_name, direction in data["directions"].items()
        ],
        "animations": animations,
        "max_visible_slots": maximum_visible_slots,
        "content_bounds": data["content_bounds"],
        "content_bounds_without_root_scale": data["content_bounds_without_root_scale"],
    }


def runtime_zip_info(member_name: str) -> zipfile.ZipInfo:
    info = zipfile.ZipInfo(member_name, date_time=(1980, 1, 1, 0, 0, 0))
    info.compress_type = zipfile.ZIP_DEFLATED
    info.create_system = 3
    info.external_attr = 0o100644 << 16
    if hasattr(info, "compress_level"):
        info.compress_level = 9
    else:
        info._compresslevel = 9  # type: ignore[attr-defined]
    return info


__all__ = ["compact_json_bytes", "runtime_package_data", "runtime_zip_info"]
