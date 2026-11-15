# Rust-OE rule coverage matrix

Every numbered obligation in the adopted Rust-OE guidance (revision
`19e4133c0461129b0f5fdb286abd7b87511242e2`, `.rust-oe/INDEX.md`) mapped to its status in this
repository. Decisions and the audit history live in [rust-oe-decisions.md](rust-oe-decisions.md);
threats in [threat-model.md](threat-model.md). This file records *coverage*: each claim below was
checked against code, tests, or a run of the release binaries at `345b969` (2026-11-15), not
copied from those documents.

**Statuses:** **implemented** (in code/CI with evidence), **partial** (implemented with a named
gap), **accepted** (deliberately not done; reason recorded), **N/A** (outside the practice's
scope; evidence given). A **proposed default** is a conservative answer to a decision nobody had
recorded; it stands until the owner (repository admin, see decisions "Owner") changes it.

Rule IDs follow the practices' own numbering: `CLI-n` is item *n* of the CLI "Failure
contract", `INPUT-n` of the INPUT "Boundary contract", `API-n` of the API "Design and review
rules", `CI-n` of the CI "Required controls", `FUZZ-n` of the FUZZ "Target contract", `TEST-n`
and `DEPS-n` of their "Adoption sequence", `TOOLS-n` of the TOOLS "Evaluation contract", and
`§n` of the engineering standards guide.

## Open defects found

Found while building this matrix (beyond the fifth-pass audit findings already being fixed).
Each was reproduced with the release binaries at `345b969`.

**Status after the fifth-pass merge:** D1 (private keys), D2 (panic text), D4 (env parsing) and
D6 (fuzz determinism) are fixed; D5 needed no change (`rayon` is already dev-only); D3 (signals)
is accepted and D7 (LICENSE) is an owner action, both recorded in the decisions doc's open-gaps
table. Many **partial** rows below cite fifth-pass findings that are now fixed; the status counts
were taken before that merge.

| # | Rule | Defect | Evidence |
| --- | --- | --- | --- |
| D1 | INPUT-7, §9 credentials/sensitive data | **defect:** the secret-content heuristic (`crates/rdump/src/limits.rs` `maybe_contains_secret`) matches only the PKCS#8 header `-----BEGIN PRIVATE KEY-----` and the token `private_key`; RSA, EC, DSA, OpenSSH and encrypted PEM keys are printed in full (and returned to MCP clients, i.e. sent to an LLM) | `rdump search --root keys 'contains:PRIVATE' --format cat` printed `-----BEGIN OPENSSH PRIVATE KEY-----…` and `-----BEGIN RSA PRIVATE KEY-----…`; only the PKCS#8 file was withheld |
| D2 | CLI-3, INPUT-7 | **defect:** an MCP handler panic is answered with `Request handler failed: {JoinError}` (`crates/rdump-mcp/src/stdio.rs` `route_isolated`), which embeds the task id and the panic payload (may contain paths or file text) in the client-visible error. CLI-3 requires redacting sensitive diagnostics | code reading; the unit test `a_panicking_handler_still_gets_an_internal_error_reply` exercises the path |
| D3 | CLI-5 | **defect (low):** a signal during `-o` leaves its unique `<dest>.<pid>-<seq>-<nanos>.partial` file behind forever; unique names mean these accumulate and nothing sweeps them | SIGINT and SIGTERM after 3 s of a 7 s `-o` search: destination kept `PREVIOUS`, a 0-byte `out.txt.5609-0-….partial` remained |
| D4 | §9 configuration | **defect (low):** every numeric `RDUMP_*` variable is parsed with `.parse().ok()` and silently falls back to the default when invalid (`RDUMP_MAX_SEARCH_MILLIS=5s` means *no budget*; `RDUMP_MCP_MAX_EXECUTION_BUDGET_MS=60s` means 600 s) | `crates/rdump/src/engine.rs:580-584`, `crates/rdump-mcp/src/lib.rs:1401-1405` and siblings |
| D5 | §1, DEPS | **defect (low):** `rayon` is a normal dependency of `rdump` but is used only by `tests/thread_safety.rs` and `examples/streaming_search.rs` (`src/lib.rs`/`main.rs` only `use rayon as _;`). Every library consumer builds it | `grep -rn 'rayon::' crates/` |
| D6 | FUZZ-2 | **defect:** `fuzz_targets/preset_expansion.rs` writes a temp project and calls `load_config_report_for_dir`, which also reads the host's global config; the harness is neither side-effect free nor deterministic | being fixed by another fork (a5-skeptic #6) |
| D7 | §1 | **defect:** no license file in the repository, the three packages, or release archives although all declare `license = "MIT"` | reported by a5-supply; needs the owner's copyright line |

