# Rust-OE adoption decisions

Project-owned record of how rdump applies [Rust-OE](../.rust-oe/INDEX.md) guidance. Managed
content under `.rust-oe/` is distributed by `rust-oe` and must not be edited; decisions,
exceptions, and gaps live here.

- **Adopted revision:** Rust-OE `19e4133c0461129b0f5fdb286abd7b87511242e2`, all 12 bundles
  (`rust-oe.toml`, `rust-oe.lock.json`). Verify with `cargo xtask guidance` (`rust-oe check`).
- **Adopted:** 2026-11-13. **Owner:** rdump maintainer (sole maintainer; also response owner for
  every CI lane and dependency-policy change until a team is named).
- **Revalidate:** on a Rust-OE revision bump, toolchain/MSRV change, dependency or cargo-deny
  update, new trust boundary (input source, subprocess, network), or a release.

## Applicability

| Practice (rule family) | Applies | Where |
| --- | --- | --- |
| Standards / AUTH | yes | whole workspace |
| CI, TOOLS | yes | `.github/workflows/rdump-mcp.yml`, `xtask/`, `tooling/tools.json` |
| API | yes | published crates `rdump`, `rdump-contracts`, `rdump-mcp` (0.1.x) |
| INPUT, FUZZ | yes | RQL queries, config files, searched files, MCP stdio |
| CLI | yes | `rdump` CLI stdout/`--output`, `scripts/regenerate-generated-docs.sh` |
| ACTOR, ASYNC | yes | `rdump-mcp` stdio transport, `rdump` `async` feature |
| DEPS | partly | cargo-deny adopted; cargo-vet deferred (see gaps) |
| TEST | partly | test baseline adopted; mutation/coverage lanes deferred |
| PERF | partly | existing ignored perf harnesses (`perf_smoke`, `highlight_perf`) only |
| SAFE, FFI | policy only | rdump is safe-only (`unsafe_code = "forbid"`); no FFI of its own |
| BUILD | no change | project-local `target/`; no shared cache committed |
| PG, TYPE | not applicable | no PostgreSQL, no batch/columnar engine |

## Toolchain and package contract (standards §1, CI-1..3)

