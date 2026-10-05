"""Offline nested-timeline flattening and localized SVG baking."""

import hashlib
import json
import math
from dataclasses import dataclass, replace
from typing import Any

from ..core.errors import ConversionError
from ..core.geometry import EPSILON, IDENTITY, Matrix, Rect, fmt
from ..core.models import (
    Placement,
    ShapeDefinition,
    SpriteDefinition,
    VisualFilter,
)
from ..rendering.effects import (
    color_transform_svg,
    compose_color_transforms,
    filter_padding,
    filters_svg,
)
from ..rendering.svg import clip_geometry_svg
from ..rendering.symbols import StaticSymbolCompiler

SWF_BLEND_MODES = {
    3: "multiply",
    4: "screen",
    5: "lighten",
    6: "darken",
    7: "difference",
    8: "plus-lighter",
    13: "overlay",
    14: "hard-light",
}


@dataclass(frozen=True)
class FlattenedEntry:
    """One fully-static drawing left after offline MovieClip expansion."""

    path: str
    symbol: str
    matrix: Matrix
    color_transform: tuple[float, ...] | None = None
    # Keep animated local transforms separate so the package retains the exact
    # Flash hierarchy. ``matrix`` remains the exact composed source-frame
    # transform and is also used by localized mask/filter baking and older
    # runtimes.
    transforms: tuple[Matrix, ...] = ()
    # ``depth`` is assigned only after a complete frame has been flattened;
    # sibling MovieClip internals need a dense, deterministic paint order.
    depth: int = 0


