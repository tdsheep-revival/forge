# tdsheep-forge

Manifest-driven SWF-to-Godot build pipeline, written in Rust. It reads authored
Flash libraries, compiles their vector artwork and timelines offline, and
publishes one self-contained `framewright/` resource tree that a Godot project
consumes at `res://framewright/...`.

The SWF format is implemented by the pinned [Ruffle](https://github.com/ruffle-rs/ruffle)
crates; this repository owns the conversion, not a second decoder. Godot
serializes the resources: the build drives a locally compiled GDExtension that
constructs, saves, reloads and verifies every scene.

## Layout

```text
crates/framewright/            SWF adaptation, draw paths, SVG, timelines, ABC
crates/tdsheep-forge/          the application and the `tdsheep-forge` binary
crates/forge-godot/            build-time GDExtension and its fixed host project
crates/framewright-reference/  reference render oracle (tooling, not delivered)
runtime/                       delivered GDScript, shaders and their .uid files
docs/                          architecture, contracts and verification
playground/                    tracked Godot project that consumes a delivery
inputs/                        local sources and `sys_config.json` (never tracked)
outputs/                       local deliveries and intermediates (never tracked)
```

## Requirements

- Rust 1.99 (pinned by `rust-toolchain.toml`).
- Nightly rustfmt, used by the format recipes:
  `rustup toolchain install nightly --component rustfmt`.
- Godot 4.7 on `PATH`, plus `resvg` for rasterising baked effects.
- A JRE on `PATH` **only** to build `crates/framewright-reference`, whose player
  stack compiles ActionScript at build time. The library and the application do
  not link the player and never need Java.

## Commands

```sh
just check                 # fmt-check, clippy -D warnings, typos, workspace tests
just build-all             # build the extension, convert every recipe
just sync                  # verify the delivery and mirror it into the playground
cargo run --release --locked -p tdsheep-forge -- build monsters
cargo run --release --locked -p tdsheep-forge -- build maps --profile size
```

`just build-all` and `just sync` use the default paths; every command accepts
`--assets-dir`, `--manifest`, `--delivery-dir`, `--intermediate-dir`,
`--only`, `--force` and `--profile`. Exit codes are 0 for a build that converted
or reused everything, 1 when a resource failed, and 2 for a usage or manifest
error.

Populate `inputs/swf/` and `inputs/sys_config.json` from your own sources first;
the repository tracks only their placeholders, because raw game assets and their
converted derivatives are never covered by this project's license.
