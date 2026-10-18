# Maps

A map source is a Flash library whose exported symbol draws the whole map on one
frame. The compiler evaluates that display list offline and gives the engine a
typed plan; the engine builds and saves the scene.

## The plan

`compile/map.rs` produces `MapPlan`:

- **Layers** map to Z values: `bg -20`, `mg -10`, `world 0`, `fg 20`. A `u<number>`
  root becomes a world unit with a single anchor, so world coordinates are
  authored once per map rather than per node.
- **Nodes** carry names, transforms, Z and the runtime script; sprites carry a
  texture, a color and an optional region; polygons carry outline vertices,
  per-vertex colors and polygon index lists.
- **Bounds** come from the authored clip rect when the source records one, and
  from the compiled geometry otherwise. Authored clip-bound guides are recognized
  and omitted.
- **Text** placements are omitted and recorded as a diagnostic: the vector-only
  pipeline draws no glyph runs.

## What the engine does

`forge-godot` receives one `ExportBatch` — every rebuilt map's `ExportJob` in a
single request — and constructs each scene through engine APIs: nodes, sprites,
atlas/tile regions, polygon geometry, materials, the runtime script and its
exported properties. It sets node ownership explicitly, assigns stable
subresource identities, packs and saves a compressed `.scn` (plus a readable
`.tscn` for intermediates), then reloads every saved scene and inspects node
types and properties before reporting success. A layout it cannot prove is
rejected, never guessed at. The whole corpus shares one host project, so the
engine imports it once and builds every scene in one run; a scene that cannot be
built is reported as that scene's failure and never stops the batch.

## Shared artwork

Artwork that several maps deliver with identical bytes is published once under
`framewright/maps/shared/`; each map that draws it lists that path in its own
conversion record, so verification, reuse and ownership all treat it as a
dependency of every referencing map. A preserved map keeps the files it draws.

## Reading a map after a build

```sh
cargo run --release --locked -p tdsheep-forge -- build maps --only m1
# readable scene and manifest:
#   outputs/intermediate/maps/m1/map.tscn
#   outputs/intermediate/maps/m1/map.json
#   outputs/intermediate/maps/m1/optimization.json
# delivered scene:
#   outputs/delivered/framewright/maps/m1/map.scn
```

The playground loads every catalog entry through `res://tests/test_all_maps.gd`,
which is the check to run after any map change.
