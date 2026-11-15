# Rust-OE adoption decisions

Project-owned record of how rdump applies [Rust-OE](../.rust-oe/INDEX.md) guidance. Managed
content under `.rust-oe/` is distributed by `rust-oe` and must not be edited; decisions,
exceptions, and gaps live here.

- **Adopted revision:** Rust-OE `19e4133c0461129b0f5fdb286abd7b87511242e2`, all 12 bundles
  (`rust-oe.toml`, `rust-oe.lock.json`). Verify with `cargo xtask guidance` (`rust-oe check`); CI runs the offline
  `cargo xtask guidance-lock` subset (managed-file digests, unrecorded files, `AGENTS.md` block,
  bundle revisions) as part of `cargo xtask ci`.
- **Adopted:** 2026-11-13. **Owner:** rdump maintainer (repository admin; also response owner for
  every CI lane and dependency-policy change until a team is named). The repository also has a
  second collaborator with `write` access, so review and release gates must be enforced by
  GitHub settings, not by convention (see Release).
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
| DEPS | yes | cargo-deny gate; cargo-vet store with public audit imports (informational lane) |
| TEST | yes | test baseline; coverage/CRAP baseline and worklist applied; scoped mutation pilot |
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
| `crates/rdump-mcp/src/stdio.rs` transport loop | `clippy::too_many_lines` | one `select!` loop owns the transport state (in-flight map, drain deadline, writers) |
| `crates/rdump/tests/modified_predicate.rs` fixture helpers | `clippy::expect_used` | `allow-expect-in-tests` covers only `#[test]` functions; setup failure should abort |

Integration tests link the package's dependency set through `crates/rdump/tests/support/linked_deps.rs`
because `unused_crate_dependencies` is forbidden and each test file is its own crate.

## Dependency and build supply chain (standards §5, DEPS)

- `cargo xtask deny` runs cargo-deny 0.19.8 against `deny.toml`: licenses restricted to those
  present in the shipped graph; crates.io only; dev-dependencies excluded (they do not ship);
  graph targets are the four release targets. It then runs `deny-dev.toml` (bans, sources,
  advisories) over the dev graph too, because dev build scripts and proc macros run on every
  build. That pass found 12 advisories (rustls, aws-lc, h2 via the `turbomcp-client` test
  client), fixed by `cargo update`; `pin-utils` (unmaintained, dev-only) is ignored with a reason.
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
| `smoke` | required | release build, `--help` smoke, `cargo publish --dry-run --workspace --exclude xtask` (every publishable crate; `rdump-mcp` previously could not be packaged) |
| `semver` | informational | cargo-semver-checks 0.51.0 vs latest crates.io releases (CI-7). Piloted locally against `main` (via `--baseline-root`; `--baseline-rev` fails on the `/non/existent/file` test-fixture symlink): `copy_impl_added`, `enum_marked_non_exhaustive` and `*_now_doc_hidden` majors in all three crates (complete list in CHANGELOG) → release as 0.2.0 |
| `vet` | informational | `cargo vet --locked --no-minimize-exemptions` (cargo-vet 0.10.2) |
| `stable` | informational, PRs | current stable compiler on the locked graph: clippy `-D warnings` + tests (separates compiler changes from dependency changes) |
| `fresh-deps` | informational, weekly | `cargo update` on stable with `CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=allow` (CI-4) |
| `perf-review` | tags/manual | ignored perf harnesses, `--release`, `--test-threads=1`, result counts asserted; one warm-up then the median of 5 samples against budgets ~5x the local release median (metadata 14, semantic 20, mixed 21, path 11, large summary 140, large path 240 ms), including both large-repo cases; failures print the exact reproduction command |
| `fuzz-smoke` | weekly + manual, **fails the run** | builds every harness, lockfile drift check, runs `rql_parse` and `preset_expansion` (`-max_len=65536 -rss_limit_mb=2048`) on nightly-2026-10-19, crash artifacts kept 7 days. Checked-in seeds are also replayed on every push by `tests/fuzz_seed_replay.rs` |
| `advisories` | weekly | RustSec scan (`cargo deny ... advisories`) of the shipped and dev graphs against the locked `main` |

