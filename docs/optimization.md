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

Refinement chain: `01-materials`, `02-error-resolution`, `03-tiles`,
`04-gpu-compression`, `05-atlas`, `06-source-formats`. `03-tiles` replaces large
artwork with occupied tile regions plus native solid geometry (region budgets 16
for `rendering`, 64 for `size`), and is the pass that makes `size` differ.

## Current coverage

Implemented and exercised on the local corpus: prune, shared, geometry,
resolution, crop, coverage, palette, format, tiles, plus cross-map sharing of
identical artwork (the delivery publishes such a file once).

Not implemented, with the reason recorded here rather than hidden:

- **Page packing** (`05-atlas`) — sharing currently deduplicates content
  (identical bytes delivered once); packing several symbols into one page
  texture is not implemented.
- **Material sharing** (`01-materials`) — the pipeline emits no material
  resources for maps; `map_scene_2d.gd` builds its materials from the shared
  runtime layer at load, so there is no per-map material to share.
- **Imported texture compression** (`04-gpu-compression`) — the delivered tree
  carries no `.import` sidecars (the repository's contract excludes them), so an
  accepted compression trial would have no delivered effect. The recorded pass
  measured a private workspace and recorded the result; reproducing that without
  a delivered artifact was judged not worth shipping as a pass that cannot change
  output.

## Measuring

```sh
just build-maps            # default profile
just build-maps-size       # size profile
```

Each build prints one row per pass per map (`changed / accepted / rejected`) and
one row per map summarizing asset counts, imported texture bytes and estimated
image bytes, so a pass that stops firing is visible immediately.
