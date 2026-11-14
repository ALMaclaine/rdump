# Changelog

## Unreleased

### Engineering baseline (Rust-OE adoption; see docs/rust-oe-decisions.md)

- Edition 2024, resolver 3, MSRV and pinned toolchain Rust 1.98.1; strict workspace lints; `cargo xtask ci`.
- cargo-deny policy; security updates for anyhow, crossbeam-epoch, and tokio; syntect no longer pulls yaml-rust/quick-xml.
- RQL parser rejects queries over 64 KiB, nested deeper than 64, or with more than 1,024 predicates (exit 2) instead of overflowing the stack.
- RQL quoted values: a backslash escapes the next character (`\"`, `\\`); consecutive operators are a syntax error instead of an internal panic.
- CLI: a closed stdout pipe exits 0 quietly; `--output` publishes through `PATH.partial` + rename.
- Config files larger than 1 MiB are rejected before parsing.
- MCP stdio: bounded line reads, at most 64 in-flight requests, bounded progress queue, responses drained on stdin EOF.
- New cargo-fuzz target `fuzz/rql_parse`.

### Contract surface

- Added stable search statuses, coordinate semantics, result kinds, file identity metadata, and semantic skip reasons across SDK and MCP payloads.
- Added machine-readable predicate and language-capability resources plus generated docs under `docs/generated/`.
- Added structured path metadata for machine-readable `find`/path outputs.
- Added MCP continuation tokens backed by cached server-side pages instead of client reruns.

### CLI

- Added `query reference --json`, `query why-no-results`, `query why-file`, `query dialect`, `lang matrix --json`, and `config doctor`.
- Added stable CLI invalid-query exit code `2`.
- Added JSON envelopes with explicit schema version, status, and truncation fields.

### Testing and operations

- Added generated-doc drift checks, shared support-matrix generation, and additional MCP soak coverage.
- Added release regeneration and smoke-check guidance for generated docs and binary UX.
