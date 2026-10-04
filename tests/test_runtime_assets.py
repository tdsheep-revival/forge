import unittest

from framewright.atlas import (
    ATLAS_LOGICAL_ALIGNMENT,
    ATLAS_PADDING,
    MAX_ATLAS_SIZE,
    AtlasAsset,
    pack_assets,
)
from framewright.atlas.svg import share_svg_paths
from framewright.core.errors import ConversionError
from framewright.core.geometry import Rect
from framewright.exporters.runtime import runtime_package_data


def atlas_asset(digest: str, width: int, height: int) -> AtlasAsset:
    return AtlasAsset(digest, "", Rect(0, 0, width, height), width, height)


def schema_three_package() -> dict:
    return {
        "schema_version": 3,
        "atlas_pages": [
            {
                "path": "res://generated/test/atlas_0.svg",
                "width": 256,
                "height": 128,
                "raster_scale": 2,
            }
        ],
        "symbols": {
            "body": {
                "page": 0,
                "region": [6, 8, 20, 24],
                "origin": [-2, -3],
                "hash": "same-visual",
            },
            "body_alias": {
                "page": 0,
                "region": [6, 8, 20, 24],
                "origin": [-2, -3],
                "hash": "same-visual",
            },
        },
        "root_transform": {
            "authored_matrix": [1, 0, 0, 1, 2, 3],
            "unit_scale_matrix": [1, 0, 0, 1, 2, 3],
        },
        "directions": {
            "down": {
                "matrix": [1, 0, 0, 1, 0, 0],
                "actions": {"walk": "timeline_walk"},
            }
        },
        "animations": {
            "timeline_walk": {
                "fps": 24,
                "duration": 2 / 24,
                "loop": True,
                "interpolate": False,
                "interpolate_loop": False,
                "step_transitions": [],
                "frames": [
                    [
                        {
                            "track": "track_0",
                            "depth": 0,
                            "symbol": "body",
                            "matrix": [1, 0, 0, 1, 0, 0],
                            "transforms": [[1, 0, 0, 1, 0, 0]],
                        }
                    ],
                    [
                        {
                            "track": "track_7",
                            "depth": 9,
                            "symbol": "body_alias",
                            "matrix": [1, 0, 0, 1, 5, 0],
                            "transforms": [[1, 0, 0, 1, 5, 0]],
                            "color": [1, 0.5, 1, 1, 0, 0.1, 0, 0],
                        },
                        {
                            "track": "track_8",
                            "depth": 10,
                            "symbol": "body",
                            "matrix": [1, 0, 0, 1, 10, 0],
                            "transforms": [[1, 0, 0, 1, 10, 0]],
                            "color": [1, 0.5, 1, 1, 0, 0.1, 0, 0],
                        },
                    ],
                ],
            }
        },
        "content_bounds": [-2, -3, 32, 27],
        "content_bounds_without_root_scale": [-2, -3, 32, 27],
    }


class RuntimePackageTests(unittest.TestCase):
    def test_runtime_package_deduplicates_tables_and_drops_track_metadata(self) -> None:
        runtime = runtime_package_data(schema_three_package())

        self.assertEqual(runtime["schema_version"], 4)
        self.assertEqual(runtime["fps"], 24.0)
        self.assertEqual(
            runtime["atlas_pages"],
            [["res://generated/test/atlas_0.svg", 256, 128, 2]],
        )
        self.assertEqual(runtime["symbols"], [[0, 6, 8, 20, 24, -2.0, -3.0]])
        self.assertEqual(runtime["max_visible_slots"], 2)
        self.assertEqual(len(runtime["colors"]), 1)

        loop, matrices, frames = runtime["animations"][0]
        self.assertTrue(loop)
        self.assertEqual(len(matrices), 3)
        self.assertEqual(frames[0], [[0, 0]])
        self.assertEqual(frames[1], [[0, 1, 0], [0, 2, 0]])
        self.assertNotIn("track_7", repr(runtime))

    def test_runtime_package_rejects_mixed_sampling_rates(self) -> None:
        package = schema_three_package()
        package["animations"]["timeline_die"] = {
            **package["animations"]["timeline_walk"],
            "fps": 12,
        }
        with self.assertRaisesRegex(ConversionError, "one sampling FPS"):
            runtime_package_data(package)


