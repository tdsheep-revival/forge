"""Build consumer-specific metadata from a parsed SWF document."""

from typing import Any

from .document import SwfDocument


def conversion_metadata(
    document: SwfDocument, export_name: str, root_id: int
) -> tuple[dict[str, Any], dict[str, Any]]:
    source = {
        "file": document.source_path.name,
        "export": export_name,
        "character_id": root_id,
        "swf_version": document.version,
        "fps": document.frame_rate,
        "stage": document.stage.json(),
        "nested_timeline_timing": "per_sprite_rate_with_document_fps_default",
        "nested_sprite_frame_rates": {
            str(character_id): sprite.frame_rate
            for character_id, sprite in sorted(document.sprites.items())
            if sprite.frame_rate is not None
        },
    }
    diagnostics = {
        "source_bytes": {
            "compressed": document.compressed_size,
            "uncompressed": document.uncompressed_size,
        },
        "ignored_top_level_tags": {
            str(tag): count for tag, count in sorted(document.ignored_tags.items())
        },
        "all_tag_counts": {
            str(tag): count for tag, count in sorted(document.tag_counts.items())
        },
    }
    return source, diagnostics
