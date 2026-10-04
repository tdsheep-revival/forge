"""SWF tag framing helpers."""

import struct
from collections.abc import Iterator

from framewright.core.errors import ConversionError


def iter_tags(data: bytes, offset: int = 0) -> Iterator[tuple[int, bytes]]:
    cursor = offset
    while cursor < len(data):
        if cursor + 2 > len(data):
            raise ConversionError("Truncated SWF tag header.")
        header = struct.unpack_from("<H", data, cursor)[0]
        cursor += 2
        tag = header >> 6
        length = header & 0x3F
        if length == 0x3F:
            if cursor + 4 > len(data):
                raise ConversionError("Truncated long SWF tag header.")
            length = struct.unpack_from("<I", data, cursor)[0]
            cursor += 4
        if cursor + length > len(data):
            raise ConversionError(f"Truncated SWF tag {tag}.")
        body = data[cursor : cursor + length]
        cursor += length
        yield tag, body
        if tag == 0:
            return
