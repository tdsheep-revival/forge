# Map conversion and scene contract

A map is a named export inside its SWF. `tdsheep-forge build maps` compiles the
display list into an editable scene plus shared symbol atlases, then asks Godot
to serialize the scene as a compressed binary resource.

```sh
uv run tdsheep-forge build maps                 # every map in the manifest
uv run tdsheep-forge build maps --only <map-id>
```

The converter reads the display list; it never executes ActionScript. Terrain
grids, collision, navigation, and AS3 initialisation values are not extracted.
Artwork bounds are not gameplay bounds.

## Scene layers

The generated scene is a `MapScene2D` root with a `ColorComposite` container:

| Node | Z | Purpose |
|---|---:|---|
| `bg` | −20 | background artwork |
| `mg` | −10 | mid-ground props |
| `world` | 0 | Y-sorted units; entity anchors live here |
| `fg` | 20 | foreground overlays |

Unclassified root artwork stays in background source order and produces a
diagnostic warning: the converter does not guess a gameplay role.

Root placements named `u<number>` become `world` units, each with one anchor
node carrying the authored registration point. Everything below an anchor stays
an atomic drawing group, so a unit keeps its internal transforms and skew.
Actors added to `get_sorting_root()` participate in Y sorting at Z 0.

## Placement configuration

`framewright.maps.compile_map(document, export, config)` accepts a `config`
object:

```json
{
  "raster_scale": 2,
  "placements": {
    "root/2/55": {"layer": "world", "anchor": [131.75, 301.31], "entity": "prop_55"}
  }
}
```

Supported placement options are `layer` (`bg`, `mg`, `world`, `fg`), `anchor`
(map-local coordinates), `entity`, and `exclude`. Paths use source depths, and
`/fN` marks a unique timeline variant. A world unit defaults to its authored
registration point, never a guessed bounding-box foot. Unmatched configuration
paths fail, and lifting a descendant of an animated parent fails explicitly
rather than losing the parent's timing.

The build recipe currently passes no configuration, so this is a library-level
capability rather than a `build` option.

## Asset contract

Delivered per map, directly under the map ID (there is no `original/` level):

```text
maps/<id>/
    map.scn            compressed binary scene (PackedScene)
    symbols/*.svg      shared vector symbol atlases
maps/catalog.json      compact catalog of every converted map
```

`maps/catalog.json` entries carry `id`, `name`, `index`, the optional
`need_lev`, the `scene` path, and `status: success`. The file is serialized
compactly — one line, sorted keys, no indentation — because it is a runtime
artifact shipped in the delivered tree; the readable manifests under
`outputs/intermediate/` are the inspection form. A map whose conversion fails is
recorded in `outputs/intermediate/failures/` and keeps its previously delivered
catalog entry while its files stay in place.

Intermediates keep the editable and readable forms:

```text
outputs/intermediate/maps/<id>/
    map.tscn           editable scene
    map.json           readable manifest
```

`map.json` records the source hash, export, stage bounds, clip rectangle, node
tree, per-asset bounds and raster scale, definitions, and conversion
diagnostics. Clip-depth masks, blur, glow, drop shadow, colour matrices, and the
observed blend modes are rendered into their local groups.

Authored bounds guides are excluded before scene generation or effect baking.
The compiler recognizes solid-color hollow rectangular fills whose inner
rectangle surrounds the authored MapMc clip rectangle. It checks each fill,
so artwork sharing a shape with a guide remains intact. Contours must stay
within a 1% perimeter band (at least two twips) and cover at least 98% of their
bounding rectangle. Placement must be axis-aligned; clip-edge offsets allow
0.5% of the smaller clip dimension, with a one-pixel minimum. Detection uses
geometry and placement rather than map names or colors. Filled backgrounds and
actual clip-depth masks remain artwork. Reused symbols are omitted per placement;
source transforms, frame clocks, and the MapMc clip rectangle are retained.
`diagnostics.omitted_bounds_guide_count` records excluded guide contexts.

Symbols are content-addressed by the SHA-256 of their SVG, so identical artwork
is written once and shared. Re-running a conversion removes only the resource
files named by that map's previous generated manifest; unrelated files are left
alone.

## Runtime controls

See [runtime.md](runtime.md) for the `MapScene2D` API: colour transforms, Flash
adjust colour, per-entity overrides, ambient motion, source playback, filter
invalidation, and statistics.

## Validation

```sh
uv run python -m unittest discover -s tests -v
uv run tdsheep-forge build maps
uv run tdsheep-forge playground sync --update-lock --with-debug
godot --headless --path playground --editor --import --quit
godot --headless --path playground --script res://tests/test_all_maps.gd
godot --headless --path playground --script res://tests/test_monster_packed_data.gd
TDSHEEP_TEST_SOURCE_EFFECT_MAPS=<map-id> \
  godot --headless --path playground --script res://tests/test_map_source_effects.gd
```

`test_all_maps.gd` loads and instantiates every catalog entry, checks bounds,
the clip rectangle, the sorting root, colour groups, and visible assets. The
source-effect check is opt-in and reads the map's readable manifest from
`playground/debug/`, so it needs `--with-debug`.