The required `test` lane runs clippy and rustdoc with `-D warnings`, and `cargo xtask toolchain-pins` checks that every `1.98.1` pin (workflow env and inputs, `rust-version`) agrees with `rust-toolchain.toml` and the nightly with `tooling/tools.json`.

`release.yml` was removed: it duplicated tag-triggered release publication with deprecated
`actions-rs`. The old `rdump-<os>-amd64` raw-binary asset names are no longer produced.

### Release (standards §8, §10)

- **Lockstep versions.** All three published crates share one version (starting at 0.2.0);
  `scripts/check-release-tag.sh` fails the release unless the tag equals every crate version.
- **Exact internal requirements** (`rdump-mcp` → `rdump`, `rdump` → `rdump-contracts` are
  `=X.Y.Z`): `rdump-mcp` uses `rdump`'s `#[doc(hidden)]` modules, so a caret requirement let
  `cargo install rdump-mcp` resolve an incompatible `rdump`.
- **Local, two steps, never pushes `main`:** `scripts/release.sh prepare X.Y.Z` (from `main`
  identical to `origin/main`, clean tree, `## [X.Y.Z]` CHANGELOG section, unused tag) bumps all
  three crates and their internal requirements, runs `cargo xtask ci`, commits on
  `release/vX.Y.Z` and pushes that branch for a PR. After the PR merges,
  `scripts/release.sh tag X.Y.Z` tags the merged `origin/main` and pushes only the tag. Neither
  step publishes.
- **CI:** `release-build` (matrix, read-only token, no secrets, `persist-credentials: false`)
  builds archives, records a `.sha256` per archive, and uploads them; dependency build scripts and
  proc macros never run next to the registry token. `scripts/check-tag-on-main.sh` requires the
  tagged commit to be reachable from `main` (in `release-build` and again in `publish`). Windows
  test failures block tag runs (they stay informational on branches). `publish` (single job,
  `environment: release`, `concurrency: publish`) checks the tag again, downloads the four
  artifacts by exact name, verifies the exact file set and every recorded digest
  (`scripts/verify-release-artifacts.sh`, which then writes `SHA256SUMS`), runs `scripts/publish-crates.sh`
  (`cargo publish --no-verify`; packaging is verified by `smoke`), then creates the GitHub release
  with every asset at once.
- `scripts/publish-crates.sh` is idempotent: it checks the crates.io sparse index with an
  identifying User-Agent (the old API check got HTTP 403 for curl's default User-Agent, so it never
  skipped published crates), treats "already exists" as success and an index 404 as "not yet published", and retries
  only HTTP 5xx/429 and network failures. A partially failed release is recovered by re-running the `publish` job.
- Tag and target names reach shell steps only through `env:`, never `${{ }}` inside `run:`.

**Owner configuration required** (not representable in the repo): move `CARGO_REGISTRY_TOKEN`
from a repository secret to a secret of the `release` environment (environment reviewers do not
guard repository secrets: any workflow on any pushed branch can read a repository secret), or
switch to crates.io trusted publishing; give the `release` environment required reviewers and
restrict its deployments to protected `v*` tags; add a ruleset on `main` requiring `test`, `platforms (macos-latest)`, `smoke`
and code-owner review; protect `v*` tags; enable private vulnerability reporting; prefer crates.io
trusted publishing (OIDC) over the stored `CARGO_REGISTRY_TOKEN`. Verified 2026-11-14 via the
GitHub API: `main` has no branch protection or rulesets, private vulnerability reporting is
disabled, the `release` environment does not exist yet, and `CARGO_REGISTRY_TOKEN` is a
repository secret. The ruleset must let the release PR merge normally; `release.sh` no longer
pushes `main` directly.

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
- CLI-4: `--output PATH` writes a uniquely named `PATH.<pid>-<seq>-<nanos>.partial` created with
  `create_new` (O_EXCL; `crates/rdump/src/atomic_write.rs`), then renames over `PATH`; on failure
  the partial file remains and the previous `PATH` is untouched. Consequences: neither the
  destination nor a pre-existing `*.partial` symlink is written through (the fixed `PATH.partial`
  name used to follow a planted symlink — fixed in the third pass), and the new file gets default
  permissions. FIFOs/devices are still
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