class SVGSharingTests(unittest.TestCase):
    def test_shared_paths_preserve_context_and_are_idempotent(self) -> None:
        path = '<path d="M0 0 ' + 'L1 2 ' * 40 + 'Z" fill="#ff0000"/>'
        source = '<svg xmlns="http://www.w3.org/2000/svg"><g opacity="0.5">' + path + '</g><g transform="scale(-1 1)">' + path + '</g></svg>'
        result = share_svg_paths(source)
        self.assertLess(len(result), len(source))
        self.assertEqual(result.count('<path '), 1)
        self.assertEqual(result.count('<use '), 2)
        self.assertIn('<g opacity="0.5"><use ', result)
        self.assertIn('<g transform="scale(-1 1)"><use ', result)
        self.assertEqual(share_svg_paths(result), result)

    def test_referenced_paths_and_short_paths_stay_untouched(self) -> None:
        path = '<path id="clip" d="M0 0 ' + 'L1 2 ' * 40 + 'Z"/>'
        source = '<svg>' + path * 2 + '<path d="M0 0Z"/>' * 2 + '</svg>'
        self.assertEqual(share_svg_paths(source), source)


class AtlasPackingTests(unittest.TestCase):
    def make_assets(self) -> list[AtlasAsset]:
        return [
            atlas_asset("a", 37, 19),
            atlas_asset("b", 21, 45),
            atlas_asset("c", 13, 12),
            atlas_asset("d", 55, 17),
            atlas_asset("e", 8, 63),
        ]

    def test_skyline_layout_is_deterministic_aligned_and_non_overlapping(self) -> None:
        first_assets = self.make_assets()
        second_assets = list(reversed(self.make_assets()))
        first_pages = pack_assets(first_assets)
        second_pages = pack_assets(second_assets)

        self.assertEqual(len(first_pages), 1)
        first_page = first_pages[0]
        width, height, packed = first_page.width, first_page.height, first_page.assets
        self.assertLessEqual(width, MAX_ATLAS_SIZE)
        self.assertLessEqual(height, MAX_ATLAS_SIZE)
        self.assertEqual(width % ATLAS_LOGICAL_ALIGNMENT, 0)
        self.assertEqual(height % ATLAS_LOGICAL_ALIGNMENT, 0)

        first_positions = {asset.digest: (asset.x, asset.y) for asset in packed}
        second_positions = {
            asset.digest: (asset.x, asset.y) for asset in second_pages[0].assets
        }
        self.assertEqual(first_positions, second_positions)

        for index, asset in enumerate(packed):
            self.assertGreaterEqual(asset.x, ATLAS_PADDING)
            self.assertGreaterEqual(asset.y, ATLAS_PADDING)
            self.assertLessEqual(asset.x + asset.width + ATLAS_PADDING, width)
            self.assertLessEqual(asset.y + asset.height + ATLAS_PADDING, height)
            for other in packed[index + 1 :]:
                separated = (
                    asset.x + asset.width + ATLAS_PADDING <= other.x
                    or other.x + other.width + ATLAS_PADDING <= asset.x
                    or asset.y + asset.height + ATLAS_PADDING <= other.y
                    or other.y + other.height + ATLAS_PADDING <= asset.y
                )
                self.assertTrue(separated, (asset.digest, other.digest))

    def test_oversized_asset_is_rejected(self) -> None:
        with self.assertRaisesRegex(ConversionError, "exceeds"):
            pack_assets([atlas_asset("large", MAX_ATLAS_SIZE, 10)])


if __name__ == "__main__":
    unittest.main()