class TimelineFlattener:
    """Expand nested vector timelines into static drawing leaves.

    The input timelines are pure key-frame display lists. At every source frame
    we evaluate child clips offline and leave the consumer only static
    atlas symbols plus their composed transforms. A child starts at frame zero
    whenever its placement starts, and loops independently at its declared
    frame count. Nested clips inherit the document rate by default. Source
    metadata may populate ``SpriteDefinition.frame_rate``
    to preserve a clip authored with an independent clock.

    Clip-depth masks are intentionally handled here rather than in the Godot
    player.  Only the masked depth span becomes a frame-local SVG symbol; the
    remainder of the character stays decomposed into reusable tracks.
    """

    def __init__(self, document: Any, static: StaticSymbolCompiler):
        self.document = document
        self.static = static
        # key -> (SVG body, logical bounds).  Static character keys remain
        # stable across all actions; generated local snapshots are content
        # addressed and deduplicate naturally in the atlas packer later.
        self.asset_specs: dict[str, tuple[str, Rect]] = {}
        self._static_keys: dict[int, str] = {}
        self._virtual_keys: dict[str, str] = {}
        self._unique_id = 0

    def flatten_action_frame(
        self, sprite: SpriteDefinition, action_start: int, action_frame: int
    ) -> list[FlattenedEntry]:
        """Expand one action-relative frame at its original parent timeline phase.

        A labelled action is exposed as an independently selectable runtime clip,
        but its first snapshot must still be the source labelled frame.
        In particular, a child MovieClip that was placed before ``dead`` keeps
        its elapsed parent ticks and must not be silently reset to child frame
        zero merely because the preview selected the action directly.
        """
        sprite_frame_rate = sprite.frame_rate or self.document.frame_rate
        return self.flatten_action_time(sprite, action_start, action_frame / sprite_frame_rate)

    def flatten_action_time(
        self, sprite: SpriteDefinition, action_start: int, action_time: float
    ) -> list[FlattenedEntry]:
        """Expand an action at a wall-clock time, respecting every clip rate."""
        sprite_frame_rate = sprite.frame_rate or self.document.frame_rate
        source_position = action_start + action_time * sprite_frame_rate
        source_frame = math.floor(source_position + EPSILON)
        if source_frame < 0 or source_frame >= len(sprite.frames):
            raise ConversionError(
                f"Action time {action_time} is outside directional sprite {sprite.character_id}."
            )
        subframe_seconds = (source_position - source_frame) / sprite_frame_rate
        frame = sprite.frames[source_frame]
        entries = self._flatten_frame(
            sprite,
            frame,
            source_frame,
            sprite_frame_rate,
            subframe_seconds,
            "root",
            IDENTITY,
            (),
            None,
            set(),
        )
        # The consumer's draw order is integral. The flattened order is the
        # original display order, including all child display lists, so a dense
        # order is both stable and avoids collisions between nested depths.
        return [replace(entry, depth=index) for index, entry in enumerate(entries)]

    def flatten_loop_time(self, sprite: SpriteDefinition, elapsed_seconds: float) -> list[FlattenedEntry]:
        """Expand a looping clip at a wall-clock time, including child clip cycles."""
        if not sprite.frames:
            return []
        frame_rate = sprite.frame_rate or self.document.frame_rate
        if frame_rate <= 0.0:
            raise ConversionError(f"Sprite {sprite.character_id} has invalid frame rate {frame_rate}.")
        source_position = max(0.0, elapsed_seconds * frame_rate)
        frame_number = math.floor(source_position + EPSILON)
        cycle_count = frame_number // len(sprite.frames)
        frame_index = frame_number % len(sprite.frames)
        fractional_seconds = max(0.0, source_position - math.floor(source_position + EPSILON)) / frame_rate
        cycle_seconds = len(sprite.frames) / frame_rate
        entries = self._flatten_frame(
            sprite,
            sprite.frames[frame_index],
            frame_index,
            frame_rate,
            cycle_count * cycle_seconds + fractional_seconds,
            "root",
            IDENTITY,
            (),
            None,
            set(),
        )
        return [replace(entry, depth=index) for index, entry in enumerate(entries)]

    def _placement_age(
        self, frames: list[dict[int, Placement]], frame_index: int, depth: int, placement: Placement
    ) -> int:
        """Find the age of a display-object placement within this timeline loop."""
        age = 0
        cursor = frame_index
        while cursor > 0:
            previous = frames[cursor - 1].get(depth)
            if previous is None or previous.instance_id != placement.instance_id:
                break
            age += 1
            cursor -= 1
        return age

    def _flatten_frame(
        self,
        sprite: SpriteDefinition,
        frame: dict[int, Placement],
        frame_phase: int,
        frame_rate: float,
        subframe_seconds: float,
        path: str,
        parent_matrix: Matrix,
        parent_transforms: tuple[Matrix, ...],
        parent_color: tuple[float, ...] | None,
        ancestry: set[int],
    ) -> list[FlattenedEntry]:
        if sprite.character_id in ancestry:
            raise ConversionError(f"Recursive animated sprite hierarchy at character {sprite.character_id}.")
        ancestry = ancestry | {sprite.character_id}
        frame = {depth: placement for depth, placement in frame.items()
                 if not self.static.is_text_only(placement.character_id)}
        masks = [(depth, placement) for depth, placement in sorted(frame.items()) if placement.clip_depth]
        covered_depths: set[int] = set()
        for mask_depth, mask in masks:
            if mask.clip_depth <= mask_depth:
                raise ConversionError(
                    f"Sprite {sprite.character_id} has invalid clip depth {mask.clip_depth} at depth {mask_depth}."
                )
            if any(mask_depth <= depth <= mask.clip_depth for depth in covered_depths):
                raise ConversionError(
                    f"Sprite {sprite.character_id} has overlapping dynamic clip-depth masks; "
                    "this exporter supports the corpus' non-overlapping mask groups only."
                )
            covered_depths.add(mask_depth)
            covered_depths.update(range(mask_depth + 1, mask.clip_depth + 1))

        result: list[FlattenedEntry] = []
        for depth, placement in sorted(frame.items()):
            if depth in covered_depths:
                if not placement.clip_depth:
                    continue
                # Emit each mask span at the mask's original display position.
                mask_age = self._placement_age(sprite.frames, frame_phase, depth, placement)
                masked_entries = self._flatten_placement(
                    replace(placement, clip_depth=0),
                    mask_age / frame_rate + subframe_seconds,
                    f"{path}/mask{depth}#{placement.instance_id}/shape",
                    parent_matrix,
                    parent_transforms,
                    parent_color,
                    ancestry,
                )
                target_entries: list[FlattenedEntry] = []
                for target_depth, target in sorted(frame.items()):
                    if not depth < target_depth <= placement.clip_depth:
                        continue
                    target_age = self._placement_age(sprite.frames, frame_phase, target_depth, target)
                    target_entries.extend(
                        self._flatten_placement(
                            target,
                            target_age / frame_rate + subframe_seconds,
                            f"{path}/mask{depth}#{placement.instance_id}/target{target_depth}#{target.instance_id}",
                            parent_matrix,
                            parent_transforms,
                            parent_color,
                            ancestry,
                        )
                    )
                if masked_entries and target_entries:
                    symbol = self._bake_mask_group(masked_entries, target_entries)
                    result.append(
                        FlattenedEntry(f"{path}/mask{depth}#{placement.instance_id}", symbol, IDENTITY)
                    )
                continue

            age = self._placement_age(sprite.frames, frame_phase, depth, placement)
            entries = self._flatten_placement(
                    placement,
                    age / frame_rate + subframe_seconds,
                    f"{path}/depth{depth}#{placement.instance_id}",
                    parent_matrix,
                    parent_transforms,
                    parent_color,
                    ancestry,
                )
            if placement.blend_mode not in (0, 1, 2):
                mode = SWF_BLEND_MODES.get(placement.blend_mode)
                if mode is None:
                    raise ConversionError(f"Unsupported Flash blend mode {placement.blend_mode} at {path}/{depth}.")
                if result and entries:
                    symbol = self._bake_blend_group(result, entries, mode)
                    result = [FlattenedEntry(f"{path}/blend{depth}#{placement.instance_id}", symbol, IDENTITY)]
                else:
                    result.extend(entries)
            else:
                result.extend(entries)
        return result

    def _flatten_placement(
        self,
        placement: Placement,
        elapsed_seconds: float,
        path: str,
        parent_matrix: Matrix,
        parent_transforms: tuple[Matrix, ...],
        parent_color: tuple[float, ...] | None,
        ancestry: set[int],
    ) -> list[FlattenedEntry]:
        matrix = parent_matrix.multiply(placement.matrix)
        transforms = parent_transforms + (placement.matrix,)
        color = compose_color_transforms(parent_color, placement.color_transform)
        definition = self.document.definition(placement.character_id)
        if self.static.is_text_only(placement.character_id):
            return []
        if isinstance(definition, ShapeDefinition) or self.static.is_static(placement.character_id):
            symbol = self._static_asset(placement.character_id, placement.filters)
            return [FlattenedEntry(path, symbol, matrix, color, transforms)]

        if placement.filters:
            # No current monster requires a filter around an animated subtree,
            # but retaining this localized fallback makes the rule explicit and
            # prevents silently dropping future artwork.  The snapshot is only
            # the filtered child, never the whole character frame.
            bare = replace(placement, filters=())
            leaves = self._flatten_placement(
                bare, elapsed_seconds, path, parent_matrix, parent_transforms, parent_color, ancestry
            )
            return [
                FlattenedEntry(
                    path,
                    self._bake_visual_group(leaves, placement.filters),
                    IDENTITY,
                )
            ]

        if not isinstance(definition, SpriteDefinition):
            raise ConversionError(f"Character {placement.character_id} is neither a shape nor a sprite.")
        if not definition.frames:
            return []
        child_frame_rate = definition.frame_rate or self.document.frame_rate
        if child_frame_rate <= 0.0:
            raise ConversionError(
                f"Sprite {definition.character_id} has invalid frame rate {child_frame_rate}."
            )
        child_frame_index = math.floor(elapsed_seconds * child_frame_rate + EPSILON) % len(
            definition.frames
        )
        child_position = elapsed_seconds * child_frame_rate
        child_subframe_seconds = max(
            0.0, (child_position - math.floor(child_position + EPSILON)) / child_frame_rate
        )
        return self._flatten_frame(
            definition,
            definition.frames[child_frame_index],
            child_frame_index,
            child_frame_rate,
            child_subframe_seconds,
            path,
            matrix,
            transforms,
            color,
            ancestry,
        )

    def _static_asset(self, character_id: int, filters: tuple[VisualFilter, ...]) -> str:
        base_key = self._static_keys.get(character_id)
        if base_key is None:
            base_key = f"character:{character_id}"
            body, bounds = self.static.body(character_id, f"static_{character_id}")
            self.asset_specs[base_key] = (body, bounds)
            self._static_keys[character_id] = base_key
        if not filters:
            return base_key
        body, bounds = self.asset_specs[base_key]
        horizontal, vertical = filter_padding(filters)
        # The SVG body has already been translated to its old bounds.  Shift it
        # by the expansion amount so its logical origin stays in sync with the
        # new sprite origin used by the runtime.
        expanded = bounds.expanded(horizontal, vertical)
        filter_key = json.dumps(
            {
                "character": character_id,
                "filters": [
                    {
                        "kind": item.kind,
                        "x": item.blur_x,
                        "y": item.blur_y,
                        "color": item.color.hex() if item.color else None,
                        "alpha": item.color.a if item.color else None,
                        "strength": item.strength,
                        "inner": item.inner,
                        "knockout": item.knockout,
                        "passes": item.passes,
                        "angle": item.angle,
                        "distance": item.distance,
                        "color_matrix": item.color_matrix,
                        "matrix_x": item.matrix_x,
                        "matrix_y": item.matrix_y,
                        "kernel": item.kernel,
                        "divisor": item.divisor,
                        "bias": item.bias,
                        "default_color": item.default_color.hex() if item.default_color else None,
                        "clamp": item.clamp,
                        "preserve_alpha": item.preserve_alpha,
                    }
                    for item in filters
                ],
            },
            sort_keys=True,
        )
        key = self._virtual_keys.get(filter_key)
        if key is not None:
            return key
        self._unique_id += 1
        prefix = f"placement_filter_{self._unique_id}"
        shifted = f'<g transform="translate({fmt(horizontal)} {fmt(vertical)})">{body}</g>'
        filtered = filters_svg(shifted, filters, prefix)
        key = self._register_virtual(filtered, expanded, "filter")
        self._virtual_keys[filter_key] = key
        return key

    def _entry_markup(self, entry: FlattenedEntry, prefix: str) -> str:
        body, bounds = self.asset_specs[entry.symbol]
        # Atlas entries are translated by -bounds.min_x/y.  Put that origin
        # back before applying the composed Flash matrix.
        transform = entry.matrix.multiply(Matrix(tx=bounds.min_x, ty=bounds.min_y))
        markup = f'<g transform="{transform.svg()}">{body}</g>'
        return color_transform_svg(markup, entry.color_transform, prefix)

    def _entry_bounds(self, entry: FlattenedEntry) -> Rect:
        _, bounds = self.asset_specs[entry.symbol]
        return bounds.transformed(entry.matrix)

    def _bake_mask_group(self, mask_entries: list[FlattenedEntry], targets: list[FlattenedEntry]) -> str:
        return self._bake_group(mask_entries, targets, (), "mask")

    def _bake_visual_group(self, entries: list[FlattenedEntry], filters: tuple[VisualFilter, ...]) -> str:
        return self._bake_group([], entries, filters, "group")

    def _bake_blend_group(
        self, backdrop: list[FlattenedEntry], source: list[FlattenedEntry], mode: str
    ) -> str:
        entries = backdrop + source
        if not entries:
            return self._register_virtual("<g/>", Rect(0.0, 0.0, 1.0, 1.0), "blend")
        bounds = self._entry_bounds(entries[0])
        for entry in entries[1:]:
            bounds = bounds.union(self._entry_bounds(entry))
        signature = json.dumps(
            {
                "mode": mode,
                "backdrop": [[entry.symbol, entry.matrix.json(), entry.color_transform] for entry in backdrop],
                "source": [[entry.symbol, entry.matrix.json(), entry.color_transform] for entry in source],
            },
            sort_keys=True,
            separators=(",", ":"),
        )
        identifier = f"blend_{hashlib.sha256(signature.encode('utf-8')).hexdigest()[:16]}"
        backdrop_markup = "".join(
            self._entry_markup(entry, f"{identifier}_backdrop{index}")
            for index, entry in enumerate(backdrop)
        )
        source_markup = "".join(
            self._entry_markup(entry, f"{identifier}_source{index}")
            for index, entry in enumerate(source)
        )
        body = (
            f'<g transform="translate({fmt(-bounds.min_x)} {fmt(-bounds.min_y)})">'
            f'{backdrop_markup}<g style="mix-blend-mode:{mode}">{source_markup}</g></g>'
        )
        return self._register_virtual(body, bounds, "blend")

    def _bake_group(
        self,
        mask_entries: list[FlattenedEntry],
        targets: list[FlattenedEntry],
        filters: tuple[VisualFilter, ...],
        kind: str,
    ) -> str:
        if not targets:
            # A zero-size transparent symbol is harmless and keeps the caller
            # simple if a future timeline has an empty mask span.
            return self._register_virtual("<g/>", Rect(0.0, 0.0, 1.0, 1.0), kind)
        bounds = self._entry_bounds(targets[0])
        for entry in targets[1:]:
            bounds = bounds.union(self._entry_bounds(entry))
        # The SVG IDs must be deterministic.  Otherwise two equal mask states
        # at different source frames would contain different clipPath IDs and
        # defeat atlas deduplication despite identical pixels.
        signature = json.dumps(
            {
                "kind": kind,
                "masks": [
                    [entry.symbol, entry.matrix.json(), entry.color_transform]
                    for entry in mask_entries
                ],
                "targets": [
                    [entry.symbol, entry.matrix.json(), entry.color_transform]
                    for entry in targets
                ],
                "filters": [
                [
                        item.kind,
                        item.blur_x,
                        item.blur_y,
                        item.color.hex() if item.color else None,
                        item.color.a if item.color else None,
                        item.strength,
                        item.inner,
                        item.knockout,
                        item.passes,
                        item.angle,
                        item.distance,
                        item.color_matrix,
                        item.matrix_x,
                        item.matrix_y,
                        item.kernel,
                        item.divisor,
                        item.bias,
                        item.default_color.hex() if item.default_color else None,
                        item.clamp,
                        item.preserve_alpha,
                    ]
                    for item in filters
                ],
            },
            sort_keys=True,
            separators=(",", ":"),
        )
        identifier = f"{kind}_{hashlib.sha256(signature.encode('utf-8')).hexdigest()[:16]}"
        target_markup = "".join(
            self._entry_markup(entry, f"{identifier}_target{index}")
            for index, entry in enumerate(targets)
        )
        if mask_entries:
            mask_markup = "".join(
                self._entry_markup(entry, f"{identifier}_mask{index}")
                for index, entry in enumerate(mask_entries)
            )
            content = (
                f'<defs><clipPath id="{identifier}_clip" clipPathUnits="userSpaceOnUse">{clip_geometry_svg(mask_markup)}</clipPath></defs>'
                f'<g clip-path="url(#{identifier}_clip)">{target_markup}</g>'
            )
        else:
            content = target_markup
        # Both the clip geometry and the targets must receive the same local
        # translation; wrapping after the defs keeps SVG's user-space clip path
        # aligned with its animated group.
        body = f'<g transform="translate({fmt(-bounds.min_x)} {fmt(-bounds.min_y)})">{content}</g>'
        if filters:
            body = filters_svg(body, filters, identifier)
            horizontal, vertical = filter_padding(filters)
            bounds = bounds.expanded(horizontal, vertical)
            body = f'<g transform="translate({fmt(horizontal)} {fmt(vertical)})">{body}</g>'
        return self._register_virtual(body, bounds, kind)

    def _register_virtual(self, body: str, bounds: Rect, prefix: str) -> str:
        digest = hashlib.sha256(
            (body + "|" + ",".join(fmt(value) for value in (bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y))).encode(
                "utf-8"
            )
        ).hexdigest()
        key = f"{prefix}:{digest[:20]}"
        self.asset_specs.setdefault(key, (body, bounds))
        return key
