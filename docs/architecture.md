# Architecture

## Goal

Compile pure keyframe SWF timelines into one compact Godot resource tree that a
downstream project copies into its root. The converter is an offline compiler,
not a Flash runtime: it reads the SWF display list, expands nested timelines,
and emits data a reusable `SymbolCharacter2D` / `MapScene2D` node assembles.

## Package boundaries

`tdsheep-forge` is a uv workspace. The root project is the application
(`src/tdsheep_forge`); `packages/framewright` is the reusable library.

```text
tdsheep_forge.manifest   interprets sys_config.json and projects consumed fields
tdsheep_forge.recipes    recipe registry: maps, monsters
tdsheep_forge.build      paths, tool preflight, provenance, staging, delivery
tdsheep_forge.playground verification and mirroring for the Godot playground
tdsheep_forge.cli        the `tdsheep-forge` console script
```

```text
framewright.swf          FWS/CWS parsing, shape records, display lists, selection
framewright.animation    timeline flattening and resource-neutral compilation
framewright.rendering    SVG, effects, static symbols
framewright.atlas        deterministic vector atlas packing
framewright.maps         map display-list compilation and scene emission
framewright.optimize     reusable size and quality passes
framewright.exporters    Godot resource and archive output, explicit namespace
framewright.runtime      Godot runtime scripts, shaders, build tools (package data)
```

`framewright` never imports `tdsheep_forge` and never reads repository paths.
Exporters take an explicit `res://framewright` namespace instead of discovering
a `project.godot`.

## Build pipeline

```text
sys_config.json
  -> manifest projection (only consumed fields)
  -> recipe selection (maps, monsters)
  -> SWF parse -> timeline flatten -> symbols/atlas -> Godot resources
  -> staging -> publication into outputs/delivered/framewright/
  -> provenance record in outputs/intermediate/records/
```

Monsters compile to one `animation.zip` per resource holding a schema-4 JSON
payload plus the embedded shared vector atlas pages. Maps compile to a
compressed binary `map.scn` plus shared symbol atlases; the editable scene and
readable manifest stay in intermediates.

## Runtime contract

`SymbolCharacter2D` loads one animation package, shares decoded package data and
atlas textures by path, and reuses a pooled set of `Sprite2D` slots. Atlas pages
referenced as `zip://member` are read from the package itself and rasterized once
per cached kind.

`MapScene2D` holds ordered colour layers (`bg`, `mg`, `fg`), a Y-sorted `world`
container, authored colour transforms, and source playback. Actors added to
`get_sorting_root()` keep their own materials and do not inherit map tint.

Generated scenes reference the delivered runtime and symbols by `res://` path.
Binary scenes embed no resource identifiers, so a downstream project resolves
them by path after it imports the source artwork.

## Timing policy

The source timeline keeps its authored FPS (normally 24). At each rendered frame
the player selects the complete source pose for the current tick; walk clips
loop, death clips play once and clamp, and nested MovieClips keep their own
effective clock. SWF-only input cannot safely reconstruct missing tween poses,
so runtime interpolation stays disabled for this corpus.

## Limits

Unsupported reachable features fail conversion instead of degrading to
per-frame rasterization. The compiler supports the observed
Shape/Shape2D–Shape4 records, nested sprites, PlaceObject2/3, frame labels,
colour transforms, localized clip-depth masks, and the limited blur/glow filter
cases in the corpus. Script-driven timeline control, morphs, bitmap fills,
non-normal blend modes, 3D transforms, sound/video, and unsupported filters are
rejected.