- Edition 2024, resolver 3, `rust-version = "1.98.1"` in `[workspace.package]`.
- `rust-toolchain.toml` pins 1.98.1 = MSRV, so the required CI lane is the MSRV lane.
  A `RUSTUP_TOOLCHAIN` environment override (seen on the maintainer's shell: `1.96.1`) defeats
  the pin; unset it in this repo.
- `Cargo.lock` is committed; required lanes use `--locked`.
- Features: `cargo xtask features` checks `rdump` with default (`cli`), `--no-default-features`,
  and `--no-default-features --features async`; other lanes use `--all-features`.
  Test targets that need a feature declare `required-features` (`api_exports`, `async_api`).

## Lint policy (CI "Lint exceptions")

The rust-template workspace lint set is adopted verbatim in `Cargo.toml`, plus rustdoc link
lints (`broken_intra_doc_links`, `private_intra_doc_links`, `invalid_html_tags`, `bare_urls`,
`redundant_explicit_links`) at deny. `xtask` keeps its relaxed tool policy. ~3,400 findings
were fixed rather than suppressed. The remaining narrow, reasoned exceptions (each an
`#[expect(lint, reason = "...")]`, so a fixed finding fails the build):

| Location | Lint | Reason |
| --- | --- | --- |
| `crates/rdump/src/lib.rs` (clap-derived CLI types) | `missing_docs` | clap turns doc comments into `--help` text; documenting would change CLI output |
| `crates/rdump/src/formatter/raw.rs`, `formatter/report.rs` | `clippy::too_many_arguments` | published 0.1.x function signatures kept for compatibility |
| `crates/rdump/src/backend.rs` `DEFAULT_IGNORE_SET` | `clippy::expect_used` | fixed literal globs; compiled by a unit test |
| `crates/rdump/src/predicates/code_aware/selection.rs` (3 statics) | `clippy::unwrap_used` | literal SQL-dialect regexes |
| `crates/rdump/src/predicates/helpers.rs` `size_in_bytes` | `clippy::as_conversions` | f64→u64 after explicit finite/range check; std has no `TryFrom` |
| `crates/rdump/src/parser.rs` generated `grammar` module | `missing_docs` | pest_derive 2.8.6 emits undocumented `Rule::all_rules` |
| `crates/rdump/tests/perf_smoke.rs` | `clippy::print_stderr` | perf harness publishes timings to the CI perf-review log |

Integration tests link the package's dependency set through `crates/rdump/tests/support/linked_deps.rs`
because `unused_crate_dependencies` is forbidden and each test file is its own crate.

## Dependency and build supply chain (standards §5, DEPS)

- `cargo xtask deny` runs cargo-deny 0.19.8 against `deny.toml`: licenses restricted to those
  present in the shipped graph; crates.io only; dev-dependencies excluded (they do not ship);
  graph targets are the four release targets.
- `[bans.build] allow-build-scripts` lists every build-script crate at its **exact** locked
  version. This is permission to build, not an audit; any `Cargo.lock` change must re-review it.
- Advisories fixed on adoption: anyhow (RUSTSEC-2026-0190), crossbeam-epoch (RUSTSEC-2026-0204),
  tokio (RUSTSEC-2026-0386) via `cargo update`; quick-xml (RUSTSEC-2026-0194/0195) and unmaintained
  yaml-rust removed by disabling syntect's unused `plist-load`/`yaml-load` features.
- **Accepted:** RUSTSEC-2025-0141 (bincode 1.x unmaintained). syntect 5.3 needs it to decode its
  compile-time embedded syntax/theme dumps; rdump never decodes external bincode input.
  Revalidate when syntect drops bincode 1.x.
- Removed `lazy_static`/`once_cell` (std `LazyLock`); `tempfile` and `rayon` are dev-only.
- GitHub Actions are pinned to commit SHAs; the default token is `contents: read`, only `publish`
  gets `contents: write`.

## CI lanes (CI-1..7)

| Lane | Status | Contract |
| --- | --- | --- |
| `test` | required | `cargo xtask ci` on Linux / 1.98.1: fmt, check, features, clippy, test, doctest, deny, doc, generated-docs drift |
| `platforms` | required (macOS), informational (Windows) | `cargo test --workspace --all-targets --all-features --locked`. Release binaries ship for both (CI-6); Windows becomes required after a green baseline run |
| `smoke` | required | release build, `--help` smoke, `cargo publish --dry-run` for `rdump-contracts` |
| `semver` | informational | cargo-semver-checks 0.51.0 vs latest crates.io releases (CI-7); not piloted locally (local 0.48 cannot read rustdoc JSON v60) |
| `fresh-deps` | informational, weekly | `cargo update` on stable with `CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=allow` (CI-4) |
| `perf-review` | tags/manual | existing ignored perf harnesses with env budgets |
| `fuzz-smoke` | manual | 60 s `rql_parse` run on nightly-2026-10-19, crash artifacts kept 7 days |

`release.yml` was removed: it duplicated tag-triggered release publication with deprecated
`actions-rs`. Release assets now come only from the `publish` job (`.tar.gz`/`.zip` per target);
the old `rdump-<os>-amd64` raw-binary asset names are no longer produced.

Branch protection must actually require `test`, `platforms (macos-latest)`, and `smoke`; this
repository cannot verify that setting.

## Review findings fixed (task-triggered practices)

**SAFE.** The edition-2024 migration wrapped test `env::set_var`/`remove_var` in `unsafe`; mutating
the environment in the multi-threaded test harness is unsound. All env mutation is gone: config
tests call `config::global_config_path_from` with explicit inputs, and integration tests re-run
themselves in a child process with `Command::env` (`tests/common.rs` `run_in_child_with_env`).

**INPUT / FUZZ (RQL queries).**
- Deeply nested or very long queries overflowed the stack and aborted the process (reproduced at
  ~1,000 nested parentheses and a 10,000-term chain). `parser::parse_query` now enforces
  `MAX_QUERY_BYTES` (64 KiB), `MAX_QUERY_NESTING` (64), and `MAX_QUERY_PREDICATES` (1,024) before
  any recursion; rejections are "Invalid query syntax" (CLI exit 2). Nesting 64 (not 256) because
  256 overflowed 2 MiB worker-thread stacks in debug builds.
- `fuzz/` adds cargo-fuzz target `rql_parse` (invariants: no panic/abort; every rejection is
  classified; accepted queries normalize to a re-parseable form). Its first runs found three
  defects, each fixed with a unit test and a minimized `fuzz/corpus/rql_parse/regression-*` input:
  1. consecutive operators (`a:1 & & b:2`) reached a pest Pratt-parser panic (previously hidden by
     `catch_unwind`, but printed to stderr and fatal under `panic = "abort"`);
  2. the quoted-value grammar consumed an extra character after `\"`, so a value ending in an
     escaped quote could not be parsed or round-tripped. A backslash now escapes the next
     character, matching `unescape_value`, and normalization escapes backslashes;
  3. normalization left values starting with a quote character unquoted, changing their meaning.
  After the fixes: 3.3 M executions / 300 s with no finding (local, nightly-2026-10-19).
- Other arithmetic fixes: `modified:` amount overflow (debug panic / release wrap) is now an
  error; oversized/non-finite `size:` values are rejected; pre-epoch mtimes no longer wrap.
- User regexes: `matches:` uses a 10 MiB compiled-size limit and a 200 ms evaluation budget.

**INPUT (files).** Config files are read through a 1 MiB bound before TOML parsing
(`config::MAX_CONFIG_FILE_BYTES`), including `rdump preset add/remove`.

**CLI.**
- CLI-5: a closed downstream pipe (`rdump search … | head`) used to panic (exit 101) or report
  "Broken pipe". BrokenPipe anywhere in the error chain now exits 0 with no stderr. Other write
  failures exit 1 with the full context chain. Exit 2 remains invalid query/request.
- CLI-4: `--output PATH` writes `PATH.partial`, then renames over `PATH`; on failure the partial file
  remains and the previous `PATH` is untouched. Consequences: a symlinked destination is replaced
  rather than written through, and the new file gets default permissions. FIFOs/devices are still
  written directly. `config::save_config*` and `scripts/regenerate-generated-docs.sh` use the same
  partial-then-rename publication.
- Tests: `crates/rdump/tests/cli_output_contract.rs`.

**ACTOR / ASYNC / INPUT (MCP stdio, `crates/rdump-mcp/src/stdio.rs`).**
- Lines are read through a bounded reader that stops buffering at `MAX_MESSAGE_SIZE` (10 MiB),
  discards the rest, and answers `invalid_request` (previously the whole line was buffered first).
  Non-UTF-8 lines now get the same error instead of ending the session.
- At most `MAX_IN_FLIGHT_REQUESTS` (64) requests run; at capacity the server stops reading stdin.
- Progress notifications use a bounded queue (256) and are dropped when full (advisory).
- On stdin EOF, in-flight requests finish and their responses are written before shutdown
  (previously dropped).
- Session paging no longer holds the session-cache mutex across a search page.

**Windows build.** `lib.rs`/`request.rs` imported `PathBuf` only under `cfg(unix)` while using it
unconditionally; fixed.

## Open gaps and accepted risks

| Gap | Rule | Owner decision needed |
| --- | --- | --- |
| MCP clients get the server process's full filesystem read access (any `root`), and may pass `null` limits for unlimited output | INPUT-5/-6, standards §9 | decide confinement/allow-list and maximum output caps |
| MCP request types are open schemas (no `deny_unknown_fields`); `query`/`root`/`presets` only bounded by the 10 MiB message cap | INPUT-6 | choose closed vs open wire contract per type |
| Searched file content: size checked from metadata, then read unbounded (TOCTOU if the file grows); `.gitignore`/`.rdumpignore` read unbounded | INPUT-1 | bounded read in `content.rs` |
| `classify_error_message` classifies by message substring (a path containing "query" can exit 2) | CLI-2 | typed error classification |
| `SearchResultMetadata.fingerprint` uses `DefaultHasher` (not stable across Rust releases) | API-8 | documented; choose a stable hash if persisted |
| cargo-vet not adopted | DEPS | audit criteria, imports, exemptions owner |
| Mutation/coverage/CRAP lanes not adopted (`cargo xtask mutants/coverage/crap` exist) | TEST | name a module scope and budget first |
| semver lane not piloted locally; Windows lane informational | CI-6/-7 | first CI runs establish baselines |
| `rust-oe check` not in GitHub CI (rust-oe-cli is on the private Kellnr registry) | TOOLS | run `cargo xtask guidance` locally before release |
| Private vulnerability reporting route / SECURITY.md absent | standards §8 | select a route and supported-version policy |
