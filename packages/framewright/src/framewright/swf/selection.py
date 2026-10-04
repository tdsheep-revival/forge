"""SWF-specific export selection and Animate timeline policies."""

import math
from collections.abc import Iterable
from typing import Any

from framewright.core.errors import ConversionError
from framewright.core.models import ActionRange


def select_export(document: Any, requested: str | None) -> tuple[str, int]:
    if requested:
        if requested not in document.exports:
            raise ConversionError(
                f"No exported SWF symbol named {requested!r}; exports: {sorted(document.exports)}"
            )
        return requested, document.exports[requested]
    if len(document.exports) == 1:
        return next(iter(document.exports.items()))
    if document.exports:
        name = min(document.exports)
        return name, document.exports[name]
    if not document.sprites:
        raise ConversionError("SWF does not contain a sprite export.")
    character_id = max(document.sprites)
    return f"character_{character_id}", character_id


def apply_sprite_frame_rates(document: Any, specifications: Iterable[str]) -> None:
    """Apply SWF-side metadata overrides expressed as ``CHARACTER_ID=FPS``."""
    for specification in specifications:
        character_text, separator, rate_text = specification.partition("=")
        if not separator:
            raise ConversionError(
                f"Invalid nested sprite rate {specification!r}; expected CHARACTER_ID=FPS."
            )
        try:
            character_id = int(character_text)
            frame_rate = float(rate_text)
        except ValueError as error:
            raise ConversionError(
                f"Invalid nested sprite rate {specification!r}; expected CHARACTER_ID=FPS."
            ) from error
        if character_id not in document.sprites:
            raise ConversionError(f"Nested sprite rate references unknown character {character_id}.")
        if not math.isfinite(frame_rate) or frame_rate <= 0.0:
            raise ConversionError(f"Nested sprite {character_id} has invalid frame rate {frame_rate}.")
        document.sprites[character_id].frame_rate = frame_rate


def omit_terminal_walk_control_frame(document: Any, action_range: ActionRange) -> bool:
    """Apply Adobe Animate's narrow terminal move-loop control-frame rule."""
    if action_range.action != "walk" or action_range.source_label.lower() != "move":
        return False
    if action_range.end - action_range.start < 2:
        return False
    return document.has_animate_terminal_move_loop_script(action_range.end)
