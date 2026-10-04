"""Resource-neutral vector animation compilation pipeline."""

import hashlib
import math
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

from ..atlas import ATLAS_RASTER_SCALE, AtlasAsset, AtlasPage, pack_assets
from ..core.errors import ConversionError
from ..core.geometry import (
    EPSILON,
    Matrix,
    Rect,
    fmt,
    has_non_unit_scale,
    matrix_scale_components,
    matrix_without_scale,
    number,
)
from ..core.models import ActionRange
from ..rendering.effects import color_transform_json
from ..rendering.symbols import StaticSymbolCompiler
from .flatten import FlattenedEntry, TimelineFlattener
from .selection import (
    action_ranges,
    direction_source_sprite,
    find_direction_selector,
    named_direction,
)


@dataclass(frozen=True)
class CompiledResource:
    """Path-free conversion output passed to the resource materializer."""

    data: dict[str, Any]
    report: dict[str, Any]
    atlas_pages: tuple[AtlasPage, ...]


def compile_resource(
    document: Any,
    export_name: str,
    root_id: int,
    source_metadata: dict[str, Any] | None = None,
    source_diagnostics: dict[str, Any] | None = None,
    terminal_control_frame_omitter: Callable[[Any, ActionRange], bool] | None = None,
) -> CompiledResource:
    selector, root_matrix = find_direction_selector(document, root_id)
    root_matrix_without_scale = matrix_without_scale(root_matrix)
    static = StaticSymbolCompiler(document)
    direction_labels = [label for label in ("d", "l", "u", "r") if label in selector.labels]
    if len(direction_labels) < 3:
        raise ConversionError("Expected at least three labelled direction frames (d/l/u/r).")

    # Store one source track set per distinct directional sprite. The selector's
    # transform belongs to the direction entry, so the right-facing mirrored
    # side reuses the same `timeline_55_*` data as left instead of duplicating
    # source-rate snapshots. Nested MovieClips are expanded here, offline.
    flattener = TimelineFlattener(document, static)
    sampling_frame_rate = max(
        [document.frame_rate]
        + [sprite.frame_rate for sprite in document.sprites.values() if sprite.frame_rate is not None]
    )
    raw_animations: dict[str, list[list[FlattenedEntry]]] = {}
    raw_animation_metadata: dict[str, dict[str, int | float | bool]] = {}
    sprite_actions: dict[int, dict[str, str]] = {}
    directions: dict[str, dict] = {}
    for direction_label in direction_labels:
        direction_name = named_direction(direction_label)
        direction_sprite, selector_matrix = direction_source_sprite(document, selector, direction_label)
        if direction_sprite.character_id not in sprite_actions:
            action_names: dict[str, str] = {}
            for action_range in action_ranges(direction_sprite):
                action = action_range.action
                start = action_range.start
                source_end = action_range.end
                terminal_control_frame_omitted = (
                    terminal_control_frame_omitter(document, action_range)
                    if terminal_control_frame_omitter is not None
                    else False
                )
                end = source_end - 1 if terminal_control_frame_omitted else source_end
                if end <= start:
                    raise ConversionError(
                        f"Action {action!r} in directional sprite {direction_sprite.character_id} "
                        "contains no presentable source frames."
                    )
                timeline_frame_rate = direction_sprite.frame_rate or document.frame_rate
                action_duration = (end - start) / timeline_frame_rate
                sample_count = max(1, math.ceil(action_duration * sampling_frame_rate - EPSILON))
                frames = [
                    flattener.flatten_action_time(
                        direction_sprite, start, sample_index / sampling_frame_rate
                    )
                    for sample_index in range(sample_count)
                ]
                animation_name = f"timeline_{direction_sprite.character_id}_{action}"
                raw_animations[animation_name] = frames
                raw_animation_metadata[animation_name] = {
                    "source_frame_count": source_end - start,
                    "presentable_frame_count": end - start,
                    "timeline_frame_rate": timeline_frame_rate,
                    "terminal_control_frame_omitted": terminal_control_frame_omitted,
                }
                action_names[action] = animation_name
            sprite_actions[direction_sprite.character_id] = action_names
        directions[direction_name] = {
            # Keep the root wrapper distinct from the direction placement.
            # This preserves the authored result by default, while allowing
            # the preview/gameplay caller to inspect an ambiguous root-scale
            # choice without throwing away its registration translation.
            "matrix": selector_matrix.json(),
            "actions": sprite_actions[direction_sprite.character_id],
        }

    # Render each static leaf or localized baked mask/filter group once, then
    # merge byte-identical visual bodies by hash. The logical library remains
    # shared by every action and direction even when it includes nested clips.
    digest_to_asset: dict[str, AtlasAsset] = {}
    symbol_assets: dict[str, AtlasAsset] = {}
    for symbol_key, (body, bounds) in sorted(flattener.asset_specs.items()):
        digest = hashlib.sha256(
            (
                body
                + "|"
                + ",".join(fmt(value) for value in (bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y))
            ).encode("utf-8")
        ).hexdigest()
        asset = digest_to_asset.get(digest)
        if asset is None:
            asset = AtlasAsset(
                digest=digest,
                body=body,
                bounds=bounds,
                width=max(1, math.ceil(bounds.width)),
                height=max(1, math.ceil(bounds.height)),
            )
            digest_to_asset[digest] = asset
        symbol_assets[symbol_key] = asset
    pages = pack_assets(digest_to_asset.values())

    symbols: dict[str, dict] = {}
    for symbol_key, asset in sorted(symbol_assets.items()):
        symbols[symbol_key] = {
            "page": asset.page,
            "region": [
                asset.x * ATLAS_RASTER_SCALE,
                asset.y * ATLAS_RASTER_SCALE,
                asset.width * ATLAS_RASTER_SCALE,
                asset.height * ATLAS_RASTER_SCALE,
            ],
            "origin": [number(asset.bounds.min_x), number(asset.bounds.min_y)],
            "hash": asset.digest[:12],
        }

    animations: dict[str, dict] = {}
    content_bounds: Rect | None = None
    content_bounds_without_root_scale: Rect | None = None
    for animation_name, source_frames in raw_animations.items():
        # A hierarchical leaf can be removed and then re-placed later. Give
        # each continuous run an explicit track identity so optional consumers
        # cannot mistake a replacement for the previous MovieClip instance.
        active_tracks: dict[str, tuple[str, str]] = {}
        next_track_id = 0
        frames: list[list[dict]] = []
        for source_frame in source_frames:
            output_frame: list[dict] = []
            present_paths = {entry.path for entry in source_frame}
            for path in list(active_tracks):
                if path not in present_paths:
                    active_tracks.pop(path)
            for entry in source_frame:
                previous = active_tracks.get(entry.path)
                if previous is None or previous[0] != entry.symbol:
                    active_tracks[entry.path] = (entry.symbol, f"track_{next_track_id}")
                    next_track_id += 1
                track = active_tracks[entry.path][1]
                output_item = {
                    "track": track,
                    "depth": entry.depth,
                    "symbol": entry.symbol,
                    "matrix": entry.matrix.json(),
                    "transforms": [matrix.json() for matrix in entry.transforms],
                }
                color = color_transform_json(entry.color_transform)
                if color is not None:
                    output_item["color"] = color
                output_frame.append(output_item)
            frames.append(output_frame)
        is_walk = animation_name.endswith("_walk")
        animations[animation_name] = {
            "fps": sampling_frame_rate,
            "duration": number(
                int(raw_animation_metadata[animation_name]["presentable_frame_count"])
                / float(raw_animation_metadata[animation_name]["timeline_frame_rate"])
            ),
            "loop": is_walk,
            # This input profile contains pure key-frame timelines. Placement
            # matrices do not retain custom transform points, tween
            # span, easing, or rotation direction. Inventing intermediate
            # transforms can therefore detach a separately keyed limb or split a
            # nested body group. Hold every authored pose for its source tick,
            # including the walk loop boundary.
            "interpolate": False,
            "interpolate_loop": False,
            "step_transitions": [],
            "source_frame_count": raw_animation_metadata[animation_name]["source_frame_count"],
            "terminal_control_frame_omitted": raw_animation_metadata[animation_name][
                "terminal_control_frame_omitted"
            ],
            "frames": frames,
        }

    # The shared local timeline data must be evaluated under every authored
    # direction matrix when establishing a preview/gameplay content bound.
    # Emit the unit-root-scale alternative too: it lets the preview frame the
    # character correctly if the user elects to inspect that ambiguity.
    for direction_data in directions.values():
        direction_matrix = Matrix(*[float(value) for value in direction_data["matrix"]])
        for animation_name in direction_data["actions"].values():
            for frame in animations[animation_name]["frames"]:
                for item in frame:
                    local_matrix = Matrix(*[float(value) for value in item["matrix"]])
                    symbol_bounds = symbol_assets[str(item["symbol"])].bounds
                    transformed = symbol_bounds.transformed(root_matrix.multiply(direction_matrix).multiply(local_matrix))
                    transformed_without_root_scale = symbol_bounds.transformed(
                        root_matrix_without_scale.multiply(direction_matrix).multiply(local_matrix)
                    )
                    content_bounds = transformed if content_bounds is None else content_bounds.union(transformed)
                    content_bounds_without_root_scale = (
                        transformed_without_root_scale
                        if content_bounds_without_root_scale is None
                        else content_bounds_without_root_scale.union(transformed_without_root_scale)
                    )

    assert content_bounds is not None and content_bounds_without_root_scale is not None
    atlas_pages = [
        {
            "width": page.width * ATLAS_RASTER_SCALE,
            "height": page.height * ATLAS_RASTER_SCALE,
            "raster_scale": ATLAS_RASTER_SCALE,
        }
        for page in pages
    ]
    source = source_metadata or {
        "export": export_name,
        "character_id": root_id,
        "fps": document.frame_rate,
    }
    data = {
        "schema_version": 3,
        "source": source,
        "atlas_pages": atlas_pages,
        "symbols": symbols,
        "root_transform": {
            "authored_matrix": root_matrix.json(),
            "unit_scale_matrix": root_matrix_without_scale.json(),
            "scale": [number(value) for value in matrix_scale_components(root_matrix)],
            "has_non_unit_scale": has_non_unit_scale(root_matrix),
        },
        "directions": directions,
        "animations": animations,
        "content_bounds": content_bounds.json(),
        "content_bounds_without_root_scale": content_bounds_without_root_scale.json(),
    }
    report = {
        "source": data["source"],
        "source_bytes": (source_diagnostics or {}).get("source_bytes", {}),
        "display_list": {
            "selector_sprite": selector.character_id,
            "root_wrapper_matrix": root_matrix.json(),
            "root_wrapper_unit_scale_matrix": root_matrix_without_scale.json(),
            "root_wrapper_scale": [number(value) for value in matrix_scale_components(root_matrix)],
            "root_wrapper_has_non_unit_scale": has_non_unit_scale(root_matrix),
            "directions": directions,
            "animation_frames": {name: len(frames) for name, frames in raw_animations.items()},
            "animation_source_frames": {
                name: raw_animation_metadata[name]["source_frame_count"] for name in raw_animations
            },
        },
        "symbols": {
            "referenced_static_characters": sum(
                1 for key in symbol_assets if key.startswith("character:")
            ),
            "localized_baked_groups": sum(1 for key in symbol_assets if not key.startswith("character:")),
            "deduplicated_static_symbols": len(digest_to_asset),
            "atlas_pages": len(pages),
            "atlas_raster_scale": ATLAS_RASTER_SCALE,
            "atlas_logical_pixels": sum(page.width * page.height for page in pages),
            "atlas_pixels": sum(
                (page.width * ATLAS_RASTER_SCALE) * (page.height * ATLAS_RASTER_SCALE)
                for page in pages
            ),
        },
        "checks": {
            "full_character_frame_images": 0,
            "source_frame_rate_preserved": document.frame_rate,
            "drawing_changes_stepped": True,
            "pure_keyframe_poses_stepped_at_runtime": True,
            "nested_movieclip_timing": (
                "Nested timelines default to document FPS; explicit source-metadata overrides are preserved"
            ),
            "walk_loop_policy": (
                "loop-labelled range; omit only a verified source control tick"
            ),
            "terminal_walk_control_frames_omitted": sum(
                int(metadata["terminal_control_frame_omitted"])
                for metadata in raw_animation_metadata.values()
            ),
            "walk_loop_wrap_interpolation": "disabled; hold authored source poses",
            "death_policy": "play dead-labelled source range once and clamp",
            "left_and_right_share_direction_sprite": (
                direction_source_sprite(document, selector, "l")[0].character_id
                == direction_source_sprite(document, selector, "r")[0].character_id
                if "l" in selector.labels and "r" in selector.labels
                else False
            ),
        },
    }
    if source_diagnostics:
        report.update(source_diagnostics)
    return CompiledResource(data, report, tuple(pages))
