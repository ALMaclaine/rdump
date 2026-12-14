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
- License: `MIT OR Apache-2.0` (owner decision, 2026-12-02), declared once in
  `[workspace.package]`. `LICENSE-MIT` and `LICENSE-APACHE` at the root are the edited copies;
  each crate directory holds identical copies so `cargo package` ships them, and the release
  archives carry them next to the binary. `cargo xtask package-contents` fails if a package
  lacks them or a copy differs.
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
| `fuzz-smoke` | weekly + manual, **fails the run** | `cargo fetch --locked` and the lockfile drift check before an offline build of every harness, then runs `rql_parse` and `preset_expansion` (`-max_len=65536 -rss_limit_mb=2048`) on nightly-2026-10-19, crash artifacts kept 7 days. Checked-in seeds of both corpora (including the preset amplification regression) are also replayed on every push by `tests/fuzz_seed_replay.rs`; the preset harness passes no global config, so it is deterministic |
| `minimal-versions` | informational, weekly | `-Z direct-minimal-versions` on the pinned nightly (rdump and rdump-contracts resolve; rdump-mcp is blocked by turbomcp's own internal version mismatch) |
| `advisories` | weekly | RustSec scan (`cargo deny ... advisories`) of the shipped and dev graphs against the locked `main` |

The required `test` lane runs clippy and rustdoc with `-D warnings`, `cargo xtask proc-macros` (registry proc macros allow-listed at exact versions in `supply-chain/proc-macros.toml`), `cargo xtask cargo-aliases` (no `.cargo` alias may shadow deny, vet, fuzz, …), cargo-deny over the workspace, dev and fuzz graphs, and `cargo xtask toolchain-pins` checks that every `1.98.1` pin (workflow env and inputs, `rust-version`) agrees with `rust-toolchain.toml` and the nightly with `tooling/tools.json`.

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
  any recursion; rejections are "invalid query syntax" (CLI exit 2). Nesting 64 (not 256) because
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
  `DiagnosticKind`, `ContentSkipReason` and `ContentState` are response-side and will grow
  (XML, outline and `changed:` add diagnostics), so they are `#[non_exhaustive]`. New
  `Format`/`OutputMode` variants and `Limits`/`SearchItem` fields must therefore land before
  0.2.0 is tagged.
- **Context packing (Repomix comparison, 2026-11-16).** Adopted on rdump's terms (applied to
  query results, not whole-repo dumps): token estimates and budgets, `--format xml`, `changed:`,
  then outline, pack and a library `Renderer` trait. Not adopted: remote cloning, per-file
  processor commands, configs written as code, `--watch`, `--copy`, split output. CLI templates
  are deferred past 0.2.0 (see Open gaps).
  - **Token estimates:** `bytes_div_4` only, with no tokenizer dependency (Claude's tokenizer is
    not available offline; tiktoken tables add megabytes and vet work). Responses name the
    estimator, so a later one is visible. The library and MCP budget the result text; the CLI
    budgets its rendered output, since that is what lands in a prompt (JSON follows the
    library). A token cut exits 0 by default, because the caller chose the budget, and 3 with
    `--fail-over-budget`, keeping "a budget made the results incomplete" as one status.
  - **XML:** replacement counts are a per-document `replaced_chars` attribute, not a
    `DiagnosticKind`, because renderers receive `&SearchReport` and diagnostics are logged
    before rendering. Parsers normalise CR to LF inside XML content, so the contract is
    well-formed output, not byte fidelity.
  - **`changed:`:** untracked, non-ignored files count ("what I am working on" includes new
    files). Bare `changed:` is not valid RQL (every value needs a character), so the worktree
    scope is `changed:worktree` or `changed:""`; a branch named `staged` or `worktree` is
    written `refs/heads/staged`. git is a subprocess, not `git2`, to keep the dependency graph
    small; hardening and the accepted filter-driver residual are in the threat model (B9).
  - **Outline:** definitions come from each profile's own definition queries, so no new grammar
    knowledge is needed. The signature is the definition's text up to its body (first line
    where there is none). The default lists the definitions containing a match, which answers
    "where are my matches" with context; whole-file results list everything. Elixir, Haskell
    and Zig get no outline because their definition queries are identifier-wide; fixing that
    means rewriting those profiles. The CLI computes outlines after the search from loaded
    content (the parse gate bounds the second parse). `--no-headers` keeps its documented
    meaning (`--format cat`). Outline inside XML and Markdown comes with `--format pack`.
  - **Pack:** built from the existing pieces (the XML document writer, the snippet and outline
    bodies), so there is one escaping path. The budget covers the whole pack: fixed parts
    measured at their largest plus each document's own tree lines as an upper bound, so a pack
    stays within `--token-budget` apart from the always-kept first document. Instructions
    follow symlinks because the user names the path, unlike repository-controlled files. The
    tree lists matched files only; a full-repo tree walk was not adopted. CLI only for now.
  - **Pack diffs:** one names run and one patch run per pack (not per file), matched by exact
    header, so a misparse can only blank a diff, never misattribute it. The base follows the
    query's `changed:` scope, so `changed:staged` packs show staged diffs. Untracked files carry
    no diff, because their content is the change. Not fuzzed: diffs exist only after running
    git; hostile diff text is covered by unit tests that parse the XML and check fences.
  - **Comment removal:** node kinds enumerated from every bundled grammar, not taken from the
    `comment:` queries (JavaScript's includes regex literals). Comment nodes inside strings,
    attribute values or raw text are kept (tree-sitter-html lexes `<!--` inside quoted
    attributes). Line breaks are kept so `--line-numbers` stays true, so `--remove-empty-lines`
    is rejected with it. Python docstrings are strings and are kept. A file that cannot be
    stripped keeps its text and is marked; a budget miss is a warning, not exit 3, because the
    output is complete. Full-content formats only: snippets, hunks and outlines carry ranges
    into the original text. Repomix's flag names are reused for familiarity.
  - **Pack over MCP:** a separate tool because a pack is one document, not a page of items.
    Continuation is stateless (offset plus argument fingerprint, no cached session): each page
    reruns the search but the server holds no memory, and each pack's tree covers its own
    files. `max_total_bytes` is capped at 4 MiB, half the stdio message limit, so JSON escaping
    cannot push the reply over it. The library request carries explicit limits; the CLI passes
    only `--token-budget`, so its output is unchanged (a test compares them byte for byte).
  - **Token estimates, revised (supersedes "bytes_div_4 only" above):** `bytes_div_4` stays the
    default and needs nothing. Exact `o200k_base` counts are behind the off-by-default
    `tokenizer` feature, using `bpe-openai`. `tiktoken-rs` was rejected: it panics on a
    whitespace-only file between 100 KB and 1 MiB (its regex splitter overflows and the crate
    unwraps the error) and is about 25x slower on long single-character runs. `bpe-openai` is
    linear (10 MiB in 0.5 s) at the cost of a build script and about 33 MB of binary; on this
    repository `bytes_div_4` overestimates by about 10%. An unavailable estimator is an error,
    not a silent fallback, because a budget sized for exact counts must not quietly become an
    estimate. `TokenEstimatorKind` is `#[non_exhaustive]`, an exception to the request-side rule:
    requests only construct it, and more tokenizers are expected. The public
    `print_report_output` keeps counting bytes; exact counts reach library users through the
    pager, `rdump::pack` and `rdump::render`. Pack budgets under a real tokenizer count each
    document's rendered text plus its tree lines (unshared, so conservative) and the fixed parts
    as text, with the byte slack charged one token per byte.
  - **Corpus language pass (2026-11-18):** predicates are checked against real code, not only
    fixtures written alongside the queries: each was compared, by byte range, with an
    independent tree walk over 100–1,300 files per language (public sources plus local code
    used only as input; every committed fixture is synthetic). Remaining gaps are deliberate:
    primitive `new uint8_t[n]` is not a call; string-keyed, computed and table-field functions
    (JS, Lua) and PHP closures in variables are values, not definitions; Ruby `attr_*`/
    `define_method` are not definitions; constructor applications (Haskell, OCaml) and `_(x)`
    placeholders (Scala) are not calls; `.sc` (also SuperCollider), `.scss`/`.less` (the CSS
    grammar fails on nesting), zsh, Rakefile/Gemfile (detection is by extension) are not
    mapped. Parse-error residue is grammar limits with local recovery: unexpanded C/C++
    macros, C# `#if` blocks, Zig 0.16 syntax, Swift (13.8% of files), SQL procedural bodies
    (31%), Tailwind/SCSS at-rules in CSS. Tiers are unchanged; the evidence supports promoting
    Scala (0 parse errors and 0 misses on 923 files) and, with larger corpora, Haskell and
    OCaml `.ml`; Swift and the new `mli` profile stay experimental.
  - **Native-parser language pass (2026-11-18):** the corpus pass compared against the same
    grammar, so misparses agreed with themselves; this pass used each language's own parser
    or an independent one as the oracle (Python `ast`, Ripper, the TypeScript compiler,
    clang's JSON AST, `syn`, `swiftc -dump-parse`, javac, `std.zig.Ast`, go/ast, luaparse,
    glayzzle php-parser, html.parser, tinycss2, shfmt, sqlglot; sqlglot is weak — it falls
    back to opaque commands — so SQL results lean on comment and trigger checks). Go, Lua
    and PHP now agree exactly; the rest differ only by convention or grammar limits. A query
    may capture a node as `@exclude` to drop it from its `@match` hits when no tree-sitter
    predicate can express the exclusion (C++ `extern "C"`, Zig `@"name"`); only search
    honours it, so definition queries must not use it (`definition_queries_do_not_exclude`).
    Deliberate: C/C++ function-like macro invocations are calls and `#define` bodies are not
    searched; constructors are `func:` (Java, Swift); Ruby attribute assignments `a.b = x`
    are calls of `b` and bare zero-argument calls are indistinguishable from locals; PHP
    `isset` and `new self`/`new static` are calls; Python implicit string concatenation is
    one `str:` per literal; Swift/Rust backtick-escaped names keep their backticks.
    `.sqlite` is not claimed (real `.sqlite` files are databases). Grammar defects with no
    fixed release, worth reporting upstream: tree-sitter-bash (an unmatched `[`/`]` in a
    parameter-expansion pattern turns the rest of the file into ERROR; a leading-`\` line
    joins the previous command; `for x do`), tree-sitter-lua (`--[[` at the start of a string
    becomes a comment), tree-sitter-typescript (`typeof import("x")` in type arguments, bare
    `&` in JSX text), tree-sitter-swift (`f(())`), tree-sitter-sequel (`ON CONFLICT … DO`,
    `?1` parameters, `DO $$`), tree-sitter-rust (`pub type X;` in extern blocks), and
    macro-attributed C++ declarations (`class _LIBCPP_TEMPLATE_VIS X`).
  - **Grammar health (2026-12-01):** the tree-sitter core is actively maintained (0.27.2,
    2026-11-07), but grammars are maintained one by one and unevenly: tree-sitter-bash has
    had no commit since 0.25.1 (2025-12-02) while fixes wait as open PRs (#368 `for x do`),
    and its worst defect (an unmatched `]` in `"${var%]}"`, issue #285 since 2025-01) is
    unfixed. Decision: stay on released grammars and do not fork one; instead make the
    failure visible. A fresh tree whose outermost `ERROR` nodes cover more than 50% of the
    file is counted (`semantic_degraded_parses`), gets a `semantic_degraded` warning, and
    the CLI warns on stderr; status and exit code are unchanged because the file was
    searched. Core upgraded 0.26.6 -> 0.27.2 (only `QueryMatch::captures` became an
    accessor; every grammar's ABI still loads; test totals unchanged). `url` 2.5.9 for
    RUSTSEC-2026-0592 (reached through turbomcp and reqwest) came with it. Running the
    warning over a 195k-file local corpus flagged 4.9% of files, which exposed two rdump
    bugs rather than noise: `.h` was always C (now re-parsed as C++ when it has errors, best
    parse wins), and tree-sitter-rust 0.24.0 lost whole files at `&raw` used as a variable
    borrow (fixed in 0.24.2; c 0.24.2 and scala 0.26.14 bumped with it). The rest are real
    grammar limits: `#if` splitting a C++ constructor's initializer list, macro-heavy C
    (libpng, libFLAC) and SQLite migrations. CMake `compiler_depend.ts` timestamp files
    were taken for TypeScript; they now get no semantic profile (2026-12-02). Patch
    releases are taken when found; a minor grammar release needs a query audit first.
  - **Minor grammar upgrades (2026-12-02):** c-sharp 0.24.0, haskell 0.24.1, ocaml 0.26.0,
    php 0.25.2. Audit: node-type and field diffs of each grammar's `node-types.json`
    (c-sharp and php only add; haskell renamed `type_synomym` to `type_synonym`; ocaml
    removed `coercion_expression`, the `let_*_expression` forms and `type_binding.equation`
    and added an `open_module_signature` node), then every predicate (`ext:X & pred:.`) and
    `--format outline --outline-all` run with the old and new grammars over 735 local files
    plus synthetic C# and Haskell samples. Two differences were found and fixed: `.mli`
    `import:` (the new signature `open` node) and the outline of OCaml type abbreviations
    (now the `body` field). After the fixes both runs are identical and no file degrades.
  - **Language query audit (2026-11-17):** conventions are definitions capture the name,
    `call:` the callee, `import:` the whole statement, `comment:`/`str:` the node. Every query
    compiles (`every_query_compiles_against_its_grammar`) and every predicate has an
    exact-capture fixture with negative cases in its profile file (shared `captures` helper).
    A predicate with no real construct in a language is removed, not approximated. Deliberate
    approximations: SQL `import:` is any object reference (existing searches rely on it); HTML
    `def:` is any tag; CSS `def:` includes classes in pseudo-class arguments; Elixir calls in
    typespec return types are reported; Haskell infix applications are not calls. Elixir
    definitions, imports and attributes are macro calls, selected by target with `#any-of?`.
    React components follow React's naming rule or a `memo`/`forwardRef`/`Component` marker. In
    tree-sitter 0.26 a capture on an alternation nested in another alternation (`[[a b] @match
    c]`) matches only its first branch, so every branch carries its own `@match`.
    `def:` is built in one place (`profiles::with_unified_def`) as the union of
    `DEFINITION_PREDICATES`, so a definition predicate added later joins it automatically;
    `impl:` is excluded because an impl block does not define its type's name. A profile's own
    `def:` query is kept as an extra (OCaml top-level values); HTML, CSS and SQL keep theirs
    outright. A query's captures are deduplicated by range. The outline skips `def:` where it is
    a plain union (`def_is_union`), about 20% less `--outline-all` time on a large file.
  - **Tokenizer in releases (2026-11-17):** release archives stay without the `tokenizer`
    feature. `bytes_div_4` overestimates by about 10% on code, which errs on the safe side for a
    budget, and exact counts are not worth about 33 MB per binary and 5 exempted crates for
    every user. Agents that need exact counts install with `--features tokenizer`; responses
    always name the estimator used.
  - **Dates and times (2026-11-17):** jiff (`std`, `tz-system`, `tzdb-zoneinfo`,
    `tzdb-bundle-platform` for Windows/wasm) replaced chrono after RUSTSEC-2026-0543. The
    `modified:` parser reproduces chrono's `%Y-%m-%d[ %H:%M:%S]` rules exactly (a 600k-input
    differential under 12 zones before chrono was removed); find output is byte-identical. The
    four deliberate differences (years past ±9999, midnight-transition days, unknown `TZ` means
    UTC, no panic on out-of-range mtimes) are tested. jiff 0.2.46 is published through GitHub
    trusted publishing, so the existing BurntSushi user trust does not cover it: 7 exemptions.
  - **Fuzzing:** `prompt_output` covers xml, pack, markdown and `XmlRenderer` (outline items
    through `XmlRenderer`; `Format::Outline` itself is not fuzzed because it parses with
    tree-sitter on every input). Its first run found nothing; `rql_parse`, extended for
    `changed:` values, found that normalization could exceed the query byte limit
    (`bounded_canonical_string`, corpus `regression-normalized-over-byte-limit`). The
    fuzz-smoke lane runs `rql_parse`, `preset_expansion` and `prompt_output`.
  - **Renderer:** `anyhow::Result` like the rest of the public API. Not sealed, because
    implementing it is the point (rust-api-semantic-boundaries rule 8); a default method can
    be added later. The built-ins render `SearchResponse` directly rather than porting the
    `SearchReport` formatters.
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

## Fifth pass: independent audit by adversary (2026-11-15)

Five reviewers each took one adversary or consumer role (hostile repository; hostile MCP client;
downstream Rust user; supply-chain attacker plus a full 0.2.0 release dry run; a skeptic checking
every recorded claim and mutating each fourth-pass fix). A sixth fork built the rule-by-rule
coverage matrix in [`docs/rust-oe-coverage.md`](rust-oe-coverage.md), which found five more
defects. Every fix has a regression test, and each fork reverted its fixes to confirm the tests
fail; this pass caught two tests that could not (below).

Records from the fourth pass that were false: the exit-3 regression test could not fail (a 1 ms
budget exited 3 through the older discovery path); "a FIFO no longer hangs a search" held only
for `.rdump.toml`; MCP shutdown and cancellation were bounded only below 64 requests in flight;
"older clients read newer servers" covered 4 enums and `Limits` broke it in responses.

| Finding | Rule | Fix |
| --- | --- | --- |
| FIFO `.rdumpignore`, nested `.gitignore`/`.ignore` hung CLI and MCP; nested ignore files unbounded (12 MB → 54 s, 5.4 GB) | INPUT-1/7 | rdump loads every ignore file itself through a non-blocking regular-file open with identity re-check; 1 MiB / file, 2 MiB and 10,000 rules / walk; skipped files diagnosed |
| Config "re-checked after open" could not prevent a blocking open | INPUT-5 | same safe open path; owner and no-symlink re-checked after open; owner check behind a tested seam |
| Unreadable directories and default-depth skips reported `full_success`, exit 0 | CLI-2, INPUT-7 | `partial_success` with an error entry; stderr warning; counts from the pruned walk |
| Semantic-budget exhaustion hid matches behind a "note", exit 0 | CLI-2 | warning and exit 3 |
| Exit-3 test could not fail | TEST-5 | mid-results cut over 3,000 files with `contains:` |
| Bidi overrides and U+2028/2029 in names spoofed output | INPUT-2 | escaped with the other controls |
| `-o` to a FIFO blocked | CLI-4 | non-regular destinations other than character devices refused (exit 2) |
| 47 test files read the developer's real config; preset fuzz harness read host config | TEST, FUZZ-2 | `tests/support/isolated.rs` for every spawn plus a guard test; explicit-config API for the harness |
| OpenSSH/RSA/EC/PGP private keys printed (only PKCS#8 withheld) | INPUT, B3 | private-key headers detected |
| Invalid numeric `RDUMP_*` values silently meant the default (`5s` = no budget) | standards §9 | parse errors name the variable (CLI exit 2; MCP fails startup); `0` rejected where it has no meaning |
| MCP: at 64 in flight the server stopped reading stdin, so EOF and cancels were never seen (alive past 40 s; cancels ignored up to 600 s) | ACTOR, ASYNC | stdin always read; 64 running + bounded wait queue (256 / 32 MiB) then `server_overloaded`; `ping` without a slot |
| MCP: id-less `tools/call` ran uncancellable work and evicted sessions | ACTOR, INPUT-1 | request methods without an id are never executed |
| MCP: one reply line reached 25 MB (JSON escaping) | INPUT-1 | lines capped at the 10 MiB message limit; oversized replies become errors |
| MCP: numeric progress token echoed as a string; progress went backwards; JSON-RPC conformance gaps; cancelled id not reusable; panic text in replies | ACTOR, CLI-3 | token echoed as sent, monotonic sequence; standard -32600/-32602 handling, `initialize` first; per-request internal keys; generic panic reply |
| `{err}` printed only a class label (fourth-pass regression) | API-8, CLI-2 | the wrapped error's own message; label only for a typed error with no cause |
| `max_results: 0` paged forever | standards §3 | rejected as `invalid_request` |
| `search_all_async` ignored `error_mode` (disagreed with `search`); false `search` rustdoc | API-8 | shared collector; docs fixed |
| `Unknown` re-serialized as `"unknown"`; only 4 enums forward-compatible; `deny_unknown_fields` on `Limits` broke response parsing | API-8 | `Unknown` refuses to serialize; `ResultKind`, `PathResolution`, `SearchItem` gain it; request limits strict, response limits open |
| Discovery-phase budget returned `Err` (timing-dependent outcome); async API panicked outside Tokio | API-8 | truncated response like any budget cut; error instead of panic |
| docs.rs would omit the async API; nightly rustdoc failed; lower bounds too low; README examples wrong (inverted `modified:` deletion recipe, missing `search`, stale config paths) | standards §1 | docs.rs `all-features`; links fixed; bounds raised; READMEs rewritten, options snippet compiled by a test |
| Release assets could be replaced by re-pointing the tag or re-running on it | standards §8/§10 | `publish` refuses another commit or an incomplete release, never clobbers, ships `SOURCE_COMMIT`, attests provenance |
| Fuzz graph (86 extra versions) outside deny; release left `fuzz/Cargo.lock` stale; proc macros ungated; exact-pin check order-dependent; `prepare` built everything next to credentials | DEPS, CI-2 | fuzz lock reseeded and denied; release bumps it; proc-macro allow-list; `cargo metadata` pin check; `prepare` runs no build |
| No Dependabot; CODEOWNERS missed release-critical paths; `--check-index` succeeded when the index was unreachable | CI-4, standards §10 | added; widened; exits 2 |

Decisions recorded in this pass:

- **Exit 3** covers every budget that leaves results incomplete (execution and semantic).
  Discovery gaps (unreadable entries, the default depth cap) are `partial_success` and warn,
  but exit 0 like skipped per-file errors.
- **Ignore semantics** are now implemented by rdump (`backend/safe_files.rs`) rather than the
  `ignore` crate's own file loading, so every read can be bounded; precedence, repository
  boundaries and whitelists follow the previous behaviour and are covered by the existing tests.
- **`Unknown`** is deserialize-only and refuses to serialize (keeps `Copy`); enums that also
  appear in requests (`OutputMode`, `ErrorMode`, `ExecutionProfile`) stay strict, so a new value
  there needs a schema bump.
- **MCP lifecycle:** requests other than `initialize`/`ping` are rejected before `initialize`;
  pipelining past 320 requests gets `server_overloaded` instead of stdin backpressure.
- **`cat`, `-o` and JSON stay byte-exact**; terminal neutralization applies to the other human
  formats only.
- **Hard links** under an allowed root, missing signal handlers, and the CLI default without a
  deadline are accepted (see below).

## Sixth pass: independent audit by slice (2026-11-15)

Five reviewers each took one slice (supply chain and CI; CLI and untrusted input; MCP server;
library API and contracts; verification strength) and were told not to trust the coverage
matrix or earlier records. Every finding was demonstrated by running something; each code fix
has a regression test that was shown to fail with the fix removed, except the second half of the
symlink-swap fix, whose evidence is a race script (17 of 150 runs leaked before, 0 of 900 after;
the window sits inside the walk with no seam to pause it). The coverage matrix was then
re-checked and re-counted (59 implemented / 17 partial / 1 accepted / 18 N/A).

Records from earlier passes that were false: "stdin is always read, so EOF and cancellation work
at any load" held, but the transport still dropped replies past 64 waiting lines, so 565 of
1,000 pipelined requests and 98 of 300 requests queued at shutdown got no reply; "invalid
`RDUMP_MCP_*` values fail startup" held for parsing, but four readers re-parsed without trimming
and used the default; the fuzz lane added in the fourth pass could never pass; the test
hermeticity fix covered only spawned binaries (an invalid global config failed 18 in-process test
targets); the post-open identity check, ignore precedence and the MCP queue bounds could each be
broken with every test green.

| Finding | Rule | Fix |
| --- | --- | --- |
| A searched file swapped for a symlink mid-search printed a file outside the root | INPUT-5 | leaf symlinks not followed on read (identity re-check kept); re-resolved candidates outside the root dropped with a diagnostic |
| `query dialect FIFO.sql` blocked forever | INPUT-1 | non-blocking regular-file open; exit 2 otherwise |
| `query explain` accepted queries every search rejects; `--root FILE` exit 1 with a config error; unknown `lang`/`preset` names exit 1; empty `RDUMP_MAX_SEARCH_MILLIS` failed every search | CLI-2 | same validation as `search`; exit 2 with "is not a directory"; exit 2; empty means unset |
| Exit statuses were not in `--help` | CLI-2, §9 | listed; `help_drift.rs` |
| MCP replies dropped in bursts and at shutdown | ACTOR | stdin reading pauses while the reply backlog is full; drops only after 5 s with no output, counted as `replies_dropped`; shutdown errors bypass the backlog limit |
| Numeric `RDUMP_MCP_*` values accepted at startup and then ignored | INPUT, §9 | one trimming parser for startup and readers |
| `size_hint` upper bound 0 while a budget error was still to come | API-5 | the pending error counts |
| A panicked stream task classified `QueryValidation` | API-8, CLI-2 | `AsyncJoin` |
| `usize::MAX` in `RDUMP_MAX_CONCURRENT_SEARCHES` / `RDUMP_SEARCH_CHANNEL_CAPACITY` panicked every async search | ASYNC | capped at 1,048,576 |
| `execution_budget_ms: 0` with the `agent`/`batch` profile ran unbounded | API-8 | 0 means unset, so the profile budget applies |
| Metadata from a newer server failed to parse (unknown tier, output mode or profile) | API-8 | tier enums gain `Unknown`; capability lists drop unknown values; requests stay strict |
| `search_paths` failed the whole call on one unreadable file under `skip_errors` | API-8 | follows `error_mode` like `search` |
| Weekly `fuzz-smoke` could not pass (offline build lacked the workspace graph) | FUZZ-4, CI | both graphs fetched |
| Workflow tool pins unchecked; `fuzz/.cargo` aliases unchecked; fuzz graph not in the advisory scan; `rdump-mcp` never built alone; release binaries never run | TOOLS, DEPS-4, CI-5, CI-6 | `toolchain-pins` compares every `tool:` pin; `cargo-aliases` reads `fuzz/`; scan added; `features` builds `rdump-mcp` alone; `--help` smoke run before packaging (Rosetta for `x86_64-apple-darwin`) |
| In-process tests read the developer's global config; the global `ignore` file ignored the config relocation | TEST-5 | `[env] RDUMP_TEST_CONFIG_DIR` in `.cargo/config.toml` plus guard test; ignore file resolved next to `global_config_path()` |
| Identity re-check, ignore precedence, MCP queue bounds, stderr escaping and perf-budget wiring could be broken with all tests green | TEST-5 | `still_the_checked_regular_file` unit test; `ignore_differential.rs` (400 seeded trees against the previous `ignore` walk); queue-bound tests; `cli_stderr_exact.rs`; `perf_budget_wiring.rs` |

Decisions recorded in this pass:

- **Debug `cargo run` uses an empty global config** because of the `[env]` test-isolation entry;
  set `RDUMP_TEST_CONFIG_DIR` or use a release build to work with your own config.
- **MCP overload policy:** the transport pauses stdin while its reply backlog is full rather than
  dropping; after 5 s without output it resumes and drops (counted), so a client that never
  reads stdout still cannot hold the server open after stdin EOF.
- **Response-only enums** (`StabilityTier`, `LanguageSupportTier`) are forward-compatible like
  the other response enums; capability *lists* drop unknown entries instead of failing.
- **Release smoke test** assumes Rosetta on the arm64 macOS runner; if it is missing, the
  release fails in `release-build`, before `publish`.
- **Mutants left alive** (TEST-5 triage): `safe_files` total-budget arithmetic and the
  `NotFound` guard (reachable only through a non-not-found metadata error); two non-Unix-only
  functions; `errors > 0` vs `>= 0` in the stderr summary (every incomplete status has an error);
  display formatting in `formatter/shared.rs`; `Gaps::any` / `missing_results`; `run_search`
  survivors at `search.rs` 265 and 295-296 (run stopped at 112 of 144 mutants).
- **Accepted, recorded below:** ignore files in ancestors of the root are honoured (as ripgrep);
  directory swaps above a searched file are not confined; `RDUMP_MCP_ALLOWED_ROOTS` with no
  existing entry denies every search without a startup warning; a second `initialize` succeeds.

## Seventh pass: independent audit by angle (2026-11-15)

Five reviewers took angles the earlier passes had not: a hostile regression review of the sixth
pass; code this macOS host never compiles (Linux, Windows, other Unix); a full 0.2.0 release dry
run plus a downstream consumer of the packaged crates; worst-case time, memory, descriptors and
stack; and every recorded claim against code and the release binaries. Each code fix has a test
shown to fail with the fix removed, except the per-walk root canonicalization (timing only) and
the extracted-package guard change. Nothing ran on real Linux or Windows (no VM here).

Records from earlier passes that were false: the sixth-pass coverage row "every reader parses as
startup validates" (the library policy variables fall back silently; `RDUMP_MAX_CONCURRENT_SEARCHES`
was not validated by `rdump-mcp`); "fallible public fns have `# Errors`" (12 did not); "the
`RDUMP_MCP_*` set is documented in `runtime-guide.md`" (3 of 9 were); "every response type is
open" (`output`/`error_mode` stay strict by decision); the env cap covered rdump but not
`RDUMP_MCP_MAX_CONCURRENT_SEARCHES`; the sixth-pass discovery re-check dropped every file under
a non-canonical library root; the threat model's "1–1.5 GiB per MCP session" (3.5 GB measured);
the Windows identity re-check (a no-op there); both READMEs' parallel-evaluation claim.

| Finding | Rule | Fix |
| --- | --- | --- |
| `contains:` quadratic (40k matching lines 8 s; 1.1M ≈ 1.7 h) and past the budget, which is checked between files; offsets wrong for `\r\n` | INPUT-1, §3 | running offset, needle lowercased once (1.1M matches 0.5–2 s, JSON 10.4 s) |
| Concurrent tree-sitter parses multiplied 90–450× memory amplification (4 MCP searches 3.5 GB) | INPUT-1, §3 | process-wide parse gate weighted by source bytes, 10 MiB (1.2 GB); waiting past the deadline is semantic-budget exhaustion |
| Paged searches re-walked the tree for the effective query, outside budget and cancellation (500 ms budget → 4.9 s over 100k files) | §3, CLI-2, ACTOR | pager resolves only the effective query (0.50 s; unbudgeted `paths` 15.3 s → 7.9 s) |
| Root re-canonicalized for every file | §4 | once per walk (100k files 10.3 s → 9.0 s) |
| Sixth-pass discovery re-check dropped all files under a non-canonical root (library callers) | INPUT-5 | compares against the canonical root |
| `RDUMP_MCP_MAX_CONCURRENT_SEARCHES=u64::MAX` crashed `rdump-mcp` (exit 101) | ASYNC, §9 | capped at 1,048,576 |
| `RDUMP_MAX_CONCURRENT_SEARCHES` (the MCP fallback) not validated at startup; library readers did not trim | INPUT-2, §9 | validated at startup; trimmed |
| `rdump-mcp` ignored its arguments (`--version` started the server; `--root /x` served every root) | CLI-2 | `--help`, `--version`; other arguments exit 2 |
| Published `rdump` 0.1.11 contains `crates/rdump/.claude/settings.local.json` (a developer-local path); packaged tests could not run outside the repository | §1, §8 | package `exclude`; `cargo xtask package-contents` in `ci` |
| Windows failed `clippy -D warnings` (CI ran clippy only on Linux) | CI-5 | Unix-only items gated; `platforms` runs clippy on macOS and Windows |
| Nine Unix targets fell back to no `O_NONBLOCK` | INPUT-1/5 | values from `libc` 0.2.191 |
| MCP README listed 8/10 tools and 8/14 resources and no setup; `RDUMP_MCP_ALLOWED_ROOTS` and `RDUMP_MCP_QUEUE_OVERLOAD_MILLIS` documented nowhere; `# Errors` missing on 12 public fns; READMEs named a non-dependency and a nonexistent function | §2, §9, API-8 | docs fixed, each with a drift test (`doc_sync.rs`, `doc_drift.rs`) |
| CHANGELOG semver classification missed `StabilityTier`/`LanguageSupportTier`, `RdumpServer` auto traits and the never-published 0.1.1–0.1.3 `rdump-mcp` removals | CI-7 | listed |

Decisions recorded in this pass:

- **Parse gate capacity 10 MiB of source** (proposed default): it serializes concurrent large
  parses, so concurrent semantic searches take longer (four searches 3.2 s → 10.3 s) and, with
  tight budgets, can finish `partial_success` where they completed before. A file larger than
  the capacity parses alone.
- **Windows file safety:** `File::open` follows symlinks and `std` gives no stable identity, so a
  check-to-open symlink swap is not detected there; refusing reparse points was not adopted
  because it may break cloud-placeholder files (untested here).
- **`rdump-mcp` accepts no arguments** besides `--help`/`--version`; configuration is by
  environment only.
- **0.1.11's `.claude/` file** is superseded by 0.2.0; yanking 0.1.11 and untracking the file in
  git are owner decisions.
- **TEST-5 note:** the sixth-pass `still_the_checked_regular_file` test feeds synthetic metadata to
  an internal helper; it is kept because the identity check has no other seam, but it is the
  implementation-pinned kind of test the practice warns about.

## Eighth pass: independent audit by angle (2026-11-16)

Five reviewers: a regression review of the seventh pass; concurrency, cancellation and
shutdown; hostile input and panic reachability (including 4 minutes of each fuzz target,
1.36M runs, no crashes); the error model and observability; and mutation testing of the test
suite (cargo-mutants 27.1.0). Each code fix has a test shown to fail with the fix removed.
Three reviewers independently found the continuation-page misclassification; the merge keeps
the typed-error version. Gate: `cargo xtask ci` 2,222 passed, 0 failed, 7 ignored.

Records from earlier passes that were false or misleading: the coverage row's "cancellation is
checked before every candidate" (true, but semantic work inside a file never checked it, so a
cancel could take seconds); the runtime guide's claim that
`RDUMP_LOG_DIAGNOSTICS` and `RDUMP_SEARCH_CHANNEL_CAPACITY` apply to `rdump-mcp`; "skipped files
surface as typed diagnostics" (files over 10 MiB skipped by content predicates did not).

| Finding | Rule | Fix |
| --- | --- | --- |
| Seventh-pass parse gate: a thread holding a permit waited for itself (forever without a deadline) | ASYNC | holders are admitted at once |
| Cancel did not stop in-file semantic work (10 MiB file: ~16 s CPU, 1.5 GB, slot held); gate waiters ignored cancellation | ACTOR/ASYNC | token reaches gate, parse and query (< 0.5 s) |
| Explain/validate preflight walk unbudgeted, outside search slots, uncancellable (64 calls → 64 walks for > 20 s after cancel) | §3, ASYNC | bounded by budget and cancellation; MCP tools take a slot |
| `RDUMP_CANCEL_CHECK_INTERVAL` never applied | §9 | applied |
| MCP error codes guessed from message text; failed continuation pages reported as bad tokens; panic text sent to clients; non-standard codes for unknown tools/prompts | API, OBS | `classify_error`; payload withheld; `-32602` |
| `validate_query` accepted queries `search` rejects; `query validate/explain` exit 1 for bad values | INPUT-2, CLI-2 | same predicate checks; exit 2 |
| Files over 10 MiB skipped silently by content predicates (`full_success`) | INPUT-1, OBS | too-large diagnostic, `partial_success` |
| Continuation-token bound unchecked on the continuation path; 100 KB token echoed | INPUT-1 | bound first, no echo |
| Unreadable directories reported twice without a path; `semaphore_wait_millis` measured the whole request (false `queue_overload`) | OBS | once with path; slot wait only |
| Flaky session-eviction test (session-id width crossing a power of ten) | TEST | slack in the budget |
| Mutation survivors in evaluator, safe_files, stdio transport, pager: 21 → 10 | TEST-2 | tests added (cosmetic `Debug`, non-Unix and off-by-one timer survivors left; 66 of 79 `request.rs` mutants not run) |

Decisions recorded in this pass:

- **Same-thread parse-gate admission:** a caller that deliberately holds several cached trees on
  one thread can exceed the 10 MiB capacity; preferred to a self-deadlock.
- **One code for parse errors (owner decision, 2026-11-16):** `validate_query` reports
  `query_validation`, as `search` does; `ErrorCode::QuerySyntax` is kept for older payloads but
  no longer produced.
- **Unknown resources keep `-32004`** (turbomcp); `-32002` would misuse turbomcp's
  tool-failure kind.
- **Error messages are lowercase without a trailing period (owner decision, 2026-11-16; API
  guideline C-GOOD-ERR):** 100 construction sites in `rdump` (`anyhow!`/`bail!`/`context`,
  `ClassifiedError::new`, error `Display` impls) and one in `rdump-mcp`. Later sentences inside
  a message keep their capital (`… not supported. Run `rdump lang list` …`); report text and
  MCP tool-result text (`Search failed: …`, `Invalid query.`) are not error values and are
  unchanged.

## Open gaps and accepted risks

| Gap | Rule | Owner decision needed |
| --- | --- | --- |
| 195 cargo-vet exemptions are unaudited (179 from adoption, dev-only `roxmltree` for the XML tests, 5 for the optional `tokenizer` feature, 7 for jiff and portable-atomic, `form_urlencoded` 1.2.3 required by the `url` security fix, `rand` 0.9.3 for GHSA-cq8v-f236-94qc, and `hashbrown` 0.17.2 pulled into the lockfile by the `rkyv` fix; the `quinn-proto` and `rkyv` exemptions moved to their fixed versions); publisher trust expires 2027-11-14 | DEPS | review/replace with audits or imports; decide when `vet` becomes required |
| Windows test lane informational; macOS/Windows/`/dev/full` tests not run in CI yet | CI-6 | promote after the first green runs |
| MCP root confinement is opt-in and lexical (canonical prefix), not race-free | INPUT-5 | set `RDUMP_MCP_ALLOWED_ROOTS` in deployments; OS sandboxing if stronger isolation is needed |
| Full `rust-oe check` not in GitHub CI (rust-oe-cli is on the private Kellnr registry); CI runs the offline `guidance-lock` subset, which cannot see upstream changes or recompute the config fingerprint | TOOLS | run `cargo xtask guidance` locally before release |
| No branch protection, rulesets, tag protection or `release` environment reviewers (verified 2026-11-14); private vulnerability reporting disabled | CI, standards §8, §10 | owner configures them (see Release) |
| `x86_64-apple-darwin` binaries are cross-built on arm64 `macos-latest`; only a `--help` smoke run under Rosetta exercises them, the test suite never runs | CI-6 | add an Intel macOS runner to `platforms` or accept |
| Version bump to 0.2.0 not performed | CI-7 | `scripts/release.sh prepare 0.2.0`, merge the PR, then `scripts/release.sh tag 0.2.0` |
| The reworked workflow has never run on GitHub (branch not pushed) | CI, TOOLS | push and record a green run, plus a `workflow_dispatch` of semver, vet, fuzz-smoke and perf-review |
| `CARGO_REGISTRY_TOKEN` is repository-scoped | standards §10 | move it to the `release` environment or use trusted publishing |
| Config and ignore files: on Unix targets not listed in `backend/safe_files.rs` (see `docs/cross-platform-semantics.md`), `O_NONBLOCK` is not set (no `libc` dependency; the flag is a per-platform ABI constant), so a FIFO swapped in between check and open can block | INPUT-5 | accepted |
| Windows: a file swapped for a symlink between the check and the open is read (no stable file identity in `std`); a symlink already in place is rejected | INPUT-5 | accepted |
| First-result latency target (≤ 150 ms under 50k files) not met: 2.9 s, discovery collects every file first | §4 | streaming discovery, or revise the target |
| CLI `query explain`/`validate` walk the tree for the planner's preflight without a budget (the library and MCP tools are now bounded) | §3 | accepted (interactive) |
| Cancellation is not seen during a single file's read or `contains:`/`matches:` scan (bounded by the 10 MiB limit; 0.5–4 s measured) | ASYNC | accepted |
| Async stream backpressure is bounded by item count (100), not bytes: up to ~1 GB queued per slow consumer in the worst case (arithmetic, not measured) | §3 | accepted |
| `rdump search` text output says `partial_success` without naming the oversized file (JSON does); an invalid 1 MiB `.rdump.toml` echoes ~2 MB to stderr | OBS | accepted |
| `rdump-mcp` refuses to start on an invalid `RDUMP_MAX_CONCURRENT_SEARCHES` even when `RDUMP_MCP_MAX_CONCURRENT_SEARCHES` overrides it | §9 | accepted (fail closed) |
| `crates/rdump/.claude/settings.local.json` is tracked in git and shipped in published 0.1.11 (excluded from 0.2.0) | §1, §8 | **owner**: untrack it; decide whether to yank 0.1.11 |
| Hard link inside an MCP allowed root to an outside file is served (canonical-path check cannot see it) | INPUT-5 | accepted; needs write access under the root; OS confinement for stronger isolation |
| A directory above a searched file swapped for a symlink during the walk is not confined (leaf swaps are refused) | INPUT-5 | accepted; needs a concurrent writer in the tree; descriptor-based walking would be needed |
| `.rdumpignore` and `.ignore` files in ancestors of the root are honoured (and `.gitignore` within the same git repository), as ripgrep does, so a file another user planted in a shared parent such as `/tmp` can hide files from a search | INPUT-5 | accepted; results from such roots are `full_success` with fewer files |
| `RDUMP_MCP_ALLOWED_ROOTS` whose entries all fail to resolve denies every search without a startup warning | §9 | accepted (fails closed) |
| SIGINT/SIGTERM during `-o` leaves the uniquely named `.partial` file behind (the destination is intact); neither binary installs signal handlers | CLI-5 | accepted (proposed default in `docs/rust-oe-coverage.md`); a handler would add a dependency |
| CLI default (interactive profile) has no execution deadline, so adversarial source can run a semantic predicate for minutes | standards §3 | accepted; use `--execution-budget-ms` / `--execution-profile agent` on untrusted trees |
| The fuzz graph is checked by cargo-deny (`deny-fuzz.toml`) but not cargo-vet (fuzz-only crates: `arbitrary`, `libfuzzer-sys`) | DEPS | accepted |
| CLI templates (`--template`, minijinja) for custom rendering | API | deferred past 0.2.0 (2026-11-16): pack + `--pack-instructions`, `--format json \| jq` and `rdump::render::Renderer` cover the uses; templates would freeze contract field names a second time and add a dependency. Additive, so it can land in a minor release if users ask |
| chrono (RUSTSEC-2026-0543, unmaintained) remains only in rdump-mcp's graph, through turbomcp -> schemars (`chrono04`); the deny ignore stays for that path | DEPS | drop the ignore when turbomcp no longer pulls chrono |
