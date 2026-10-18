# Architecture

Four crates, one binary, one delivered tree.

```text
tdsheep-forge (bin/lib)  →  framewright
forge-godot (cdylib)     →  tdsheep-forge (job/report types), godot
framewright-reference    →  Ruffle player stack (tooling only, delivered by nothing)
```

## `framewright` — the source library

- `source/` frames FWS/CWS inputs strictly, decodes them through the pinned
  Ruffle `swf` reader, and owns the resulting model: definitions, timelines,
  placements, filters, ABC payloads. No decoder type escapes it.
- `shape/` distils decoded shapes into ordered drawing paths.
- `render/` writes SVG bodies — returning the `<defs>` element and one element
  per drawing path beside the whole body, so a caller holds the typed paths and
  their markup together — composes color-transform and filter markup, and
  decides which characters are static symbols (including the clip outlines a
  mask needs).
- `timeline/` resolves display lists, evaluates nested clocks at exact rates,
  selects directions and actions, and flattens everything into stepped poses
  with deduplicated symbols — baking masks, filters and blends where the
  delivered schema has no field for them.
- `script/` recognizes the authored ActionScript that carries map bounds and the
  terminal walk control, from decoded ABC structures and instructions.

## `tdsheep-forge` — the application

- `manifest` projects `sys_config.json` into the resources a recipe converts,
  grouping catalog aliases per resource.
- `compile/` turns a source into a typed plan: `monster` (an animation bundle)
  and `map` (a scene plan with layers, anchors, bounds and parts).
- `optimize/` runs the recorded pass chains over the whole corpus, one barrier at
  a time, with the engine measuring candidates.
- `export/` is the process boundary: the batched job and report schemas, the
  host project, supervised Godot runs, artifact discovery.
- `delivery/` writes the delivered forms: animation packages, catalogs, map
  scenes, runtime embedding.
- `build/` owns fingerprints, records, reuse, ownership, staging and
  publication.
- `playground/` verifies a delivery and mirrors it into the tracked project.
- `cli` exposes the binary.

## `forge-godot` — the engine adapter

A cdylib GDExtension, pinned to `godot` 0.5.5 with its `api-4-7` feature, loaded
by a fixed host project under `crates/forge-godot/host/`. It builds real
`Node2D`, `CanvasGroup`, `Sprite2D`, `Polygon2D`, texture, material and shader
objects, sets the runtime script and its exported properties, saves compressed
scenes, reloads them, and inspects what the engine actually stored. It also
extracts imported texture pixels and coverage for the size passes.

The extension is build tooling: it is compiled locally and never enters a
delivered resource, so a downstream project loads the delivery with no extension
present.

## `framewright-reference` — the oracle

Renders one authored pose through Ruffle's player and compares two renders. It
is a dependency of nothing, so the delivered pipeline never links the player. It
needs a JRE to build, because Ruffle's build script compiles ActionScript with
one; nothing else in the workspace does.

## Determinism

Every delivered byte is a function of the inputs and the options. Archive
metadata is fixed, resource identities are content-addressed, plans are built in
a recorded order, and records contain no absolute paths or timestamps. Two clean
builds in different directories produce the same aggregate delivery hash.
