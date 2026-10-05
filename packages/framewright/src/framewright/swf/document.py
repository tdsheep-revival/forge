"""SWF document loader and definition registry."""

import struct
import zlib
from collections import Counter
from pathlib import Path

from framewright.core.errors import ConversionError
from framewright.core.geometry import Rect
from framewright.core.models import (
    Color,
    FontDefinition,
    ShapeDefinition,
    SpriteDefinition,
    TextDefinition,
)

from .bitstream import BitReader, read_rect
from .display_list import DisplayListParser
from .shape_records import parse_shape
from .tags import iter_tags
from .text import parse_edit_text, parse_font


class SwfDocument:
    """Parsed SWF definitions and source metadata used by the consumer."""

    def __init__(self, source_path: Path):
        self.source_path = source_path
        self.shapes: dict[int, ShapeDefinition] = {}
        self.sprites: dict[int, SpriteDefinition] = {}
        self.fonts: dict[int, FontDefinition] = {}
        self.texts: dict[int, TextDefinition] = {}
        self.exports: dict[str, int] = {}
        self.tag_counts: Counter[int] = Counter()
        self.ignored_tags: Counter[int] = Counter()
        # Retain only the tiny byte-level signal needed to recognise the
        # standard Adobe Animate terminal move-loop frame script. AS3 is not
        # executed or otherwise interpreted by this display-list converter.
        self.doabc_bodies: list[bytes] = []
        self._map_clip_rects = {}
        self.stage = Rect(0.0, 0.0, 0.0, 0.0)
        self.frame_rate = 0.0
        self.main_frame_count = 0
        self.version = 0
        self.compressed_size = 0
        self.uncompressed_size = 0
        self._next_placement_instance = 1
        self.display_list = DisplayListParser(self._allocate_placement_instance)

    @property
    def map_clip_rect(self):
        """MapMc's source-defined local viewport, parsed without running AS3."""
        export_name = next(iter(self.exports)) if len(self.exports) == 1 else self.source_path.stem
        return self.map_clip_rect_for(export_name)

    def map_clip_rect_for(self, export_name: str):
        """Read this export's frame1 bounds from its MapMc subclass script."""
        if export_name not in self._map_clip_rects:
            from .abc import mapmc_clip_rect

            self._map_clip_rects[export_name] = mapmc_clip_rect(self.doabc_bodies, export_name)
        return self._map_clip_rects[export_name]

    def _allocate_placement_instance(self) -> int:
        instance_id = self._next_placement_instance
        self._next_placement_instance += 1
        return instance_id

    @classmethod
    def load(cls, source_path: Path) -> SwfDocument:
        document = cls(source_path)
        compressed = source_path.read_bytes()
        if len(compressed) < 8:
            raise ConversionError("File is too small to be a SWF.")
        signature = compressed[:3]
        if signature == b"CWS":
            data = compressed[:8] + zlib.decompress(compressed[8:])
        elif signature == b"FWS":
            data = compressed
        elif signature == b"ZWS":
            raise ConversionError("LZMA-compressed ZWS is not supported by this converter.")
        else:
            raise ConversionError("Input is not an FWS/CWS SWF.")
        document.compressed_size = len(compressed)
        document.uncompressed_size = len(data)
        document.version = data[3]
        declared_length = struct.unpack_from("<I", data, 4)[0]
        if declared_length != len(data):
            raise ConversionError(
                f"SWF length mismatch: header says {declared_length}, decoded length is {len(data)}."
            )
        header = BitReader(data, 8)
        document.stage = read_rect(header)
        document.frame_rate = header.ui16() / 256.0
        document.main_frame_count = header.ui16()
        for tag, body in iter_tags(data, header.byte_pos):
            document.tag_counts[tag] += 1
            document._parse_definition_tag(tag, body)
        return document

    def _parse_definition_tag(self, tag: int, body: bytes) -> None:
        if tag in (2, 22, 32, 83):
            shape = parse_shape(tag, body)
            self.shapes[shape.character_id] = shape
        elif tag == 39:
            sprite = self.display_list.parse_sprite(body)
            self.sprites[sprite.character_id] = sprite
        elif tag == 34:
            # The only reachable Button2s in the corpus are visual, actionless
            # button symbols. Their up state is just another static subtree.
            button = self.display_list.parse_button_2(body)
            self.sprites[button.character_id] = button
        elif tag in (48, 75):
            font = parse_font(tag, body)
            self.fonts[font.character_id] = font
        elif tag == 37:
            text = parse_edit_text(body)
            self.texts[text.character_id] = text
        elif tag in (11, 33):
            # Static text is intentionally omitted from conversion too. Retain
            # its identity so display-list references can be skipped without
            # decoding or rendering glyph runs and their font dependencies.
            reader = BitReader(body)
            character_id = reader.ui16()
            self.texts[character_id] = TextDefinition(
                character_id, read_rect(reader), None, 0, Color(0, 0, 0), '', 0,
            )
        elif tag == 88:
            reader = BitReader(body)
            character_id = reader.ui16()
            name = reader.c_string()
            if reader.byte_pos < len(body):
                reader.c_string()  # Copyright metadata.
            if character_id in self.fonts:
                self.fonts[character_id].name = name
        elif tag in (46, 84):
            # A PlaceObject ratio is meaningful only for a morph definition.
            # The monster corpus has none, but reject a future source rather
            # than silently treating a morph as an ordinary static symbol.
            raise ConversionError("DefineMorphShape is not supported by the symbol-track converter.")
        elif tag == 76:
            self._parse_symbol_class(body)
        elif tag == 82:
            self.doabc_bodies.append(body)
            self.ignored_tags[tag] += 1
        elif tag in (0, 1, 9, 69, 73, 77, 86):
            # Stage metadata / Animate AS3 boilerplate are not part of a
            # graphical MovieClip's display-list animation.
            self.ignored_tags[tag] += 1
        else:
            self.ignored_tags[tag] += 1

    def has_animate_terminal_move_loop_script(self, terminal_frame_number: int) -> bool:
        """Recognise Animate's generated ``frame<N>`` move-loop boilerplate.

        Timeline indexes are zero-based, while Animate names the method for
        its final visible/control tick with the one-based frame number. This
        deliberately requires all loop-signature byte strings in the same
        DoABC payload, so an unrelated ``frame<N>`` identifier cannot opt a
        clip into control-frame omission.
        """
        if terminal_frame_number <= 0:
            return False
        terminal_method = f"frame{terminal_frame_number}".encode("ascii")
        return any(
            b"addFrameScript" in body
            and b"gotoAndPlay" in body
            and b"move" in body
            and terminal_method in body
            for body in self.doabc_bodies
        )

    def _parse_symbol_class(self, body: bytes) -> None:
        reader = BitReader(body)
        count = reader.ui16()
        for _ in range(count):
            character_id = reader.ui16()
            name = reader.c_string()
            self.exports[name] = character_id

    def definition(self, character_id: int) -> ShapeDefinition | SpriteDefinition | TextDefinition:
        if character_id in self.shapes:
            return self.shapes[character_id]
        if character_id in self.sprites:
            return self.sprites[character_id]
        if character_id in self.texts:
            return self.texts[character_id]
        raise ConversionError(f"Character {character_id} is referenced but has no definition.")
