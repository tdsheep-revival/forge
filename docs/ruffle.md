# Ruffle: the source implementation and the reference oracle

The Rust implementation decodes SWF sources through upstream [Ruffle](https://github.com/ruffle-rs/ruffle)
instead of carrying its own reader. This page records the pin, the boundary
between Ruffle and this repository, and the reference oracle that answers
whether the emitted SVG depicts the authored artwork.

This page documents the Rust implementation that the other pages describe: the
pin, the adaptation boundary between Ruffle and this repository, and the oracle.

## The pin

| Crate | Role | Link |
| ----- | ---- | ---- |
| `swf` | container, tag, shape and ABC decoding | `crates/framewright` |
| `ruffle_render` | ordered drawing-path distillation (`shape_utils::DistilledShape`) | `crates/framewright` |
| `ruffle_core`, `ruffle_render_wgpu` | the player, used only by the oracle | `crates/framewright-reference` |

All four come from revision `387ea68a46891b28e1579bc53725263396b4be38`, declared
once in the root `Cargo.toml`. There is one `swf` package identity in the graph —
never a crates.io `swf` alongside the git one — so a shape decoded by the library
is the shape the oracle's player renders. The oracle records the revision in
every capture sidecar, and a test fails if `framewright_reference::RUFFLE_REVISION`
stops matching the workspace pin.

`swf` is declared with `default-features = false, features = ["flate2"]`:
LZMA (`ZWS`) sources are rejected explicitly rather than decoded. `ruffle_render`
uses its default (empty) feature set, so `wgpu`, `tessellator`, `serde` and
`jpegxr` never enter the library's graph.

## The adaptation boundary

`framewright` owns everything between the file and the model:

- **Strict framing** (`framewright::source::frame`). Upstream repairs what it can:
  it warns about a declared length that does not match the decoded payload, and
  it ignores bytes after the `End` tag. A converter that accepted those inputs
  would derive wrong artwork, so a source is framed here first: the signature
  must be `FWS`/`CWS`, the version must be one Adobe assigned, the declared
  uncompressed length must match the decoded payload exactly, a `CWS` payload
  must be one complete zlib stream with nothing after it, and the tag stream must
  end with an `End` tag with nothing after it. A `CWS` payload is inflated here
  and handed to the decoder as the equivalent `FWS` stream, so the decoder parses
  exactly the bytes that were framed and the payload is inflated once. That is
  why `flate2` is a direct dependency: `swf` already pulls it in, and these
  checks need a decoder whose input consumption is observable.
- **An owned model** (`framewright::source::Document`). Every tag is converted
  into types this repository owns; no decoder type and no borrowed byte crosses
  the boundary. Shape content is checked while it decodes, so a bitmap fill is
  rejected with the bitmap character it names.
- **Ordered draw paths** (`framewright::shape`). `DistilledShape` supplies the
  paths in the source's own order — fills then strokes within a drawing layer,
  layers in draw order — and this repository keeps that order, converts twips to
  user units once, and rejects a style it cannot honour instead of dropping it.
- **Rendering** (`framewright::render`). SVG bodies with deterministic
  identities; the delivered runtime and the atlases consume those bodies.

Anything reachable that the model cannot represent fails with the character,
timeline and frame it became reachable through (`framewright::source::Error`).
There is no silent degradation: no repair of malformed records, no per-frame
rasterization.

If a required strictness ever cannot be expressed through upstream's public API,
the remedy is a narrowly scoped vendored copy under `vendor/swf` with a
`[patch]` entry in the workspace manifest — never a second general decoder.

## The oracle role

`framewright-reference` renders one authored pose with Ruffle's player and
measures the difference between two renders. It exists to answer a visual
question, and it is deliberately not part of any production path: it is a
workspace member, a dependency of nothing, and the only place the player stack is
linked.

```sh
# Render one pose of a source with the player.
just oracle-capture --swf <source.swf> --export <name> [--direction d|l|u|r] \
    [--symbol <character>] [--frame <1-based>] [--size WxH] \
    [--background black|white|transparent] [--origin top-left|center] \
    --out /tmp/reference

# Measure a candidate against it.
just oracle-compare --reference /tmp/reference/<label>.png \
    --candidate /tmp/candidate.png --out /tmp/diff \
    --tolerance '{"rmse": 8, "p99": 40, "alpha_rmse": 8, "alpha_max": 64}'
```

`capture` rewrites the source into a one-frame harness movie: every definition is
kept exactly as authored, and the only root placement is the requested character
at the accumulated placement matrix. Sources are libraries whose root timelines
place nothing, so without that rewrite a player would draw an empty stage.
`--direction` resolves the four-direction wrapper sprite and the frame its
direction label names; `--frame` advances the harness movie that many frames.

`--origin` says where the pose's own origin lands in the viewport, and the two
choices exist because sources are authored two different ways. `top-left` (the
default) keeps the authored placement, which is what a map wants: map artwork
fills the stage, so a stage-sized viewport is the authored view. `center`
translates the pose to the viewport's center, which is what a monster wants: a
monster's root timeline draws nothing and its artwork is authored around its own
origin, for the game to place. Without `--origin center` a monster capture is
the empty backdrop, because the artwork lands outside the stage.
The capture writes `<label>.png` and a `<label>.json` sidecar recording the
Ruffle revision, the source digest, the export, symbol, direction, frame, size,
background and origin. `--size` defaults to the source's stage, rounded up to an
even viewport.

`compare` writes `metrics.json` next to its output and prints the metrics:

- `rmse`: root-mean-square difference over the four alpha-premultiplied
  channels, in 8-bit units. Premultiplied, because a straight-alpha color under a
  transparent pixel is not a visible quantity.
- `p99`: 99th percentile of the per-pixel worst-channel difference, by nearest
  rank.
- `alpha_rmse`, `alpha_max`: coverage difference, which a render can get wrong
  independently of color.

Every threshold is optional in `--tolerance`; an omitted threshold is not
checked. Exit codes are 0 on success, 2 for a usage error or an unreadable
input, and 1 for a run failure or an exceeded threshold, which makes the command
usable as a gate.

### Requirements

- Capturing needs a wgpu adapter (a GPU backend). Without one the tool reports
  that no adapter is available and exits 1; nothing falls back to a software
  renderer.
- Building the player stack needs a JRE on `PATH`, because one of Ruffle's
  transitive build dependencies generates code with Java. The library and the
  application never need it: neither links the player.

### Fixture comparison

The layered/gradient fixture written by
`cargo run -p framewright --example write_fixture -- <out.swf>` draws one shape
into a stage that matches the drawing bounds exactly, so the player's render of
that stage and the SVG this library emits for the same character frame the same
area and can be compared directly:

```sh
cargo run -p framewright --example write_fixture -- /tmp/fixture.swf
cargo run -p framewright --example export-symbol -- \
    --swf /tmp/fixture.swf --shape 1 --out /tmp/fixture.svg
resvg /tmp/fixture.svg /tmp/fixture.png
just oracle-capture --swf /tmp/fixture.swf --symbol 1 --size 64x64 --out /tmp/reference
just oracle-compare --reference /tmp/reference/symbol_s1_f1.png \
    --candidate /tmp/fixture.png --out /tmp/diff \
    --tolerance '{"rmse": 12.0, "p99": 30, "alpha_rmse": 1.0, "alpha_max": 4}'
```

The measured difference for that fixture is `rmse 9.63`, `p99 24`,
`alpha_rmse 0` and `alpha_max 0`, and the recorded tolerance is that
measurement with regression headroom. Coverage matches exactly because the
fixture's outlines are axis-aligned rectangles, so no renderer has partial
coverage to disagree about; the color difference is the gradient, where the
player interpolates in the source's linear RGB mode. It is a regression gate,
not a quality target: the production gates in `optimization.md` measure the
delivered pipeline against its own source renders.
