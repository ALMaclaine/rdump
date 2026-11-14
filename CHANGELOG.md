# Changelog

## Unreleased

### Compatibility classification (Rust-OE CI-7)

cargo-semver-checks 0.51.0 against `main`: the only API break is `copy_impl_added` (public
types now derive `Copy`, required by the workspace `missing_copy_implementations` lint):
`rdump::{ConfigArgs, ColorChoice, Format}`, `rdump_contracts::{Limits, ErrorCode}`,
`rdump_mcp::limits::ResolvedLimits`. Together with the behavior changes below, release this
as **0.2.0** for `rdump`, `rdump-contracts`, and `rdump-mcp` (0.x minor = breaking). The
crates.io baseline for `rdump-mcp` is still 0.1.0, which reports older removals as well.

### Behavior changes

- Result `fingerprint` values change once: they are now FNV-1a over a fixed encoding and stay
  reproducible across rdump builds, Rust releases, and platforms.
- MCP: `null` limits mean the server maximum (`SERVER_MAX_*`), not unbounded; long string
  fields are rejected; `RDUMP_MCP_ALLOWED_ROOTS` optionally restricts search roots.
- Errors are classified from explicit types first: an I/O error on a path containing
  "query" now exits 1, and query errors wrapped in context still exit 2.
- Files that grow past 10 MiB between metadata and read are skipped as too large; root
  `.gitignore`/`.rdumpignore` files over 1 MiB are ignored.
- Release assets: `release.yml` removed; only the `publish` job's archives are produced.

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
