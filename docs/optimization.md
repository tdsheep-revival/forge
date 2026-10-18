# Optimization

Maps are optimized by passes that run over the whole corpus. Every candidate is
measured by the engine, accepted or rejected by recorded gates, and the decision
is written to `intermediate/maps/<id>/optimization.json` with the measurement
that produced it.

## Gates

| metric | gate | meaning |
| ------ | ---- | ------- |
| `rmse` | 1.25 | root-mean-square difference over premultiplied colour |
| `p99` | 5.0 | 99th percentile of the per-pixel worst channel |
| `local_rmse` | 3.0 | the same, on 64 px detail patches at the zoom the consumer uses |
| `alpha_rmse` | 0.6 | coverage difference |
| `alpha_max` | 2 | largest coverage difference; gated only for a compressed candidate |

`04-gpu-compression` adds three size conditions to those comparison gates: the
imported artifact may grow by at most 10 %, the GPU footprint (the imported
image's data size) has to fall below 90 % of the lossless import, and the
delivered texture's own bytes may not grow. A trial is refused by the first gate
it fails, and the journal records that gate's name.

The package condition and the footprint condition are not ratios of one another:
the footprint is the image the engine holds (four bytes per texel losslessly,
the block data when compressed) while the artifact is the `.ctex` the importer
wrote. A near-flat texture is exactly where they diverge — an artifact of a few
hundred bytes can be an image of several megabytes.

### What the compression pass measures on the local corpus

**It cannot accept anything on this corpus, and that is the recorded result, not
a defect.** A full `build maps` (38 maps, rendering profile) produces 121 eligible
trials and 0 acceptances, refused as `rmse` 113, `alpha_max` 7, `alpha_rmse` 1.
Two independent recorded requirements each refuse all 121 trials:

- **the package condition**: the lossless artifact of these textures is 460 B to
  92 KB while the block data is ~2.1 MB, so every trial grows the imported
  artifact by 347× to 3794× against a 10 % allowance;
- **the coverage limit**: all 121 trials fall under 90 % of the lossless
  footprint (most at 25 %), yet the best `alpha_max` any of them reaches is **7**
  against the recorded limit of 2 — block compression genuinely perturbs coverage
  at block edges — and 113 of them fail `rmse`/`p99`/`local_rmse` before the
  coverage limit is even read.

The measured `alpha_max` distribution over the 121 trials is 7 (3), 8, 14, 15,
20–24, 25, 26 (2), 27 (3), 28, 29 (3), 30, 31 (99). The gates are checked in the
order they are recorded (comparison first, then the three size conditions), so in
that run the coverage limit is the one that fires for the 7 trials that pass the
comparison and the `rmse` gate for the other 113 — but the package condition is
measured on every trial, and every one of them exceeds the 10 % allowance
independently of what the comparison decided. The recorded gates are
quality/size criteria and are never loosened to make the pass fire; the pass is
therefore inert on this artwork, and it says so in its journal rather than
silently publishing a texture that fails a requirement.

Colour is compared as its premultiplied black and white composites, so colour
under a fully transparent pixel cannot fail a gate. A rejected candidate is
restored completely — geometry, resources, materials, imports — and kept out of
the delivery.

## Pass chain

Size chain, in order:

| pass | what it does |
| ---- | ------------ |
| `00-baseline` | measures every asset before anything changes |
| `01-unused-prune` | removes assets no node references |
| `02-shared` | merges byte-identical assets inside a map |
| `03-geometry` | splits a symbol into geometry and detail parts, turns a simple closed outline into a native polygon, splits a detail area into its own asset |
| `04-resolution` | reduces texture density on `bg`/`mg` layers at the recorded factors, compensating the transform |
| `05-crop` | crops transparent borders, padding 2 px and compensating placement |
| `06-coverage` | replaces a flat-colour background texture with one colour plus an 8-bit coverage plane |
| `07-palette` | quantises eligible raster artwork deterministically |
| `08-format` | stores an eligible PNG as lossless WebP when it is smaller |
| `09-runtime-metadata` | writes the metadata the delivered scene needs |

`03-geometry`, `04-resolution` and `06-coverage` read the drawing paths the
compiler retains beside every document it writes from them, so each rule is
stated about the artwork itself rather than about markup a pass has to parse
back. A document the compiler did not build from one shape's paths — a baked
effect, a tile, a coverage plane, stored pixels — carries none, and the passes
leave it alone.

Refinement chain: `01-materials`, `02-error-resolution`, `03-tiles`,
`04-gpu-compression`, `05-atlas`, `06-source-formats`. `03-tiles` replaces large
artwork with occupied tile regions plus native solid geometry (region budgets 16
for `rendering`, 64 for `size`), and is the pass that makes `size` differ.
`04-gpu-compression` imports an eligible `bg`/`mg` texture as VRAM-compressed
block data (`compress/mode=2`) when the trial passes the quality gates, the
imported artifact grows by at most 10 %, and the GPU footprint falls below 90 % of
the lossless import. An accepted setting is delivered as the engine's own
`.import` sidecar beside the texture — not tracked by git, but part of the
delivered tree, which is what a downstream Godot project needs to import the
texture compressed.

## Current coverage

Implemented and exercised on the local corpus: prune, shared, geometry,
resolution, crop, coverage, palette, format, tiles, gpu compression, plus
cross-map sharing of identical artwork (the delivery publishes such a file
once).

Not implemented, with the reason recorded here rather than hidden:

- **Page packing** (`05-atlas`) — sharing currently deduplicates content
  (identical bytes delivered once); packing several symbols into one page
  texture is not implemented. The delivery decides the scope: 9.69 MiB of the
  17.95 MiB map tree is 676 vector symbols, and rasterising those to fit a page
  would trade the vector artwork for pixels the pipeline deliberately preserves.
  The remaining 7.04 MiB is 305 already content-addressed raster tiles and bakes,
  which are deduplicated and, where several maps draw them, shared — so a packer
  could reach only per-file overhead and padding, at the cost of a new engine
  region contract. That trade is recorded here rather than silently skipped.
- **Material sharing** (`01-materials`) — the pipeline emits no material
  resources for maps; `map_scene_2d.gd` builds its materials from the shared
  runtime layer at load, so there is no per-map material to share.

## Measuring

```sh
just build-maps            # default profile
just build-maps-size       # size profile
```

Each build prints one row per pass per map (`changed / accepted / rejected`) and
one row per map summarizing asset counts, imported texture bytes and estimated
image bytes, so a pass that stops firing is visible immediately.
