"""Read per-map bounds from the SWF's root-frame ActionScript assignments.

This is intentionally a narrow metadata reader, not an ActionScript
interpreter. It reads the root map class's literal assignments to the inherited
MapMc ``startX``, ``startY``, ``endX``, and ``endY`` fields from frame1.
"""

import math
import struct

from framewright.core.errors import ConversionError
from framewright.core.geometry import Rect


class _Reader:
    def __init__(self, data: bytes):
        self.data = data
        self.position = 0

    def _take(self, size: int) -> bytes:
        end = self.position + size
        if size < 0 or end > len(self.data):
            raise ConversionError("Truncated ActionScript bytecode while reading MapMc bounds.")
        value = self.data[self.position:end]
        self.position = end
        return value

    def u8(self) -> int:
        return self._take(1)[0]

    def u16(self) -> int:
        return struct.unpack("<H", self._take(2))[0]

    def u30(self) -> int:
        value = 0
        shift = 0
        for _ in range(5):
            byte = self.u8()
            value |= (byte & 0x7F) << shift
            if byte < 0x80:
                if value > 0x3FFFFFFF:
                    break
                return value
            shift += 7
        raise ConversionError("Invalid U30 value in ActionScript bytecode.")

    def s32(self) -> int:
        value = 0
        shift = 0
        for _ in range(5):
            byte = self.u8()
            value |= (byte & 0x7F) << shift
            shift += 7
            if byte < 0x80:
                if byte & 0x40:
                    value |= -(1 << shift)
                return value
        raise ConversionError("Invalid S32 value in ActionScript bytecode.")

    def string(self) -> str:
        size = self.u30()
        return self._take(size).decode("utf-8", "replace")


def _skip_traits(reader: _Reader):
    traits = []
    for _ in range(reader.u30()):
        name = reader.u30()
        attributes = reader.u8()
        kind = attributes & 0x0F
        data = {}
        if kind in (0, 6):  # slot / const
            data = {"slot": reader.u30(), "type": reader.u30(), "value": reader.u30()}
            if data["value"]:
                data["value_kind"] = reader.u8()
        elif kind in (1, 2, 3):  # method / getter / setter
            data = {"dispatch": reader.u30(), "method": reader.u30()}
        elif kind == 4:  # class
            data = {"slot": reader.u30(), "class": reader.u30()}
        elif kind == 5:  # function
            data = {"slot": reader.u30(), "function": reader.u30()}
        else:
            raise ConversionError(f"Unsupported ABC trait kind {kind} in MapMc metadata.")
        if attributes & 0x40:
            for _ in range(reader.u30()):
                reader.u30()
        traits.append((name, kind, data))
    return traits


def _parse_abc(data: bytes):
    reader = _Reader(data)
    reader.u16()  # minor version
    reader.u16()  # major version

    integers = [0]
    for _ in range(1, reader.u30()):
        integers.append(reader.s32())
    unsigned = [0]
    for _ in range(1, reader.u30()):
        unsigned.append(reader.u30())
    doubles = [0.0]
    for _ in range(1, reader.u30()):
        doubles.append(struct.unpack("<d", reader._take(8))[0])
    strings = [""]
    for _ in range(1, reader.u30()):
        strings.append(reader.string())
    namespaces = [None]
    for _ in range(1, reader.u30()):
        namespaces.append((reader.u8(), reader.u30()))
    for _ in range(1, reader.u30()):  # namespace sets
        for _ in range(reader.u30()):
            reader.u30()

    multinames = [None]
    for _ in range(1, reader.u30()):
        kind = reader.u8()
        if kind in (0x07, 0x0D):  # QName / QNameA
            multinames.append((kind, reader.u30(), reader.u30()))
        elif kind in (0x0F, 0x10):  # RTQName / RTQNameA
            multinames.append((kind, reader.u30()))
        elif kind in (0x11, 0x12):  # RTQNameL / RTQNameLA
            multinames.append((kind,))
        elif kind in (0x09, 0x0E):  # Multiname / MultinameA
            multinames.append((kind, reader.u30(), reader.u30()))
        elif kind in (0x1B, 0x1C):  # MultinameL / MultinameLA
            multinames.append((kind, reader.u30()))
        elif kind == 0x1D:  # TypeName
            base = reader.u30()
            multinames.append((kind, base, tuple(reader.u30() for _ in range(reader.u30()))))
        else:
            raise ConversionError(f"Unsupported ABC multiname kind {kind} in MapMc metadata.")

    def multiname_parts(index: int) -> tuple[str, str]:
        if index <= 0 or index >= len(multinames):
            return "", ""
        entry = multinames[index]
        if entry[0] in (0x07, 0x0D):
            namespace = namespaces[entry[1]]
            namespace_name = strings[namespace[1]] if namespace and namespace[1] < len(strings) else ""
            local_name = strings[entry[2]] if entry[2] < len(strings) else ""
            return namespace_name, local_name
        if entry[0] in (0x09, 0x0E, 0x0F, 0x10):
            name_index = entry[1]
            return "", strings[name_index] if name_index < len(strings) else ""
        return "", ""

    for _ in range(reader.u30()):  # method_info
        parameter_count = reader.u30()
        reader.u30()  # return type
        for _ in range(parameter_count):
            reader.u30()
        reader.u30()  # method name
        flags = reader.u8()
        if flags & 0x08:
            for _ in range(reader.u30()):
                reader.u30()
                reader.u8()
        if flags & 0x80:
            for _ in range(parameter_count):
                reader.u30()
    for _ in range(reader.u30()):  # metadata_info
        reader.u30()
        count = reader.u30()
        for _ in range(count * 2):
            reader.u30()

    instances = []
    for _ in range(reader.u30()):  # instance_info
        name = reader.u30()
        superclass = reader.u30()
        flags = reader.u8()
        if flags & 0x08:
            reader.u30()  # protected namespace
        for _ in range(reader.u30()):
            reader.u30()  # interfaces
        reader.u30()  # instance initializer
        instances.append((name, superclass, _skip_traits(reader)))

    classes = []
    for _ in instances:  # class_info, parallel to instance_info
        reader.u30()  # class initializer
        classes.append(_skip_traits(reader))

    scripts = []
    for _ in range(reader.u30()):  # script_info
        initializer = reader.u30()
        scripts.append((initializer, _skip_traits(reader)))

    method_bodies = {}
    for _ in range(reader.u30()):  # method_body_info
        method = reader.u30()
        reader.u30()  # max stack
        reader.u30()  # local count
        reader.u30()  # initial scope depth
        reader.u30()  # max scope depth
        code_length = reader.u30()
        method_bodies[method] = reader._take(code_length)
        for _ in range(reader.u30()):  # exception_info
            for _ in range(5):
                reader.u30()
        _skip_traits(reader)  # activation traits

    return (strings, namespaces, multinames, integers, unsigned, doubles,
            instances, classes, scripts, method_bodies, multiname_parts)


