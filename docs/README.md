# Documentation

## Concepts

- [architecture.md](architecture.md) — package boundaries, build pipeline,
  runtime contract, timing policy, and limits.
- [provenance.md](provenance.md) — what is hashed, the effective manifest
  projection, reuse rules, and the playground lock.

## Workflow

- [conversion.md](conversion.md) — commands, inputs and outputs, recipes,
  profiles, the delivery contract, publication, and compressed binary scenes.
- [maps.md](maps.md) — map conversion, scene layers and anchors, placement
  configuration, the asset contract, and validation.
- [optimization.md](optimization.md) — the size and refinement passes, the Godot
  tools they drive, their quality gates, and how to measure them.
- [verification.md](verification.md) — the full command set: suite, corpus
  conversion, reproducibility, playground checks, and the downstream wheel and
  clean-project smoke test.

## Rust workspace

The Rust implementation is built alongside the Python pipeline, which remains
the production path until the cutover commit.

- [ruffle.md](ruffle.md) — the pinned Ruffle revision, the adaptation boundary,
  and the reference render oracle.

## Runtime

- [runtime.md](runtime.md) — `SymbolCharacter2D` and `MapScene2D`, the
  `animation.zip` schema-4 payload, the catalogs, and material/effect semantics.

## Repository

- [../AGENTS.md](../AGENTS.md) — package boundaries, asset rules, validation
  commands, and commit conventions.
- [../README.md](../README.md) — setup, build, and playground commands.
