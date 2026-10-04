"""Low-level SWF bitstream and scalar readers."""

import struct

from framewright.core.errors import ConversionError
from framewright.core.geometry import FIXED_16, TWIPS_PER_PIXEL, Matrix, Rect
from framewright.core.models import Color


class BitReader:
    def __init__(self, data: bytes, offset: int = 0):
        self.data = data
        self.bit_pos = offset * 8

    @property
    def byte_pos(self) -> int:
        return (self.bit_pos + 7) // 8

    def align(self) -> None:
        self.bit_pos = self.byte_pos * 8

    def _need(self, count: int) -> None:
        if self.bit_pos + count > len(self.data) * 8:
            raise ConversionError("Unexpected end of SWF bit stream.")

    def ubits(self, count: int) -> int:
        self._need(count)
        value = 0
        for _ in range(count):
            byte = self.data[self.bit_pos // 8]
            value = (value << 1) | ((byte >> (7 - (self.bit_pos % 8))) & 1)
            self.bit_pos += 1
        return value

    def sbits(self, count: int) -> int:
        if count == 0:
            return 0
        value = self.ubits(count)
        return value - (1 << count) if value & (1 << (count - 1)) else value

    def ui8(self) -> int:
        self.align()
        if self.byte_pos >= len(self.data):
            raise ConversionError("Unexpected end of SWF byte stream.")
        value = self.data[self.byte_pos]
        self.bit_pos += 8
        return value

    def ui16(self) -> int:
        self.align()
        offset = self.byte_pos
        if offset + 2 > len(self.data):
            raise ConversionError("Unexpected end of SWF UI16.")
        self.bit_pos += 16
        return struct.unpack_from("<H", self.data, offset)[0]

    def si16(self) -> int:
        self.align()
        offset = self.byte_pos
        if offset + 2 > len(self.data):
            raise ConversionError("Unexpected end of SWF SI16.")
        self.bit_pos += 16
        return struct.unpack_from("<h", self.data, offset)[0]

    def ui32(self) -> int:
        self.align()
        offset = self.byte_pos
        if offset + 4 > len(self.data):
            raise ConversionError("Unexpected end of SWF UI32.")
        self.bit_pos += 32
        return struct.unpack_from("<I", self.data, offset)[0]

    def si32(self) -> int:
        self.align()
        offset = self.byte_pos
        if offset + 4 > len(self.data):
            raise ConversionError("Unexpected end of SWF SI32.")
        self.bit_pos += 32
        return struct.unpack_from("<i", self.data, offset)[0]

    def f32(self) -> float:
        self.align()
        offset = self.byte_pos
        if offset + 4 > len(self.data):
            raise ConversionError("Unexpected end of SWF FLOAT32.")
        self.bit_pos += 32
        return struct.unpack_from("<f", self.data, offset)[0]

    def bytes(self, count: int) -> bytes:
        self.align()
        offset = self.byte_pos
        if offset + count > len(self.data):
            raise ConversionError("Unexpected end of SWF byte array.")
        self.bit_pos += count * 8
        return self.data[offset : offset + count]

    def c_string(self) -> str:
        self.align()
        start = self.byte_pos
        try:
            end = self.data.index(0, start)
        except ValueError as error:
            raise ConversionError("Unterminated SWF string.") from error
        self.bit_pos = (end + 1) * 8
        return self.data[start:end].decode("utf-8", errors="replace")


def read_rect(reader: BitReader) -> Rect:
    bits = reader.ubits(5)
    values = [reader.sbits(bits) / TWIPS_PER_PIXEL for _ in range(4)]
    reader.align()
    return Rect(values[0], values[2], values[1], values[3])


def read_matrix(reader: BitReader) -> Matrix:
    scale_x = 1.0
    scale_y = 1.0
    rotate_skew_0 = 0.0
    rotate_skew_1 = 0.0
    if reader.ubits(1):
        bits = reader.ubits(5)
        scale_x = reader.sbits(bits) / FIXED_16
        scale_y = reader.sbits(bits) / FIXED_16
    if reader.ubits(1):
        bits = reader.ubits(5)
        rotate_skew_0 = reader.sbits(bits) / FIXED_16
        rotate_skew_1 = reader.sbits(bits) / FIXED_16
    bits = reader.ubits(5)
    tx = reader.sbits(bits) / TWIPS_PER_PIXEL
    ty = reader.sbits(bits) / TWIPS_PER_PIXEL
    reader.align()
    # SWF's serialized RotateSkew0 is the lower-left coefficient (Godot's
    # x-axis y component / SVG's ``b``), while RotateSkew1 is the upper-right
    # coefficient (Godot's y-axis x component / SVG's ``c``).  Swapping these
    # mirrors every authored rotation across the diagonal: translations still
    # look plausible, but limbs rotate around their registration point in the
    # opposite direction.
    return Matrix(scale_x, rotate_skew_0, rotate_skew_1, scale_y, tx, ty)


def read_color(reader: BitReader, has_alpha: bool) -> Color:
    values = reader.bytes(4 if has_alpha else 3)
    return Color(values[0], values[1], values[2], values[3] if has_alpha else 255)


def read_cxform_with_alpha(reader: BitReader) -> tuple[float, ...]:
    has_add = reader.ubits(1)
    has_mult = reader.ubits(1)
    bits = reader.ubits(4)
    multipliers = [reader.sbits(bits) / 256.0 for _ in range(4)] if has_mult else [1.0] * 4
    additions = [reader.sbits(bits) for _ in range(4)] if has_add else [0.0] * 4
    reader.align()
    return tuple(multipliers + additions)

def read_fixed(reader: BitReader) -> float:
    return reader.si32() / FIXED_16