def _frame1_bounds(code: bytes, local_name, integers, unsigned, doubles) -> dict[str, float]:
    """Read only literal ``this.<bound> = value`` pairs at the start of frame1."""
    reader = _Reader(code)
    values = {}
    while reader.position < len(code) and len(values) < 4:
        opcode = reader.u8()
        if opcode in (0xD0, 0x30):  # getlocal0 / pushscope
            continue
        if opcode not in (0x5D, 0x5E):  # findpropstrict / findproperty
            break
        property_name = local_name(reader.u30())
        push = reader.u8()
        if push == 0x24:  # pushbyte, signed 8-bit immediate
            immediate = reader.u8()
            value = float(immediate if immediate < 0x80 else immediate - 0x100)
        elif push == 0x25:  # pushshort, U30-encoded 16-bit immediate
            immediate = reader.u30()
            value = float(immediate if immediate < 0x8000 else immediate - 0x10000)
        elif push in (0x2D, 0x2E, 0x2F):  # pushint / pushuint / pushdouble
            index = reader.u30()
            pool = {0x2D: integers, 0x2E: unsigned, 0x2F: doubles}[push]
            if index <= 0 or index >= len(pool):
                break
            value = float(pool[index])
        else:
            break
        store = reader.u8()
        if store not in (0x61, 0x68):  # setproperty / initproperty
            break
        stored_name = local_name(reader.u30())
        if stored_name != property_name:
            break
        if property_name in ("startX", "startY", "endX", "endY"):
            values[property_name] = value
    return values


def mapmc_clip_rect(doabc_bodies: list[bytes], export_name: str) -> Rect | None:
    """Return the selected MapMc subclass's frame1 ``[0,endX] × [0,endY]``."""
    for body in doabc_bodies:
        if len(body) < 6:
            continue
        # DoABC = flags, null-terminated ABC name, ABC payload. Never execute it.
        abc_name_end = body.find(b"\0", 4)
        if abc_name_end < 0:
            continue
        parsed = _parse_abc(body[abc_name_end + 1:])
        (_, _, _, integers, unsigned, doubles, instances, _, _, method_bodies, name_of) = parsed
        for class_name, superclass, traits in instances:
            _, local_name = name_of(class_name)
            _, superclass_name = name_of(superclass)
            if local_name != export_name or superclass_name != "MapMc":
                continue
            frame1 = None
            for trait_name, kind, data in traits:
                _, local_trait_name = name_of(trait_name)
                if local_trait_name == "frame1" and kind in (1, 2, 3):
                    frame1 = method_bodies.get(data["method"])
                    break
            if frame1 is None:
                raise ConversionError(f"Map root script {export_name}.frame1 is missing.")
            values = _frame1_bounds(
                frame1, lambda index, name_of=name_of: name_of(index)[1], integers, unsigned, doubles
            )
            end_x, end_y = values.get("endX"), values.get("endY")
            if (len(values) < 4 or end_x is None or end_y is None or not math.isfinite(end_x) or not math.isfinite(end_y)
                    or end_x <= 0 or end_y <= 0):
                raise ConversionError(f"Map root script {export_name}.frame1 must assign positive literal bounds to MapMc.")
            return Rect(0.0, 0.0, end_x, end_y)
    return None
