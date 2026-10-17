# Third-party notices

The software in this repository is licensed under the Apache License 2.0 (see
`LICENSE`). Raw game assets and their converted derivatives are **not** covered
by that license and keep their owners' rights.

## Pinned source-format implementation: Ruffle

The Rust implementation decodes SWF sources through the upstream [Ruffle](https://github.com/ruffle-rs/ruffle)
crates, pinned to revision `387ea68a46891b28e1579bc53725263396b4be38`:

| Crate                                                    | Role                                                     | License            |
| -------------------------------------------------------- | -------------------------------------------------------- | ------------------ |
| `swf`                                                    | FWS/CWS container, tag, shape and ABC decoding            | MIT OR Apache-2.0  |
| `ruffle_render`                                          | ordered drawing-path distillation from decoded shapes     | MIT OR Apache-2.0  |
| `ruffle_render_wgpu`, `ruffle_core`                      | reference renderer (tooling only, never a delivered path) | MIT OR Apache-2.0  |

The reference tool that renders source poses through the player stack is build
tooling: it is a member of the cargo workspace and a dependency of nothing, so
no delivered artifact links it. Building it needs a JRE on `PATH`, because one
of Ruffle's build dependencies generates code with Java; the library and the
application never need Java. See `docs/ruffle.md` for the pin, the adaptation
boundary and the capture/compare workflow.

## Rust workspace dependencies

Every workspace member declares its dependencies in `[workspace.dependencies]`
with the commit that first uses them; `Cargo.lock` records the exact resolved
graph.

| Crate          | Role                                                   | License            |
| -------------- | ------------------------------------------------------ | ------------------ |
| `base64`       | the stored pixels a size pass carries through the job  | MIT OR Apache-2.0  |
| `flate2`       | zlib framing validation of compressed sources          | MIT OR Apache-2.0  |
| `futures`      | driving the player's device request in the oracle      | MIT OR Apache-2.0  |
| `image-webp`   | the lossless WebP a map texture is stored as           | MIT OR Apache-2.0  |
| `indexmap`     | insertion-ordered definition, timeline and export maps | Apache-2.0 OR MIT  |
| `png`          | writing captures and reading comparison inputs         | MIT OR Apache-2.0  |
| `quantette`    | the palette a `bg`/`mg` texture is quantised with      | MIT OR Apache-2.0  |
| `serde_json`   | capture sidecars and comparison metrics                | MIT OR Apache-2.0  |
| `sha2`         | source digests in capture sidecars                     | MIT OR Apache-2.0  |
| `swf`          | pinned Ruffle source-format decoding                   | MIT OR Apache-2.0  |
| `thiserror`    | error types for the adaptation layer                   | MIT OR Apache-2.0  |

The transitive graph resolved by `Cargo.lock` uses only permissive licenses
(Apache-2.0, MIT, BSD-3-Clause, ISC, Zlib, 0BSD, Unlicense and Unicode-3.0).
