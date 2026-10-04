"""SWF binary and document parsing APIs."""

from .bitstream import BitReader, read_matrix, read_rect
from .document import SwfDocument

__all__ = ["BitReader", "SwfDocument", "read_matrix", "read_rect"]
