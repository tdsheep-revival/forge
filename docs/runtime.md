# Runtime reference

Two delivered nodes consume the conversion output. Both live under
`res://framewright/scripts/` and reference their shaders by `res://framewright/`
path, so a downstream project copies the whole `framewright/` tree into its root.

## SymbolCharacter2D

`class_name SymbolCharacter2D extends Node2D` — plays one animation package.

```gdscript
signal animation_finished(direction: String, action: String)
signal animation_data_loaded(animation_path: String)

@export_file("*.zip", "*.json") var animation_data_path := ""
@export var playing := true
```

| Method | Purpose |
|---|---|
| `load_animation_data(path) -> bool` | load a package, reusing a cached one for the same path |
| `preload_animation_data(path) -> bool` (static) | prepare a package before spawning players |
| `clear_animation_data_cache(path := "")` (static) | drop one package, or all |
| `get_cached_animation_data_count() -> int` (static) | cache size |
| `play(direction, action)` | select a clip; directions are `down`, `left`, `up`, `right`, actions `walk`, `die` |
| `get_direction()`, `get_action()`, `get_available_directions()`, `get_available_actions(direction)` | inspect the loaded package |
| `set_anchor(anchor)`, `get_anchor()`, `get_anchor_candidates()` | placement relative to the authored registration point |
| `get_content_bounds()`, `get_active_content_bounds()`, `get_active_render_bounds()` | layout bounds including effect margin |
| `set_use_authored_root_scale(enabled)`, `is_using_authored_root_scale()`, `get_authored_root_scale()`, `has_non_unit_authored_root_scale()` | honour or ignore the SWF root scale |
| `set_color_transform(multiplier, additive)` | whole-character tint |
| `set_outline_glow(...)`, `clear_visual_effects()` | outline and glow while an effect is active |
| `set_hovered(hovered)`, `set_highlight(enabled)`, `set_highlight_glow_strength(strength)` | hover/highlight presentation |

Walk clips loop; death clips play once and clamp at the final pose. Nested
MovieClips are evaluated offline on their own effective clock, and authored
poses are stepped, never interpolated.

## MapScene2D

`class_name MapScene2D extends Node2D` — the generated map root.

```gdscript
@export var artwork_bounds := Rect2()
@export var clip_rect := Rect2()
@export var gui_safe_rect := Rect2()
@export var conversion_diagnostics: Dictionary = {}
@export var ambient_enabled := false
@export var source_playback_enabled := true
```

| Method | Purpose |
|---|---|
| `get_sorting_root() -> Node2D` | the Y-sorted `world` container; add actors here |
| `set_color_transform(multiplier, additive)` | map-wide colour |
| `set_entity_color_transform(entity, multiplier, additive)` | per-unit colour |
| `set_adjust_color(hue, saturation, brightness, contrast)` | Flash Adjust Color, map-wide |
| `set_entity_adjust_color(entity, hue, saturation, brightness, contrast)` | Flash Adjust Color per unit |
| `set_ambient_enabled(enabled)` | synthetic ambient motion |
| `set_source_frame(source_path, frame)` | set one source timeline's frame |
| `invalidate_filter_contents(node)` | mark cached filter targets dirty after a custom edit |
| `filter_statistics()`, `statistics()`, `set_anchor_debug(enabled)` | inspection |

`set_adjust_color` takes hue in −180…180 and saturation, brightness, and
contrast in −100…100, all defaulting to zero. `set_color_transform` uses
normalized channels; the Flash matrix offset used by filters stays on the
0…255 channel scale and leaves alpha unchanged.

Colour order on a drawing leaf is: authored SWF colour transform, then Flash
Adjust Color, then the runtime entity and map adjustments. Actors added to the
sorting root keep their own materials and do not inherit map tint, opacity, or
Adjust Color.

## Package formats

### `animation.zip`

One member, `animation.json`, schema 4:

| Field | Meaning |
|---|---|
| `fps` | authored source frame rate |
| `atlas_pages` | `[path, width, height, raster_scale]`; `path` may be `zip://<member>` |
| `symbols` | `[page, x, y, width, height, origin_x, origin_y]`, deduplicated |
| `colors` | deduplicated colour transforms |
| `directions` | `[name, matrix, [[action, animation_index], …]]` |
| `animations` | `[loop, matrices, frames]`, where a frame row is `[symbol, matrix, color]` triples |
| `max_visible_slots` | reusable `Sprite2D` slot capacity |
| `content_bounds`, `content_bounds_without_root_scale` | layout bounds |

Row order is draw order. Historical Flash track IDs and parent chains are not
needed by the stepped payload. Placement rows are packed into integers when a
player prepares the package, and the raw JSON arrays are released.

Atlas pages are generated at 2× source geometry and drawn at source scale. When
a page path is `zip://<member>`, the player reads the SVG from the package and
rasterizes it once per cached kind at those dimensions.

### `catalog.zip`

One member, `manifest.json`, schema 2:

```json
{
  "schema_version": 2,
  "entries": {"<catalog-key>": {"resource": "<resource-id>", "package": "res://framewright/monsters/<resource-id>/animation.zip"}},
  "packages": {"<resource-id>": {"package": "…", "catalog_keys": ["…"]}}
}
```

Catalog keys that share one SWF stay separate entries pointing at one package, so
aliases survive conversion.

### `catalog.json` (maps)

`{ "version": 1, "entries": [ { "id", "name", "index", "need_lev?", "scene", "status" } ] }`.

## Materials and effects

Compiled colour materials are immutable and shared by kind and colour index. A
`CanvasGroup` wraps a whole character only while a whole-character tint, outline,
or glow is active. Filter targets use `UPDATE_ONCE` when dirty: a source variant
change invalidates its enclosing targets, repeated identical states do not, and
hidden targets keep their pending changes until shown. The runtime never reads
texture data back from the GPU.

Preload packages for kinds a level needs and clear the cache when players are
removed; the first load of an embedded atlas costs CPU rasterization, and cached
players do not rerasterize per instance or per animation tick.
