"""Affine geometry and stable numeric formatting for vector animation."""

import math
from dataclasses import dataclass

TWIPS_PER_PIXEL = 20.0
FIXED_16 = 65536.0
EPSILON = 1e-7

def fmt(value: float) -> str:
    """Stable, small decimal text suitable for SVG and JSON-like output."""
    if abs(value) < EPSILON:
        value = 0.0
    text = f"{value:.5f}".rstrip("0").rstrip(".")
    return text if text and text != "-0" else "0"


def number(value: float) -> float:
    """Round transform data enough to keep the generated JSON legible."""
    return round(value, 6)


@dataclass(frozen=True)
class Matrix:
    # Flash/SVG convention: x' = a*x + c*y + tx, y' = b*x + d*y + ty.
    a: float = 1.0
    b: float = 0.0
    c: float = 0.0
    d: float = 1.0
    tx: float = 0.0
    ty: float = 0.0

    def multiply(self, child: Matrix) -> Matrix:
        """Return self(child(point))."""
        return Matrix(
            self.a * child.a + self.c * child.b,
            self.b * child.a + self.d * child.b,
            self.a * child.c + self.c * child.d,
            self.b * child.c + self.d * child.d,
            self.a * child.tx + self.c * child.ty + self.tx,
            self.b * child.tx + self.d * child.ty + self.ty,
        )

    def point(self, point: tuple[float, float]) -> tuple[float, float]:
        x, y = point
        return (self.a * x + self.c * y + self.tx, self.b * x + self.d * y + self.ty)

    def svg(self) -> str:
        return f"matrix({fmt(self.a)} {fmt(self.b)} {fmt(self.c)} {fmt(self.d)} {fmt(self.tx)} {fmt(self.ty)})"

    def json(self) -> list[float]:
        return [number(value) for value in (self.a, self.b, self.c, self.d, self.tx, self.ty)]


IDENTITY = Matrix()


def matrix_scale_components(matrix: Matrix) -> tuple[float, float]:
    """Return the signed scale components used by the runtime decomposition.

    Flash matrices can include rotation, skew, and reflection, so the raw
    ``a``/``d`` slots are not a reliable scale readout.  This mirrors the
    runtime's decomposition: X scale is non-negative and Y carries reflection
    through its sign.
    """
    scale_x = math.hypot(matrix.a, matrix.b)
    if scale_x < EPSILON:
        return (0.0, math.hypot(matrix.c, matrix.d))
    determinant = matrix.a * matrix.d - matrix.b * matrix.c
    return (scale_x, determinant / scale_x)


def matrix_without_scale(matrix: Matrix) -> Matrix:
    """Preserve registration/rotation/skew while normalising root scale.

    The preview exposes this as an inspection choice for the rare authored
    root wrappers with a non-unit scale.  It intentionally does *not* reset
    their translation: that translation is part of Flash registration.
    """
    scale_x, scale_y = matrix_scale_components(matrix)
    if scale_x < EPSILON or abs(scale_y) < EPSILON:
        # A degenerate root cannot be normalised without inventing an
        # orientation. Keep it authored; the runtime will report its scale.
        return matrix
    rotation = math.atan2(matrix.b, matrix.a)
    shear = (matrix.a * matrix.c + matrix.b * matrix.d) / (scale_x * scale_y)
    unit_y = -1.0 if scale_y < 0.0 else 1.0
    cosine = math.cos(rotation)
    sine = math.sin(rotation)
    sheared_y = shear * unit_y
    return Matrix(
        cosine,
        sine,
        cosine * sheared_y - sine * unit_y,
        sine * sheared_y + cosine * unit_y,
        matrix.tx,
        matrix.ty,
    )


def has_non_unit_scale(matrix: Matrix) -> bool:
    scale_x, scale_y = matrix_scale_components(matrix)
    return abs(scale_x - 1.0) > 0.001 or abs(abs(scale_y) - 1.0) > 0.001

@dataclass(frozen=True)
class Rect:
    min_x: float
    min_y: float
    max_x: float
    max_y: float

    @property
    def width(self) -> float:
        return self.max_x - self.min_x

    @property
    def height(self) -> float:
        return self.max_y - self.min_y

    def transformed(self, matrix: Matrix) -> Rect:
        points = [
            matrix.point((self.min_x, self.min_y)),
            matrix.point((self.max_x, self.min_y)),
            matrix.point((self.min_x, self.max_y)),
            matrix.point((self.max_x, self.max_y)),
        ]
        return Rect(
            min(point[0] for point in points),
            min(point[1] for point in points),
            max(point[0] for point in points),
            max(point[1] for point in points),
        )

    def union(self, other: Rect) -> Rect:
        return Rect(
            min(self.min_x, other.min_x),
            min(self.min_y, other.min_y),
            max(self.max_x, other.max_x),
            max(self.max_y, other.max_y),
        )

    def expanded(self, horizontal: float, vertical: float | None = None) -> Rect:
        vertical = horizontal if vertical is None else vertical
        return Rect(
            self.min_x - horizontal,
            self.min_y - vertical,
            self.max_x + horizontal,
            self.max_y + vertical,
        )

    def json(self) -> list[float]:
        return [number(self.min_x), number(self.min_y), number(self.width), number(self.height)]