## Second pass (gaps closed)

| Former gap | Rule | Resolution |
| --- | --- | --- |
| Searched content read unbounded after a metadata check; root ignore files unbounded | INPUT-1 | Real-fs reads stop at `MAX_FILE_SIZE` + 1 and over-limit bytes are skipped as too large; ignore files read through `MAX_IGNORE_FILE_BYTES` (1 MiB), larger treated as absent. Boundary tests in `content.rs`/`backend.rs` |
| Substring error classification | CLI-2 | `request::ClassifiedError` marks parser, predicate-validation, and budget errors at their source; `classify_error` uses explicit classes, then I/O → `SearchExecution`, then the legacy heuristic. CLI and MCP use it |
| MCP `null` limits = unbounded output | INPUT-1 | `limits::cap_limits` applies `SERVER_MAX_*` ceilings (8 MiB total bytes, 10,000 results, …); unset keeps defaults |
| MCP filesystem reach | INPUT-5 | Opt-in `RDUMP_MCP_ALLOWED_ROOTS` (canonical-path prefix check, e2e tested). Default remains the process's own access; documented in SECURITY.md and the threat model |
| Open MCP schemas with unbounded strings | INPUT-6 | Schemas stay **open** (deliberate: MCP clients add fields across protocol versions); `root`, `presets`, `continuation_token`, `language_override` have independent bounds; `query` is bounded by the parser |
| Unstable fingerprint | API-8 | FNV-1a over a fixed byte encoding with a golden test (independently recomputed). The in-memory MCP session checksum still uses `DefaultHasher`: it never leaves the process |
| No coverage/complexity evidence | TEST-2/3 | Baseline 82.7% regions / 83.0% lines; worklist: `run_query` CRAP 1788 → 14 (split per action + contract tests), formatter paths 0% → 70–85%, MCP dispatch → 100%. After: 85.4% regions / 85.8% lines; summed CRAP 5,207 → 2,781. No threshold gate selected |
| No mutation evidence | TEST-4/5 | Pilot: cargo-mutants 27.1.0 on `parser.rs` with lib tests, isolated copies, one job, 60 s per mutant (~4 min): first run 29 caught / **7 missed** / 6 unviable. Triage: all 7 were missing observable assertions (canonical `normalize_query` output, `quote_if_needed` quoting rules, depth decrement on `)`); contract tests added; re-run **36 caught / 0 missed**. No PR mutation lane yet (budget not measured beyond this file) |
| cargo-vet not adopted | DEPS | Store in `supply-chain/`; imports: actix, ariel-os, bytecode-alliance, embark-studios, fermyon, google, isrg, mozilla, zcash (the full public cargo-vet registry). Third pass: per-crate `trusted` entries (safe-to-deploy, expiring 2027-11-14) for the 87 crates whose publisher is trusted *for that crate* by at least two imported organizations; no `trust --all`. Result: 226 fully audited, 1 partially, **179 exemptions** (rdump's own crates are `audit-as-crates-io = false`, removing three self-exemptions; the dev-only security updates moved four exemptions to the fixed versions and added one for `h2` 0.4.20, whose publisher differs from the trusted one) (from `cargo vet init` + `prune`; these are *not* audits). Owner reviews them over time; never add exemptions to make CI pass. No `certify` entries were added: an audit records a named human reviewer |
| No security policy | standards §8 | `SECURITY.md` (GitHub private vulnerability reporting — must be enabled by the owner; latest published minor supported) |
| No threat model / owners | standards §10 | `docs/threat-model.md`; `.github/CODEOWNERS` (routing only until a ruleset requires it) |

## Third pass: independent audit (2026-11-14)

Five reviewers audited the tree against the adopted practices without seeing earlier
conclusions (CLI/INPUT/FUZZ; ACTOR/ASYNC/PERF; API/standards; SAFE/FFI/TEST; CI/DEPS/TOOLS).
Each finding below was reproduced (or confirmed in code) and fixed. The fourth pass found that two of these fixes were incomplete (budget truncation was silent outside JSON; the planted-symlink test could not fail); see below.

| Finding | Rule | Fix |
| --- | --- | --- |
| Quoted `)` lowered the counted nesting depth: a 7.7 KB query overflowed the stack (CLI and MCP server aborted) — contradicted the B1 "mitigated" record | INPUT-1/2 | depth counted on tokens, skipping quoted spans; 2 MiB-stack tests; fuzz harness now runs on a 2 MiB thread with limit seeds |
| Repository `.rdump.toml` preset includes expanded exponentially (>6 GB) or overflowed the stack | INPUT-1, B5 | include depth 32, 256 presets, checked expansion budget (64 KiB / 1,024 clauses) |
| Fixed-name `PATH.partial` followed a planted symlink (`preset add` could overwrite `~/.bashrc`) — contradicted the CLI-4 record | CLI-4, INPUT-5 | exclusive unique temp files (`atomic_write.rs`), script uses `mktemp` |
| Budget overrun under `skip_errors` returned partial results as complete; idle time between pages consumed the budget | standards §3/§6 | terminal budget, `truncation_reason: "execution_budget"`, active-time clock, discovery inside the budget |
| tree-sitter parse/query ignored budgets (27 s on a 400 KB file) | FFI, standards §9 | `parse_with_options` / `matches_with_options` progress deadlines |
| Highlighting (syntect/Oniguruma) quadratic on long lines (>2 min) | FFI, PERF | 4 KiB line / 1 MiB content caps |
| Error causes flattened to strings, so I/O errors under `query/` or `cancelled/` paths were misclassified — contradicted the second-pass record | CLI-1/2, API-8 | `.context` everywhere, `ClassifiedError` keeps its source; classification at source in planner/config/engine |
| MCP `notifications/cancelled` returned `method_not_found` and cancelled nothing; notifications were answered; drain on EOF unbounded | ACTOR | in-flight cancellation map, no replies to notifications, `"id": null` errors, 60 s default budget, bounded drain, clean exit on broken stdout |
| Published limits JSON Schema described the Rust enum, not the wire format; `Unset` round-tripped to `Unlimited` | API-8 | manual schema, `skip_serializing_if`, golden tests |
| Profiles overrode explicit `error_mode`; `SearchRequest::default()` disagreed with serde | API | `Option<ErrorMode>`, manual `Default` |
| `rdump-mcp` could not be packaged (`include_str!` outside the crate); smoke dry-ran one crate | standards §1 | docs moved into the crate; workspace dry run |
| Release: crates.io check always 403 (default curl UA); `release.sh` published locally before CI, bumped one crate, tagged the default branch; token present during dependency builds | standards §8/§10 | see Release |
| `eyj` substring hid ordinary files (`keyJson`) | INPUT | JWT-shaped match + negative tests |
| Mutants on the file-size limit survived; preset tests wrote a tracked file; sleep/timezone-based tests | TEST | pinned constant + boundary tests; isolated config dir; explicit mtimes |

Decisions recorded in this pass:

- **`Copy` stays** on the plain value types listed in CHANGELOG; `missing_copy_implementations`
  stays `forbid` (an `#[expect]` cannot override `forbid`). 0.2.0 is breaking regardless.
- **`#[non_exhaustive]`** is applied to evolving *enums* only. Structs with public fields
  (`SearchOptions`, `SearchRequest`, …) stay constructible with literals; `OutputMode` stays
  exhaustive because it selects the result shape and callers construct, not match, it.
- **Dependency types:** `rdump::evaluator` and `rdump::predicates` expose tree-sitter types and
  are `#[doc(hidden)]`, outside semver. `anyhow::Error` in the public API and `schemars`
  `JsonSchema` impls are accepted.
- **Grammar:** an unquoted value still absorbs `|`/`&` (`ext:rs|ext:py` is one `ext` predicate);
  changing it would silently change existing queries. Quote values or use spaces.
- **Exit codes:** operational failure, cancellation, and internal errors exit 1; invalid
  query/request exits 2. (Fourth pass: an exhausted execution budget now exits 3.)
- **`RDUMP_MAX_SEARCH_MILLIS`** stays as a library-level fallback (now documented on the budget
  fields); `None` or `0` defers to it.
- **No tracing subscriber** in `rdump-mcp`: it would add `tracing-subscriber`; turbomcp's
  `tracing` diagnostics are dropped. Revisit with a dependency review.
- **Deferred:** exit-status-only assertions in some Go/Python/Java language tests.

## Fourth pass: independent audit by practice (2026-11-15)

Five reviewers each applied one group of practices to the whole workspace (cli; api + storage;
async + observability; verification + unsafe; dependencies + tools + standards), reproducing
findings against release builds. Every fix below has a regression test, and each test was checked
to fail with the fix reverted.

| Finding | Rule | Fix |
| --- | --- | --- |
| Text formats cut short by the budget, or missing unreadable files, printed a subset, exited 0, said nothing (5 of 37 results at 150 ms); `-o` published it | CLI-1/2/4 | stderr summary whenever status is not full success; exhausted budget exits **3** in every format |
| A FIFO named `.rdump.toml` in any ancestor of an absolute root hung the CLI and the MCP server (cancel ignored; search slot held) | INPUT-1/5 | local config read only at the search root; candidates must be regular files owned by the current user (local: not a symlink), re-checked after open |
| Ancestor `.rdump.toml` redefined presets; the "global" config was `<cwd>/.rdump/config.toml` (repo-controlled) | INPUT-5 | root-only lookup; global file is `<platform config dir>/rdump/config.toml` (`legacy_global_config_ignored` diagnostic) |
| Preset metadata copied into every including preset: a 616 KB `.rdump.toml` reached 12.4 GB | INPUT-1, B5 | 16 MiB total resolution cap (`MAX_RESOLVED_PRESET_BYTES`); `preset_expansion` fuzz target + regression seed |
| `preset add` wrote through a symlinked `.rdump/`, made a 0600 file 0644, dropped unknown keys | CLI-4 | refuse symlinked config dirs and files with unmanaged keys; publication keeps the destination mode |
| Escape sequences in file names and (on a terminal) content reached the terminal | INPUT-2 | control characters escaped in human formats and stderr; neutralized in content on a TTY |
| Planted-symlink regression test planted the old fixed name, so reverting `create_new` passed | TEST-5, CLI-4 | name seam; planted symlink at the first candidate; collision/exhaustion tests |
| Semantic `regex`/`wildcard` compiled the pattern per capture (26 s); invalid patterns matched nothing, exit 0; no tests | INPUT, PERF | compiled once per predicate with size and DFA limits; invalid → exit 2; `query validate` runs the same checks |
| MCP: a client not reading stdout defeated the shutdown bound (alive 30 s after EOF) | ACTOR, ASYNC | dedicated writer task; drain/grace deadlines abandon unread output |
| MCP: duplicate in-flight ids made a search uncancellable; `1` and `"1"` collided | ACTOR | duplicate → `invalid_request`; ids keyed by JSON value |
| MCP: cancel did not reach a search queued for a permit (unrelated request delayed 38 s) | ACTOR, ASYNC | permit wait selects on a per-request cancellation notify |
| MCP: `execution_budget_ms: 0` disabled the server budget | standards §3 | 0 → server default; clamp to 600 s (`RDUMP_MCP_MAX_EXECUTION_BUDGET_MS`) |
| MCP: orphaned sessions after a late cancel; panicking handlers never answered; cache bounded by count only | ACTOR | session dropped; internal-error reply; 256 MiB byte cap |
| Async API: a slow consumer spent the execution budget | ASYNC | clock paused while blocked on the channel |
| Wire enums rejected unknown variants, so an additive server change broke every typed client | API-8 | deserialize-only `Unknown` on `SearchStatus`, `ErrorCode`, `SemanticSkipReason`, `ProgressEvent` |
| `ClassifiedError::source()` skipped the wrapped error: `chain()` could not see an `io::Error` (doc said it could) | API-8, CLI-2 | the wrapped error is the source; class label in `Display` |
| Typos inside `limits` / SDK `SearchRequest` silently ignored | standards §2 | `deny_unknown_fields` on `Limits` and `SearchRequest` (MCP top-level args stay open) |
| `rdump-mcp` depended on `rdump`'s hidden modules through a caret requirement | standards §1 | exact `=X.Y.Z` internal requirements |
| Semver record incomplete (said "only `copy_impl_added`") | CI-7 | full list in CHANGELOG; pest `Rule`/`RqlParser`/`Parser` re-export `#[doc(hidden)]` |
| Required lane passed with rustc warnings | CI-2 | clippy and rustdoc `-D warnings` |
| Release artifacts merged by pattern and checksummed after download; tags off `main` published; Windows published untested | standards §8 | exact artifact names, per-archive digests verified, tag-on-main check, Windows blocks tag runs |
| `fuzz-smoke` could never fail; seeds never replayed; perf budgets 40-80x loose, large cases unchecked | FUZZ-4/5, OBS | see CI lanes |

Decisions recorded in this pass:

- **Exit 3** means "results incomplete because the execution budget ran out". Results missing
  only because per-file errors were skipped (`skip_errors`, the default) still exit 0, with the
  mandatory stderr summary.
- **Config scope:** `.rdump.toml` is read only at the search root (the behaviour `.` already
  had). No automatic migration of the old `<cwd>/.rdump/config.toml`.
- **`Unknown` variants** are never produced by rdump; adding a wire variant is a minor change.
- **turbomcp types** are exposed only through `#[doc(hidden)]` `rdump_mcp` modules (needed by
  the binary and integration tests) and the `McpHandler` impl.
- **Semantic budget exhaustion** reports `partial_success` with `truncated: false`: the search
  visited every file, but some files' semantic results are incomplete.

## Open gaps and accepted risks

| Gap | Rule | Owner decision needed |
| --- | --- | --- |
| 179 cargo-vet exemptions are unaudited; publisher trust expires 2027-11-14 | DEPS | review/replace with audits or imports; decide when `vet` becomes required |
| Windows test lane informational; macOS/Windows/`/dev/full` tests not run in CI yet | CI-6 | promote after the first green runs |
| MCP root confinement is opt-in and lexical (canonical prefix), not race-free | INPUT-5 | set `RDUMP_MCP_ALLOWED_ROOTS` in deployments; OS sandboxing if stronger isolation is needed |
| Full `rust-oe check` not in GitHub CI (rust-oe-cli is on the private Kellnr registry); CI runs the offline `guidance-lock` subset, which cannot see upstream changes or recompute the config fingerprint | TOOLS | run `cargo xtask guidance` locally before release |
| No branch protection, rulesets, tag protection or `release` environment reviewers (verified 2026-11-14); private vulnerability reporting disabled | CI, standards §8, §10 | owner configures them (see Release) |
| `x86_64-apple-darwin` binaries are cross-built on arm64 `macos-latest` and never tested | CI-6 | add an Intel macOS runner to `platforms` or accept |
| Version bump to 0.2.0 not performed | CI-7 | `scripts/release.sh prepare 0.2.0`, merge the PR, then `scripts/release.sh tag 0.2.0` |
| The reworked workflow has never run on GitHub (branch not pushed) | CI, TOOLS | push and record a green run, plus a `workflow_dispatch` of semver, vet, fuzz-smoke and perf-review |
| `CARGO_REGISTRY_TOKEN` is repository-scoped | standards §10 | move it to the `release` environment or use trusted publishing |
| Config candidates are checked then opened (check/open race); a swap is re-checked after open | INPUT-5 | accepted |
| MCP: a client that leaves all 64 in-flight responses unread stops the server reading stdin until stdout drains or closes | ASYNC | accepted (ordinary backpressure); shutdown stays bounded |