## CLI failure reporting (CLI)

| Rule | Status | Where / decision |
| --- | --- | --- |
| CLI-1 context | implemented | `.with_context` at file/config/output boundaries; `ClassifiedError` keeps the source (fifth-pass fix restores `{err}` text). Tests: `engine_budget_and_errors.rs`, `cli_output_contract.rs` |
| CLI-2 classification | partial | exit 0/1/2/3 and 101 contract in `crates/rdump/src/main.rs`; tests `cli_failure_contract.rs`. Gap: incomplete discovery and semantic-budget exhaustion are reported as complete (a5-repo #3/#4, being fixed) |
| CLI-3 panic path | implemented, with D2 | **Decision (proposed default, now recorded):** no custom panic report. No `[profile]` sets `panic`, so dev and release unwind (Cargo default); the CLI keeps Rust's default hook (message + location on stderr, exit **101**, documented in `main.rs`), which is distinct from every operational code. The only `catch_unwind` (`parser.rs`, Pratt parser) relies on unwinding; switching a profile to `panic = "abort"` would turn that into a crash and must not happen without replacing it. MCP: request handlers run in their own task (`route_isolated`) and a panic becomes a JSON-RPC internal error while the server keeps running (test `a_panicking_handler_still_gets_an_internal_error_reply`); a panic in the transport loop itself ends the process (exit 101, client sees EOF). Redaction gap: D2. No failpoint exists in the CLI, so the CLI panic report is verified by configuration only |
| CLI-4 output integrity | implemented | `atomic_write.rs`: exclusive unique partial name, observed write/flush/rename, destination preserved; tests incl. planted-symlink seam, collision, `/dev/full`. Signal measurement below |
| CLI-5 pipelines/signals | partial (D3) | Broken pipe: quiet exit 0 (`main.rs` `is_broken_pipe`; Rust ignores `SIGPIPE`, so `EPIPE` arrives as an error). **Signals, measured:** CLI has no handler; SIGINT/SIGTERM terminate by signal (`-2`/`-15`; shell `130`/`143`), the previous destination is preserved, the partial file stays (D3). MCP has no handler either: SIGINT/SIGTERM during a search terminate immediately (0.0 s), the in-flight request gets no response, no drain. **Proposed default:** this is the contract — default signal disposition, no cleanup handler; stdio clients own the server process and treat its exit as cancellation of everything in flight. Stdin EOF, not a signal, is the graceful MCP shutdown |
| CLI-6 concurrent workers | N/A | No worker pool writes output: evaluation is sequential (`rayon` is linked but unused, D5). The concurrent producers are the async API's single `spawn_blocking` producer (errors and panics surface on the stream via its join watcher, `async_api.rs`) and MCP request tasks (per-request reply, one writer task). Revisit if parallel evaluation is added |

## Untrusted input (INPUT)

| Rule | Status | Where / decision |
| --- | --- | --- |
| INPUT-1 limit before materialization | partial | queries 64 KiB / depth 64 / 1,024 predicates; files 10 MiB bounded read; config 1 MiB; presets 32/256/64 KiB/16 MiB; MCP line 10 MiB, 64 in flight, field bounds; highlighting caps. Gaps: nested ignore files unbounded and FIFO ignore files block (a5-repo #1/#2), MCP response can exceed 10 MiB after JSON escaping (a5-mcp #4) — being fixed |
| INPUT-2 domain invariants | implemented | RQL grammar + `parse_query`; contract types with `deny_unknown_fields` on request types; escaping of names/terminal content (`formatter/shared.rs`). Bidi/line-separator escaping gap (a5-repo #6) being fixed |
| INPUT-3 arithmetic | implemented | checked expansion budget (`config.rs`), saturating context lines (published semantics), `TryFrom` for sizes; `clippy::as_conversions` denied workspace-wide with one recorded exception (`clippy::arithmetic_side_effects` is not enabled; overflow-relevant sums are reviewed, not linted) |
| INPUT-4 external interpreters | N/A | no subprocess in shipped code: the only `Command::new` in `crates/*/src` is `mkfifo` inside `config.rs`'s `#[cfg(test)]` module; integration tests spawn the built binaries. No SQL or shell composition (SQL dialects are only *parsed* by tree-sitter) |
| INPUT-5 paths | partial / accepted | `RDUMP_MCP_ALLOWED_ROOTS` canonical-prefix check, fails closed when set but empty or unresolvable (`search.rs::check_root_allowed_in`); symlinks not followed by default; root-only config. Accepted (decisions "Open gaps"): lexical check, not race-free. Hard links escape the allow-list (a5-repo #5) — fix or record pending |
| INPUT-6 schemas | implemented | closed: `SearchRequest`, request `Limits`; open: MCP top-level tool args (clients add fields). Response-side strictness gap (`CapabilityMetadata.default_limits`) being fixed (a5-skeptic #5) |
| INPUT-7 failure | partial (D1, D2) | typed `ErrorCode`, exit codes, `invalid_request` with one message for missing/disallowed roots |
| INPUT-8 foreign buffers | implemented | rdump calls no C API itself. Inputs reaching C code through safe wrappers are bounded in **bytes** before the call: tree-sitter (C runtime + grammars) receives at most the 10 MiB file read (`limits::MAX_FILE_SIZE`) with parse/query deadlines when a budget is set; Oniguruma (via `syntect`) receives only lines ≤ 4 KiB in content ≤ 1 MiB (`formatter/shared.rs`), and only built-in grammars/patterns. User regexes go to the Rust `regex` crate with `size_limit`/`dfa_size_limit`, never to Oniguruma |

## API semantic boundaries (API)

| Rule | Status | Where / decision |
| --- | --- | --- |
| API-1 generic `T` / coherence | implemented | no blanket or reference-specialized impls in the published crates (only `ObservedWriter<W: Write>`, crate-private) |
| API-2 borrowed inputs | implemented | queries are `&str`; `SearchOptions`/`SearchRequest` are owned because they are retained by iterators/pagers and moved into `spawn_blocking` |
| API-3 `'static` | implemented | `'static` appears only on progress callbacks and blocking closures moved to `spawn_blocking` (required by the spawn API), not as a lifetime promise |
| API-4 `?Sized` | N/A | none in public API |
| API-5 trait promises | implemented | `From` impls are total enum-to-enum maps (`lib.rs:1712-1775`); `From<&str> for PredicateKey` is lossless (unknown keys become `Other`); no `Deref`/`Borrow`; `AsRef<str> for PredicateKey` only. Iterators are not documented as fused |
| API-6 contract tests | implemented | serde round-trip and golden tests (`rdump-contracts`), `LimitValue` serialization, fingerprint goldens, `ClassifiedError` chain test |
| API-7 interior mutability | implemented | cancellation tokens and the search clock are atomics behind `&self` and are documented as cancellation/budget state; no public `RefCell`/`Cell` |
| API-8 errors/panics/compat | partial | `# Errors` sections on fallible public fns; semver classification in CHANGELOG; `Unknown` wire variants. Gaps (being fixed): async API panics outside Tokio undocumented, `Unknown` re-serializes, forward compatibility covers 4 of the wire enums (a5-consumer #4-#6) |
| API-9 `Copy`, callables | implemented | `Copy` decision recorded (third pass); progress callbacks are `FnMut` |

## Async: task actors (ACTOR) and Tokio performance (ASYNC)

| Rule | Status | Where / decision |
| --- | --- | --- |
| ACTOR task/handle/message | implemented | MCP: transport loop owns the in-flight map; one writer task owns stdout; requests carry their id as the responder key |
| ACTOR capacity | implemented | 64 in-flight requests, bounded progress and response queues, search-permit semaphore, session cache by count and bytes |
| ACTOR backpressure/overload | partial | stdin backpressure at 64 in flight; `semaphore_wait_millis` + overload diagnostic. Gap: at capacity EOF and cancellation are not observed (a5-mcp #1/#2) — being fixed |
| ACTOR responses/cancellation | partial | `notifications/cancelled` cancels and suppresses; duplicate ids rejected. Gap: id-less `tools/call` runs uncancellable work (a5-mcp #3) — being fixed |
| ACTOR shutdown/cycles | partial | drain + grace deadlines, writer abandon; same capacity gap as above |
| ACTOR I/O boundaries | implemented | reader (line framing) → router → writer task |
| ASYNC fairness/batching | N/A (no measured issue) | no runtime tuning; the practice requires a measured objective first |
| ASYNC blocking/granularity | implemented | all search, config and explain work runs in `spawn_blocking`, bounded by permits and budgets; cancellation is cooperative inside the engine |
| ASYNC shared state | implemented | `std::sync::Mutex` guards are not held across `.await` (verified by a4 and a5 auditors) |
| ASYNC backpressure | implemented | see ACTOR capacity |
| ASYNC runtime isolation | N/A | one multi-thread runtime, 8 MiB worker stacks, no affinity/multi-runtime |

## Performance observability (PERF/OBS)

| Rule | Status | Where / decision |
| --- | --- | --- |
| Measurement model / boundary | partial | CLI command and library search are the measured boundary (`tests/perf_smoke.rs`, `highlight_perf`); MCP `tools/call` latency is not measured (`semaphore_wait_millis` exists) |
| Diagnostic sequence | N/A | no production performance incident to diagnose |
| Instrumentation constraints | N/A | no telemetry, metrics endpoint, or profiler is shipped; diagnostics go to stderr only behind `RDUMP_LOG_DIAGNOSTICS` |
| Regression controls | implemented | `perf-review` lane: warm-up, median of 5, budgets ≈5× local medians, reproduction command printed on failure |

## Fuzzing (FUZZ)

| Rule | Status | Where / decision |
| --- | --- | --- |
| FUZZ-1 boundary + invariants | implemented | `rql_parse` (no panic, bounded depth, classified error), `preset_expansion` (bounded memory via `-rss_limit_mb=2048`, config-class error) |
| FUZZ-2 deterministic, side-effect free | partial (D6) | `rql_parse` is pure; `preset_expansion` touches the filesystem and the host global config |
| FUZZ-3 seeded corpus | implemented | `fuzz/corpus/*` with regression seeds; `rql_parse` seeds replayed on every push by `tests/fuzz_seed_replay.rs` (the `preset_expansion` corpus is not yet replayed — being fixed) |
| FUZZ-4 command/budget/owner | implemented | `cargo xtask fuzz <target>`; weekly `fuzz-smoke`, 30 s per target, artifacts kept 7 days, fails the run; triage owner = repository admin |
| FUZZ-5 findings → regression | implemented | each fuzz-found crash has a seed under `regression-*` and an ordinary test |
| Coverage of other parsers | accepted | MCP line framing, ignore files and dialect input are covered by boundary tests, not fuzz targets (proposed default: add a target when one of them gains a new parser) |

## Verification strength (TEST)

| Rule | Status | Where / decision |
| --- | --- | --- |
| TEST-1 baseline | implemented | `cargo xtask ci`: fmt, check, features, clippy/rustdoc `-D warnings`, tests, doctests, deny, docs drift |
| TEST-2/3 coverage/CRAP worklist | implemented | baseline 82.7% → 85.4% regions, CRAP worklist applied (decisions "Second pass"); no threshold gate (recorded) |
| TEST-4 mutation pilot | implemented | cargo-mutants 27.1.0 pilots on `parser.rs`, then scoped runs in passes 4-5; no PR mutation lane (budget not measured) |
| TEST-5 triage of survivors | partial | survivors listed by a5-skeptic #10 (MCP env knobs, `prune_expired_sessions`, owner check) are being triaged by the fifth-pass forks |
| Test hermeticity | partial | binary-driving tests read the developer's real global config (a5-skeptic #6) — being fixed |

## Unsafe and FFI (SAFE, FFI)

| Rule | Status | Where / decision |
| --- | --- | --- |
| SAFE all | N/A (policy) | `unsafe_code = "forbid"` in `[workspace.lints.rust]`, inherited by all three crates, `xtask` and `fuzz`; `grep -rn 'unsafe' crates/*/src` finds no unsafe block |
| FFI all | N/A for authored FFI | no `extern` blocks or bindings in the workspace; C code is reached only through maintained safe wrappers (tree-sitter, onig via syntect). Input bounds: INPUT-8. Unwind: tree-sitter/onig do not call back into Rust closures that can panic across `extern "C"` in rdump's use |

## Dependencies (DEPS), CI selection (CI), tools (TOOLS)

| Rule | Status | Where / decision |
| --- | --- | --- |
| DEPS-1 owner + criteria | implemented | owner = repository admin; criteria `safe-to-deploy` |
| DEPS-2 verified invocation | implemented | `cargo vet --locked --no-minimize-exemptions` (cargo-vet 0.10.2), informational `vet` lane |
| DEPS-3 exemption inventory | partial | 179 exemptions recorded as unaudited with owner/cadence ("Open gaps") |
| DEPS-4 pinned invocation | implemented | versions pinned in `tooling/tools.json` and CI |
| DEPS-5 policy diffs reviewed | partial | `supply-chain/` is a CODEOWNERS path; review is only *requested* until a ruleset exists. The fuzz graph is outside deny/vet (a5-supply #2) — being fixed |
| CI-1 toolchain + `rust-version` | implemented | 1.98.1 in `rust-toolchain.toml`, `rust-version`, workflow; `cargo xtask toolchain-pins` |
| CI-2 `--locked` protected checks | implemented | every required lane |
| CI-3 MSRV lane | implemented | required `test` lane runs on the MSRV (= pinned toolchain) plus an informational `stable` lane |
| CI-4 fresh dependencies | implemented | weekly `fresh-deps` lane with `CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=allow`; no Dependabot (a5-supply #8) |
| CI-5 feature/target matrix | implemented | `cargo xtask features` (default, no-default, async); `platforms` (macOS required, Windows informational on branches, blocking on tags) |
| CI-6 non-host targets | partial | `x86_64-apple-darwin` cross-built, never tested (accepted gap, "Open gaps") |
| CI-7 compatibility classification | implemented | CHANGELOG classification; informational `semver` lane |
| CI lint exceptions | implemented | `#[expect(…, reason)]` table in decisions |
| TOOLS-1..6 | implemented | each adopted tool (cargo-deny, cargo-vet, cargo-semver-checks, cargo-mutants, cargo-fuzz) has a claim, pinned version, lane and failure policy in decisions "CI lanes"; no tool was adopted from the "candidate directions" list beyond these |

## Build storage (BUILD), typed runtime boundaries (TYPE), PostgreSQL (PG), authority (AUTH)

| Rule | Status | Where / decision |
| --- | --- | --- |
| BUILD | N/A | no committed `target-dir`/`build-dir` (`.cargo/config.toml` holds aliases only); no measured storage budget |
| TYPE | N/A | no batch/columnar engine with runtime-tagged compound storage |
| PG | N/A | no PostgreSQL (or any database) crate in `Cargo.lock`; no migrations |
| AUTH | implemented | decisions cite rule families and the adopted revision; local stricter rules (lint profile) record scope and escape hatch |

## Engineering standards (§1-§10)

| Section | Status | Where / decision |
| --- | --- | --- |
| §1 toolchain/package | partial (D5, D7) | edition 2024, resolver 3, MSRV, lockfile, fmt, `[workspace.lints]`, `cargo publish --dry-run` in `smoke`, build-script allow-list. Gaps: license file (D7); dependency lower bounds too low for minimal versions (a5-consumer #9); proc macros not gated (a5-supply #4) — being fixed |
| §2 API/docs | partial | crate docs, doctests, `# Errors`. Gaps: README examples wrong, no docs.rs metadata (a5-consumer) — being fixed |
| §3 safety/FFI/concurrency | implemented / partial | safe-only; async shutdown/cancellation gaps above |
| §4 verification/perf | implemented | see TEST, FUZZ, PERF |
| §5 supply chain | partial | deny (two graphs), vet, build-script allow-list; proc macros and fuzz graph gaps above; no `cargo-auditable` (accepted: binaries ship `SHA256SUMS`; proposed default: revisit with provenance) |
| §6 operations/delivery | partial | release record = tag + CI run + `SHA256SUMS`; rollback = yank + new patch release (SECURITY.md). No service deployment |
| §7 platform | implemented / partial | targets in CI-5/CI-6; no `no_std`/Wasm/TLS in scope |
| §8 provenance | partial | per-archive digests verified across jobs; build-provenance attestations being added (fifth pass); reproducible builds **not** claimed (proposed default: out of scope until a consumer needs them). Security response: SECURITY.md (private reporting must be enabled by the owner) |
| §9 activation | see below | |
| §10 governance | partial | threat model maintained; CODEOWNERS; versioning contract in CHANGELOG/SECURITY.md. **Maintainer handoff and access revocation — proposed default:** the repository admin is the sole maintainer and the second write collaborator is the designated successor; on handoff or departure, (1) transfer crates.io ownership with `cargo owner --add` before removing the old owner, (2) rotate or delete `CARGO_REGISTRY_TOKEN` (or move to trusted publishing), (3) remove the departing account's repository write access and environment-reviewer role, (4) re-check CODEOWNERS. Owner to confirm |

### §9 product-domain activation

| Row | Applies | Status | Contract / decision |
| --- | --- | --- | --- |
| untrusted text/bytes/files | yes | partial | INPUT above; threat model B1-B6 |
| JSON / serialized records | yes | implemented | `rdump.v2` schema, closed request types, `Unknown` variants, schema snapshots in `docs/generated/` |
| HTTP/RPC/messaging endpoints | yes (MCP JSON-RPC over stdio) | partial | limits, cancellation, error mapping in `crates/rdump-mcp/docs/`; JSON-RPC conformance gaps (a5-mcp #6) being fixed |
| persistent data | N/A | — | only user config files (presets) are written, through `atomic_write`; no database |
| authenticates users/services | N/A | — | stdio server trusts its single client (the process owner); `RDUMP_MCP_ALLOWED_ROOTS` is scoping, not authorization. Continuation tokens are sequential counters and are not authorization (accepted: one client per process) |
| credentials/keys | yes | partial (D1) | rdump holds no credentials. CI: `CARGO_REGISTRY_TOKEN` (repository-scoped, owner action recorded). Searched content: secret heuristic withholds some secrets from output, incomplete (D1) |
| telemetry | N/A | — | none emitted |
| deploys a service | N/A | — | `rdump-mcp` is a subprocess launched by the client; no deployment plane |
| availability/privacy/legal obligations | N/A | — | **proposed default:** none declared; no SLO |
| CLI / automation endpoint | yes | partial | grammar via clap, `--help`/`--version`, stdout/stderr and exit contract in `main.rs`, JSON as stable machine output. Gap: exit codes not shown in `--help` (a5-skeptic #8) |
| configuration (files/args/env) | yes | partial (D4) | precedence: CLI flags > execution profile > `RDUMP_MAX_SEARCH_MILLIS` fallback; config files: local `.rdump.toml` presets override global presets; invalid config files fail with `config` errors; **invalid numeric env vars are silently ignored (D4)**. Env vars: `RDUMP_LOG_DIAGNOSTICS`, `RDUMP_MAX_SEARCH_MILLIS`, `RDUMP_MAX_CONCURRENT_SEARCHES`, `RDUMP_SEARCH_CHANNEL_CAPACITY`, `RDUMP_ASYNC_CHANNEL_CAPACITY`, `RDUMP_CANCEL_CHECK_INTERVAL`, `RDUMP_TEST_CONFIG_DIR` (debug builds only), and the `RDUMP_MCP_*` set documented in `crates/rdump-mcp/docs/runtime-guide.md`. No secrets are read from env; no reload |
| files, temp space, child processes | yes (no children) | implemented / partial | atomic publication, symlink policy, size limits; children N/A (INPUT-4); FIFO ignore files pending |
| human text / identifiers | yes | partial | **proposed default (recorded here):** bytes are UTF-8 (lossy for non-UTF-8 file names in human output, raw bytes in fingerprints); no Unicode normalization; `contains:` is case-insensitive with Unicode `to_lowercase` per line, `ext:` with ASCII-only `eq_ignore_ascii_case`, `name:`/`path:` globs and `matches:` are case-sensitive; no localization. Bidi escaping gap being fixed |
| containers | N/A | — | no Dockerfile or image |
| finite resources / caches | yes | implemented / partial | budgets above; MCP session cache: TTL 15 min, 16 sessions, 256 MiB, LRU |
| sensitive data | yes | partial (D1) | rdump stores nothing; it may *emit* sensitive file content to stdout or an MCP client. Withholding is heuristic (D1); `RDUMP_MCP_ALLOWED_ROOTS` limits scope |
| time / random / identifiers | yes | partial | budgets use monotonic `Instant`; `modified:` relative values use `SystemTime::now()`, absolute dates are interpreted in the **local time zone** via `chrono::Local` and a date in a DST gap or overlap is rejected (`helpers.rs`, `.single()`); tests use explicit mtimes. No randomness; session ids are process-local counters. **Proposed default:** document the local-time-zone interpretation in the `modified:` reference |

## Counts

| Status | Rows |
| --- | --- |
| implemented | 42 |
| partial | 34 |
| accepted | 1 |
| N/A | 18 |
| **total** | **95** |

Counted over every rule row above, excluding the defects table; a row whose status mentions
"partial" (including "implemented / partial" and "partial / accepted") counts as partial. Most
partial rows point at a fifth-pass finding that is being fixed; re-count after that lands.
