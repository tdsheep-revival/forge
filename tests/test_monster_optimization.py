"""Monster deployment optimization: embedding vector atlases in the ZIP."""

import json
import tempfile
import unittest
import zipfile
from pathlib import Path

from framewright.core.errors import ConversionError
from framewright.exporters.names import ANIMATION_ARCHIVE_NAME, ANIMATION_MEMBER_NAME
from framewright.exporters.runtime import compact_json_bytes, runtime_zip_info
from framewright.optimize import embed_atlas_pages

SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"><path d="M0 0h4v4H0z" fill="#123456"/></svg>'


def make_bundle(root: Path, page: str = "atlas_0.svg", svg: str = SVG) -> Path:
    payload = {
        "fps": 24.0,
        "atlas_pages": [[f"res://framewright/monsters/test/{page}", 4, 4, 2]],
        "symbols": [[0, 0, 0, 4, 4, 0.0, 0.0]],
    }
    archive = root / ANIMATION_ARCHIVE_NAME
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zipf:
        zipf.writestr(runtime_zip_info(ANIMATION_MEMBER_NAME), compact_json_bytes(payload))
    (root / page).write_text(svg, encoding="utf-8")
    return archive


def read_member(archive: Path, name: str) -> bytes:
    with zipfile.ZipFile(archive) as zipf:
        return zipf.read(name)


class EmbedAtlasTests(unittest.TestCase):
    def test_pages_move_inside_the_archive_and_references_become_zip_uris(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            archive = make_bundle(root)
            result = embed_atlas_pages(archive)
            self.assertEqual(result.members, ("atlas_0.svg",))
            self.assertEqual(result.pages, 1)

            data = json.loads(read_member(archive, ANIMATION_MEMBER_NAME))
            self.assertEqual(data["atlas_pages"][0][0], "zip://atlas_0.svg")
            self.assertEqual(read_member(archive, "atlas_0.svg"), SVG.encode("utf-8"))
            self.assertNotIn("res://", read_member(archive, ANIMATION_MEMBER_NAME).decode("utf-8"))

    def test_embedding_is_idempotent_and_deterministic(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            first = make_bundle(root / "a" if (root / "a").mkdir() or True else root)
            second = make_bundle(root / "b" if (root / "b").mkdir() or True else root)
            embed_atlas_pages(first)
            embed_atlas_pages(second)
            self.assertEqual(first.read_bytes(), second.read_bytes())

            before = first.read_bytes()
            again = embed_atlas_pages(first)
            self.assertEqual(again.members, ())
            self.assertEqual(again.pages, 0)
            self.assertEqual(first.read_bytes(), before)

    def test_missing_or_non_svg_pages_are_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            archive = make_bundle(root)
            (root / "atlas_0.svg").unlink()
            with self.assertRaisesRegex(ConversionError, "missing atlas page"):
                embed_atlas_pages(archive)

            other = Path(temporary) / "png"
            other.mkdir()
            archive = make_bundle(other, page="atlas_0.png")
            with self.assertRaisesRegex(ConversionError, "requires SVG atlas pages"):
                embed_atlas_pages(archive)


if __name__ == "__main__":
    unittest.main()
