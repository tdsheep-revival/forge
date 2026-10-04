"""Monster deployment optimization: embed shared vector atlases in the archive.

The embedded atlas keeps the authored vector pages inside the deterministic
animation ZIP, so a deployment ships one file per monster and the runtime
rasterizes the page once per cached kind. Page references become
``zip://<member>`` and the standalone ``atlas_*.svg`` files are no longer
needed in the delivered tree.
"""

import json
import zipfile
from dataclasses import dataclass
from pathlib import Path

from framewright.atlas.svg import share_svg_paths
from framewright.core.errors import ConversionError
from framewright.exporters.names import ANIMATION_ARCHIVE_NAME, ANIMATION_MEMBER_NAME
from framewright.exporters.runtime import compact_json_bytes, runtime_zip_info


@dataclass(frozen=True)
class EmbedResult:
    """Atlas members folded into the archive, and how many pages now use them."""

    members: tuple[str, ...]
    pages: int


def embed_atlas_pages(archive_path: Path) -> EmbedResult:
    """Rewrite the animation archive so its SVG atlas pages live inside it.

    Atlas files are read from the archive's own directory, which is the staging
    directory during a build. Shared path definitions are factored out before
    embedding. An archive that already embeds its pages is returned unchanged.
    """
    with zipfile.ZipFile(archive_path) as archive:
        data = json.loads(archive.read(ANIMATION_MEMBER_NAME))
        pages = data.get("atlas_pages")
        if not isinstance(pages, list) or not pages:
            raise ConversionError("Animation package has no atlas_pages table.")
        pending = [
            page
            for page in pages
            if isinstance(page, list) and isinstance(page[0], str) and not page[0].startswith("zip://")
        ]
        if not pending:
            return EmbedResult((), 0)
        members: dict[str, str] = {}
        for page in pending:
            name = Path(page[0]).name
            source = archive_path.parent / name
            if source.suffix != ".svg":
                raise ConversionError(
                    f"Embedding requires SVG atlas pages, but {page[0]!r} is not one."
                )
            if not source.is_file():
                raise ConversionError(f"Animation package references a missing atlas page {source}.")
            members[name] = share_svg_paths(source.read_text(encoding="utf-8"))
        for page in pending:
            page[0] = "zip://" + Path(page[0]).name

    payload = compact_json_bytes(data)
    temporary = archive_path.with_name(f".{archive_path.name}.embed")
    try:
        with zipfile.ZipFile(
            temporary, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9
        ) as archive:
            archive.writestr(runtime_zip_info(ANIMATION_MEMBER_NAME), payload)
            for name in sorted(members):
                archive.writestr(runtime_zip_info(name), members[name].encode("utf-8"))
        temporary.replace(archive_path)
    finally:
        temporary.unlink(missing_ok=True)
    return EmbedResult(tuple(sorted(members)), len(members))


__all__ = ["ANIMATION_ARCHIVE_NAME", "EmbedResult", "embed_atlas_pages"]
