"""SWF display-list and timeline tag parsing."""

import struct
from collections.abc import Callable
from dataclasses import replace

from framewright.core.errors import ConversionError
from framewright.core.geometry import IDENTITY
from framewright.core.models import Placement, SpriteDefinition

from .bitstream import (
    BitReader,
    read_color,
    read_cxform_with_alpha,
    read_matrix,
)
from .shape_records import read_filter_list
from .tags import iter_tags


class DisplayListParser:
    """Parse SWF timelines into passive display-list model objects."""

    def __init__(self, allocate_placement_instance: Callable[[], int]) -> None:
        self._allocate_placement_instance = allocate_placement_instance

    def parse_sprite(self, body: bytes) -> SpriteDefinition:
        reader = BitReader(body)
        character_id = reader.ui16()
        declared_frame_count = reader.ui16()
        frames, labels = self.parse_timeline(body[reader.byte_pos :])
        if len(frames) != declared_frame_count:
            raise ConversionError(
                f"Sprite {character_id} declares {declared_frame_count} frames, parsed {len(frames)}."
            )
        return SpriteDefinition(character_id, frames, labels)

    def parse_button_2(self, body: bytes) -> SpriteDefinition:
        """Represent a visual DefineButton2 as its normal/up display list.

        Monster artwork contains no button actions or state-driven interaction;
        these definitions are used as convenient static vector containers. We
        still read their per-record transforms and color transforms so a
        reachable Button2 cannot disappear from the result.
        """
        reader = BitReader(body)
        character_id = reader.ui16()
        reader.ui8()  # TrackAsMenu / reserved.
        reader.ui16()  # ActionOffset; actions are intentionally irrelevant here.
        states: dict[str, dict[int, Placement]] = {"up": {}, "over": {}, "down": {}}
        while reader.byte_pos < len(body):
            flags = reader.ui8()
            if flags == 0:
                break
            has_blend_mode = bool(flags & 0x20)
            has_filter_list = bool(flags & 0x10)
            state_up = bool(flags & 0x01)
            state_over = bool(flags & 0x02)
            state_down = bool(flags & 0x04)
            child_id = reader.ui16()
            depth = reader.ui16()
            matrix = read_matrix(reader)
            color_transform = read_cxform_with_alpha(reader)
            filters = read_filter_list(reader) if has_filter_list else ()
            blend_mode = reader.ui8() if has_blend_mode else 0
            placement = Placement(
                child_id,
                matrix,
                color_transform,
                0,
                filters,
                self._allocate_placement_instance(),
                blend_mode=blend_mode,
            )
            if state_up:
                states["up"][depth] = placement
            if state_over:
                states["over"][depth] = placement
            if state_down:
                states["down"][depth] = placement
        # Prefer the normal state, then a visible fallback. Do not consume the
        # optional action records after the zero ButtonRecord terminator.
        display_list = states["up"] or states["over"] or states["down"]
        return SpriteDefinition(character_id, [display_list], {})

    def parse_timeline(self, body: bytes) -> tuple[list[dict[int, Placement]], dict[str, int]]:
        display_list: dict[int, Placement] = {}
        frames: list[dict[int, Placement]] = []
        labels: dict[str, int] = {}
        for tag, tag_body in iter_tags(body):
            if tag == 26:
                self.place_object_2(tag_body, display_list)
            elif tag == 70:
                self.place_object_3(tag_body, display_list)
            elif tag == 28:
                if len(tag_body) != 2:
                    raise ConversionError("Malformed RemoveObject2 tag.")
                depth = struct.unpack_from("<H", tag_body)[0]
                display_list.pop(depth, None)
            elif tag == 1:
                frames.append(dict(display_list))
            elif tag == 43:
                label = tag_body.split(b"\0", 1)[0].decode("utf-8", errors="replace")
                labels[label] = len(frames)
            elif tag == 0:
                break
            else:
                raise ConversionError(f"Unsupported timeline tag {tag}; refusing to alter the artwork silently.")
        return frames, labels

    def place_object_2(self, body: bytes, display_list: dict[int, Placement]) -> None:
        reader = BitReader(body)
        flags = reader.ui8()
        depth = reader.ui16()
        has_clip_actions = bool(flags & 0x80)
        has_clip_depth = bool(flags & 0x40)
        has_name = bool(flags & 0x20)
        has_ratio = bool(flags & 0x10)
        has_color = bool(flags & 0x08)
        has_matrix = bool(flags & 0x04)
        has_character = bool(flags & 0x02)
        move = bool(flags & 0x01)
        character_id = reader.ui16() if has_character else None
        matrix = read_matrix(reader) if has_matrix else None
        color_transform = read_cxform_with_alpha(reader) if has_color else None
        if has_ratio:
            reader.ui16()
        name = reader.c_string() if has_name else None
        clip_depth = reader.ui16() if has_clip_depth else None
        if has_clip_actions:
            raise ConversionError("Clip actions are intentionally unsupported by this prototype.")
        if reader.byte_pos != len(body):
            raise ConversionError("Unexpected bytes in PlaceObject2 tag.")

        previous = display_list.get(depth)
        if move:
            if previous is None and character_id is None:
                raise ConversionError(f"PlaceObject2 moves unknown depth {depth}.")
            placement = previous or Placement(
                character_id or 0, instance_id=self._allocate_placement_instance()
            )
            if character_id is not None:
                # Move+HasCharacter is a replacement, even when the library
                # character ID happens to be unchanged. It starts a fresh
                # MovieClip clock and must not share track identity with the
                # object that previously occupied this depth.
                placement = replace(
                    placement,
                    character_id=character_id,
                    instance_id=self._allocate_placement_instance(),
                )
            if matrix is not None:
                placement = replace(placement, matrix=matrix)
            if color_transform is not None:
                placement = replace(placement, color_transform=color_transform)
            if clip_depth is not None:
                placement = replace(placement, clip_depth=clip_depth)
        else:
            if character_id is None:
                raise ConversionError("PlaceObject2 without Move must specify a character.")
            placement = Placement(
                character_id,
                matrix or IDENTITY,
                color_transform,
                clip_depth or 0,
                (),
                self._allocate_placement_instance(),
            )
        if has_name:
            placement = replace(placement, name=name)
        display_list[depth] = placement

    def place_object_3(self, body: bytes, display_list: dict[int, Placement]) -> None:
        """Read the PlaceObject3 fields exercised by the source SWFs.

        PlaceObject3 keeps PlaceObject2's first flags byte and adds an optional
        FILTERLIST. The corpus uses exactly this extension (Blur/Glow) and no
        blend modes, cache hints, class names, or clip actions.
        """
        reader = BitReader(body)
        flags = reader.ui8()
        flags2 = reader.ui8()
        depth = reader.ui16()
        has_clip_actions = bool(flags & 0x80)
        has_clip_depth = bool(flags & 0x40)
        has_name = bool(flags & 0x20)
        has_ratio = bool(flags & 0x10)
        has_color = bool(flags & 0x08)
        has_matrix = bool(flags & 0x04)
        has_character = bool(flags & 0x02)
        move = bool(flags & 0x01)
        has_filter_list = bool(flags2 & 0x01)
        has_blend_mode = bool(flags2 & 0x02)
        has_cache_as_bitmap = bool(flags2 & 0x04)
        has_class_name = bool(flags2 & 0x08)
        has_image = bool(flags2 & 0x10)
        has_visible = bool(flags2 & 0x20)
        has_opaque_background = bool(flags2 & 0x40)
        if flags2 & 0x80:
            raise ConversionError("PlaceObject3 has unknown reserved flags.")
        if has_class_name or (has_image and has_character):
            reader.c_string()
        character_id = reader.ui16() if has_character else None
        matrix = read_matrix(reader) if has_matrix else None
        color_transform = read_cxform_with_alpha(reader) if has_color else None
        if has_ratio:
            reader.ui16()
        name = reader.c_string() if has_name else None
        clip_depth = reader.ui16() if has_clip_depth else None
        filters = read_filter_list(reader) if has_filter_list else None
        blend_mode = reader.ui8() if has_blend_mode else None
        if has_cache_as_bitmap:
            reader.ui8()
        if has_visible:
            reader.ui8()
        if has_opaque_background:
            read_color(reader, True)
        if has_clip_actions:
            raise ConversionError("Clip actions are intentionally unsupported by this prototype.")
        if reader.byte_pos != len(body):
            raise ConversionError("Unexpected bytes in PlaceObject3 tag.")

        previous = display_list.get(depth)
        if move:
            if previous is None and character_id is None:
                raise ConversionError(f"PlaceObject3 moves unknown depth {depth}.")
            placement = previous or Placement(
                character_id or 0, instance_id=self._allocate_placement_instance()
            )
            if character_id is not None:
                placement = replace(
                    placement,
                    character_id=character_id,
                    instance_id=self._allocate_placement_instance(),
                )
            if matrix is not None:
                placement = replace(placement, matrix=matrix)
            if color_transform is not None:
                placement = replace(placement, color_transform=color_transform)
            if clip_depth is not None:
                placement = replace(placement, clip_depth=clip_depth)
            if filters is not None:
                placement = replace(placement, filters=filters)
            if blend_mode is not None:
                placement = replace(placement, blend_mode=blend_mode)
        else:
            if character_id is None:
                raise ConversionError("PlaceObject3 without Move must specify a character.")
            placement = Placement(
                character_id,
                matrix or IDENTITY,
                color_transform,
                clip_depth or 0,
                filters or (),
                self._allocate_placement_instance(),
                blend_mode=blend_mode or 0,
            )
        if has_name:
            placement = replace(placement, name=name)
        display_list[depth] = placement
