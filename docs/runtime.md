# Runtime

The delivered `framewright/` tree is consumed by a Godot project at
`res://framewright/...`. Its scripts and shaders live in this repository under
`runtime/scripts` and `runtime/shaders` and are embedded into the binary, so a
delivered tree always matches the source that built it.

## Scripts

- `scripts/map_scene_2d.gd` — the map scene script. It collects the sprites and
  timelines a scene was built from, applies each node's color transform through
  the shared shaders, drives authored timelines at their recorded rate, and keeps
  sorting, coverage and filter behavior in one place.
- `scripts/symbol_character_2d.gd` — the monster character script. It loads a
  schema-4 animation package, builds its atlas textures, and plays directions and
  actions: a walk loops, a death plays once and clamps on its final authored pose.
- `scripts/flash_adjust_color.gd` — the adjustment material the scene script uses
  for whole-map color effects.

## Shaders

`flash_color_filter`, `flash_adjust_color`, `map_color_transform`,
`symbol_color_transform` and `symbol_character_effects` implement the Flash color
transform, the map-wide adjustment and the symbol effect paths. They are shared
by every scene: a scene references the script and the shaders, not copies of them.

## Monster packages

`monsters/<id>/animation.zip` contains `animation.json` (schema 4) and its atlas
pages (`atlas_<n>.svg` at a recorded raster scale).

`animation.json` is a compact, index-based document:

| member | contents |
| ------ | -------- |
| `schema_version` | `4` |
| `fps` | sampling rate of the package |
| `atlas_pages` | `[path, width, height, raster_scale]` per page |
| `symbols` | `[page, x, y, width, height, origin_x, origin_y]` per distinct symbol |
| `colors` | colour transforms referenced by index |
| `root_transform` | `[authored_matrix, unit_scale_matrix]` |
| `directions` | `[name, matrix, [[action, animation_index], …]]` |
| `animations` | `[loop, matrices, frames]`, frames being `[symbol, matrix]` or `[symbol, matrix, color]` |
| `max_visible_slots` | widest frame in the package |
| `content_bounds`, `content_bounds_without_root_scale` | bounds of everything drawn |

Each frame is one authored pose: the pipeline never invents an interpolated one.
`monsters/catalog.zip` holds `manifest.json` (schema 2) with every catalog key
and the packages it maps to.

## Map packages

`maps/<id>/map.scn` is a compressed scene built by the engine, with its symbols
under `maps/<id>/symbols/` or referenced from `maps/shared/`. `maps/catalog.json`
lists every map with its scene path, clip rect and status; the playground reads it
to load them all.

## Playground checks

```sh
godot --headless --path playground --script res://tests/test_all_maps.gd
godot --headless --path playground --script res://tests/test_monster_packed_data.gd
godot --headless --path playground --script res://tests/test_symbol_character_runtime.gd
```

These load every catalog entry, validate the schema-4 packages and exercise the
symbol runtime. A delivery that does not pass them is not shippable.
