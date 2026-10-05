# Conversion workflow

## Commands

```sh
uv sync
uv run tdsheep-forge build all                  # maps and monsters
uv run tdsheep-forge build maps --only m1       # one map
uv run tdsheep-forge build monsters --profile size
uv run tdsheep-forge playground sync --update-lock
```

`build` accepts `--assets-dir`, `--manifest`, `--delivery-dir`,
`--intermediate-dir`, `--only`, `--force`, `--debug-json`, `--sprite-fps`, and
`--profile`. Defaults resolve from the working directory; every path may be
external.

## Inputs and outputs

```text
inputs/swf/              Default SWF directory
inputs/sys_config.json   Default manifest (umaps, wolfs)
outputs/delivered/       The delivered framewright/ tree
outputs/intermediate/    Readable exports, failures, staging, records
playground/framewright/  Ignored mirror of the delivered tree
playground/debug/        Ignored readable intermediates (--with-debug)
```

Only directory placeholders, source, documentation, and the playground lock are
tracked. Raw assets, generated artwork, captures, `.import` sidecars, and build
output are not.

## Recipes

A recipe declares its input selection, its effective manifest projection, its
conversion options, the profiles it supports, its conversion pipeline, and how
its delivered catalog is rendered.

| Recipe | Selection | Projection | Delivered |
|---|---|---|---|
| `maps` | `umaps` | `id`, `name`, `index`, optional `need_lev` | `maps/<id>/map.scn` + `symbols/`, `maps/catalog.json` |
| `monsters` | `wolfs` | resolved resource ID and its catalog keys | `monsters/<id>/animation.zip`, `monsters/catalog.zip` |

Monster catalog keys that share one SWF stay grouped, so aliases survive.

The SWF parser accepts zero-glyph device-font definitions with or without a
code-table offset. Such a font contains metadata rather than embedded outlines;
an unused definition does not prevent conversion. Truncated glyph tables and
layout records still fail parsing.

Maps and monster animations omit authored static and dynamic text placements,
including text inside filtered, masked, or static groups. They generate no text
nodes, glyph artwork, font resources, or font metadata. Other artwork remains
subject to the converter's supported-feature checks.

SVG symbols apply a one-logical-pixel minimum to Flash stroke widths, including
zero-width and one-twip hairlines. Wider authored strokes retain their widths.
This minimum is baked into shared symbol artwork; placement transforms and
downstream texture scaling still scale that artwork.

Shape drawing layers retain their source order: each `StateNewStyles` boundary
starts another fill-then-stroke layer. Later fills can cover earlier strokes;
strokes are never lifted above every fill in the shape.

Touching opaque solid fills receive local coverage beneath exact shared edges
in SVG symbols, using an adjacent fill color. Each underlay is clipped to the
two fills' union, retaining silhouette holes and exterior boundaries. Original
fill paths determine the visible color boundary; translucent and gradient fills
keep their original paths.

## Profiles

`rendering` is the default and `size` is the explicit size-focused variant. Both
run the same pipeline, so neither degrades to a per-frame-rasterizing fallback:

- monsters always embed each resource's shared vector atlas inside its animation
  ZIP (`zip://` page paths) and deliver one file per monster;
- maps always stage the whole selected corpus, run the size and refinement pass
  chains once over it, and deliver the shared `maps/atlases/` and `maps/tiles/`
  pages with the per-map resources; see
  [optimization.md](optimization.md#corpus-stage).

`rendering` caps the tile pass at 16 occupied regions per texture; `size` allows
64 and is the slower, smaller variant. Requesting a profile a selected recipe
does not implement fails before any work starts. Because every map build runs
the passes, both profiles need Godot and `resvg`.

## Delivery contract

`outputs/delivered/framewright/` is the single tree downstream users copy into a
project root, so every runtime path is `res://framewright/...`. It contains:

- `scripts/`, `shaders/` — the runtime layer shipped from `framewright.runtime`
  package data, including `.uid` sidecars;
- `maps/` — one compressed binary `map.scn` per map plus its shared symbol
  atlases, and `catalog.json` whose entries carry `id`, `name`, `index`, the
  optional `need_lev`, the scene path, and `status: success`;
- `monsters/` — one `animation.zip` per resource and `catalog.zip`, whose
  `manifest.json` maps catalog keys to `{resource, package}`.

Editable scenes (`map.tscn`), readable manifests (`map.json`), conversion
diagnostics, failures, and staging live in `outputs/intermediate/` and are never
delivered. `.import` sidecars and `.godot/` caches are produced by the consumer.

## Restricted builds

`--only` converts the named resources and leaves everything else in place:
ownership merges, so files another resource delivered are never pruned, and the
catalog it renders keeps every entry the build did not consider. A full build
replaces both, and keeps the entry of any resource that fails while its
previously delivered files stay in place.

## Publication

Each resource converts into a private staging directory and is published by
rename, so a failure keeps the previous valid artifact. Failures are recorded
under `outputs/intermediate/failures/` and the build exits non-zero. Cleanup
removes only converter-owned files, tracked per recipe, so a partial build never
prunes another recipe's output.

## Compressed binary scenes

Only the engine can serialize a compressed binary scene, so the map recipe
materialises a throwaway Godot project from the packaged runtime, imports the
staged resource, and runs `tools/save_compressed_scene.gd`, which calls
`ResourceSaver.save(..., FLAG_COMPRESS)`.

The resulting scene references its dependencies by path and embeds no resource
identifiers, so two independent clean builds produce byte-identical `map.scn`
bytes and the delivery hash is reproducible without pinning resource IDs.

## Playground

`playground sync` verifies every delivered file against its record, checks the
tracked lock, and mirrors the tree into `playground/framewright/`. Without
`--update-lock` a stale or missing lock fails the run. `--with-debug` additionally
mirrors readable manifests into `playground/debug/`. The mirror leaves `.gitkeep`
placeholders and Godot-owned `.import` sidecars alone. Finder's `.DS_Store`
files are excluded from verification, the lock, and copying at every depth;
existing Finder metadata in either tree is left alone. Other unrecorded files
still fail verification.
