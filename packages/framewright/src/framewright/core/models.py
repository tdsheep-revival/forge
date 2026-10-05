"""Passive visual and timeline model types."""

from dataclasses import dataclass

from .geometry import IDENTITY, Matrix, Rect, fmt


@dataclass(frozen=True)
class Color:
    r: int
    g: int
    b: int
    a: int = 255

    def hex(self) -> str:
        return f"#{self.r:02x}{self.g:02x}{self.b:02x}"

    def opacity_attr(self, attr: str) -> str:
        if self.a == 255:
            return ""
        return f' {attr}-opacity="{fmt(self.a / 255.0)}"'


@dataclass(frozen=True)
class GradientRecord:
    ratio: int
    color: Color


@dataclass(frozen=True)
class FillStyle:
    kind: str
    color: Color | None = None
    matrix: Matrix | None = None
    records: tuple[GradientRecord, ...] = ()
    focal_point: float = 0.0


@dataclass(frozen=True)
class LineStyle:
    width: float
    color: Color | None = None
    fill: FillStyle | None = None
    start_cap: int = 0
    end_cap: int = 0
    join: int = 0
    miter_limit: float = 3.0
    no_h_scale: bool = False
    no_v_scale: bool = False


Point = tuple[int, int]  # Stored as exact twip coordinates while tracing edges.


@dataclass(frozen=True)
class Segment:
    start: Point
    end: Point
    control: Point | None = None

    def reversed(self) -> Segment:
        return Segment(self.end, self.start, self.control)


@dataclass
class ShapeDefinition:
    character_id: int
    bounds: Rect
    fills: list[FillStyle | None]
    lines: list[LineStyle | None]
    fill_segments: dict[int, list[Segment]]
    line_segments: dict[int, list[Segment]]
    # Cumulative fill/line style counts at each StateNewStyles boundary.
    # Paint fills then strokes within each layer, before the next layer.
    paint_layers: tuple[tuple[int, int], ...] = ()


@dataclass(frozen=True)
class Placement:
    character_id: int
    matrix: Matrix = IDENTITY
    color_transform: tuple[float, ...] | None = None
    clip_depth: int = 0
    filters: tuple[VisualFilter, ...] = ()
    # A fresh PlaceObject at an already occupied depth is a new MovieClip
    # instance even when it happens to reference the same library character.
    # Keep that distinction while flattening nested timelines, so its frame
    # clock starts at zero instead of inheriting the replaced instance's age.
    instance_id: int = 0
    # Source instance name, distinct from the library/export name.
    name: str | None = None
    # SWF BlendMode enum. 0 is normal; non-normal modes require a backdrop.
    blend_mode: int = 0


@dataclass
class SpriteDefinition:
    character_id: int
    frames: list[dict[int, Placement]]
    labels: dict[str, int]
    # A source format may assign a nested clip a different clock. None means
    # that the parent document rate is used.
    frame_rate: float | None = None


@dataclass
class FontDefinition:
    character_id: int
    name: str
    codes: list[int]
    glyphs: list[ShapeDefinition]
    advances: list[int]
    ascent: int = 0
    descent: int = 0
    leading: int = 0
    is_font3: bool = False
    bold: bool = False
    italic: bool = False


@dataclass
class TextDefinition:
    character_id: int
    bounds: Rect
    font_id: int | None
    font_height: int
    color: Color
    initial_text: str
    flags: int
    align: int = 0
    left_margin: int = 0
    right_margin: int = 0
    indent: int = 0
    leading: int = 0


@dataclass(frozen=True)
class ActionRange:
    """One labelled action span in a directional MovieClip timeline."""

    action: str
    source_label: str
    start: int
    end: int




@dataclass(frozen=True)
class VisualFilter:
    """The supported Flash visual filter representation."""
    kind: str
    blur_x: float
    blur_y: float
    color: Color | None = None
    strength: float = 1.0
    inner: bool = False
    knockout: bool = False
    passes: int = 1
    angle: float = 0.0
    distance: float = 0.0
    color_matrix: tuple[float, ...] = ()
    matrix_x: int = 0
    matrix_y: int = 0
    kernel: tuple[float, ...] = ()
    divisor: float = 1.0
    bias: float = 0.0
    default_color: Color | None = None
    clamp: bool = False
    preserve_alpha: bool = False
