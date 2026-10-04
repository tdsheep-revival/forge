"""Generic direction and labelled-action selection over animation models."""

from typing import Any

from ..core.errors import ConversionError
from ..core.geometry import IDENTITY, Matrix
from ..core.models import ActionRange, Placement, SpriteDefinition


def named_direction(label: str) -> str:
    return {"d": "down", "l": "left", "u": "up", "r": "right"}.get(
        label.lower(), label.lower()
    )


def named_action(label: str) -> str:
    return {"move": "walk", "walk": "walk", "dead": "die", "death": "die", "die": "die"}.get(
        label.lower(), label.lower()
    )


def find_direction_selector(document: Any, root_id: int) -> tuple[SpriteDefinition, Matrix]:
    candidates: list[tuple[SpriteDefinition, Matrix]] = []

    def visit(character_id: int, matrix: Matrix, ancestry: set[int]) -> None:
        if character_id in ancestry:
            raise ConversionError(f"Recursive sprite hierarchy at {character_id}.")
        definition = document.definition(character_id)
        if not isinstance(definition, SpriteDefinition):
            return
        labels = {label.lower() for label in definition.labels}
        if {"d", "l", "u", "r"}.issubset(labels):
            candidates.append((definition, matrix))
            return
        if len(definition.frames) != 1:
            return
        for placement in definition.frames[0].values():
            visit(placement.character_id, matrix.multiply(placement.matrix), ancestry | {character_id})

    visit(root_id, IDENTITY, set())
    if len(candidates) != 1:
        raise ConversionError(
            f"Expected one four-direction selector below export {root_id}, found {len(candidates)}."
        )
    return candidates[0]


def direction_source_sprite(
    document: Any, selector: SpriteDefinition, label: str
) -> tuple[SpriteDefinition, Matrix]:
    frame_index = selector.labels[label]
    frame = selector.frames[frame_index]
    dynamic: list[Placement] = []
    for placement in frame.values():
        definition = document.definition(placement.character_id)
        if isinstance(definition, SpriteDefinition) and len(definition.frames) > 1:
            dynamic.append(placement)
    if len(dynamic) != 1:
        raise ConversionError(
            f"Direction {label!r} should contain one animated child; found {len(dynamic)} "
            f"in selector frame {frame_index}."
        )
    placement = dynamic[0]
    return document.sprites[placement.character_id], placement.matrix


def action_ranges(sprite: SpriteDefinition) -> list[ActionRange]:
    if not sprite.labels:
        raise ConversionError(f"Directional sprite {sprite.character_id} has no action labels.")
    labels = sorted(sprite.labels.items(), key=lambda item: item[1])
    ranges: list[ActionRange] = []
    for index, (label, start) in enumerate(labels):
        end = labels[index + 1][1] if index + 1 < len(labels) else len(sprite.frames)
        if end > start:
            ranges.append(ActionRange(named_action(label), label, start, end))
    return ranges
