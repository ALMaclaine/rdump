# Rust-OE rule coverage matrix

Every numbered obligation in the adopted Rust-OE guidance (revision
`19e4133c0461129b0f5fdb286abd7b87511242e2`, `.rust-oe/INDEX.md`) mapped to its status in this
repository. Decisions and the audit history live in [rust-oe-decisions.md](rust-oe-decisions.md);
threats in [threat-model.md](threat-model.md). This file records *coverage*: each claim below was
checked against code, tests, or a run of the release binaries at `345b969` (2026-11-15), not
copied from those documents, and re-checked by the sixth-pass audit (2026-11-15), which updated
every row whose finding has since been fixed. The seventh pass re-verified every row against code
and the release binaries and corrected the ones listed in decisions "Seventh pass".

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

Found while building this matrix in the fifth pass. Each was reproduced with the release
binaries at `345b969`.

**Status:** D1 (private keys), D2 (panic text), D4 (env parsing) and D6 (fuzz determinism) are
fixed; D5 needed no change (`rayon` is a dev-dependency); D3 (signals) is accepted, in the decisions doc's open-gaps table; D7 (LICENSE) is fixed
(2026-12-02: dual MIT/Apache-2.0).

| # | Rule | Defect | Evidence |
| --- | --- | --- | --- |
| D1 | INPUT-7, §9 credentials/sensitive data | **defect:** the secret-content heuristic (`crates/rdump/src/limits.rs` `maybe_contains_secret`) matches only the PKCS#8 header `-----BEGIN PRIVATE KEY-----` and the token `private_key`; RSA, EC, DSA, OpenSSH and encrypted PEM keys are printed in full (and returned to MCP clients, i.e. sent to an LLM) | `rdump search --root keys 'contains:PRIVATE' --format cat` printed `-----BEGIN OPENSSH PRIVATE KEY-----…` and `-----BEGIN RSA PRIVATE KEY-----…`; only the PKCS#8 file was withheld |
| D2 | CLI-3, INPUT-7 | **defect:** an MCP handler panic is answered with `Request handler failed: {JoinError}` (`crates/rdump-mcp/src/stdio.rs` `route_isolated`), which embeds the task id and the panic payload (may contain paths or file text) in the client-visible error. CLI-3 requires redacting sensitive diagnostics | code reading; the unit test `a_panicking_handler_still_gets_an_internal_error_reply` exercises the path |
| D3 | CLI-5 | **defect (low):** a signal during `-o` leaves its unique `<dest>.<pid>-<seq>-<nanos>.partial` file behind forever; unique names mean these accumulate and nothing sweeps them | SIGINT and SIGTERM after 3 s of a 7 s `-o` search: destination kept `PREVIOUS`, a 0-byte `out.txt.5609-0-….partial` remained |
| D4 | §9 configuration | **defect (low):** every numeric `RDUMP_*` variable is parsed with `.parse().ok()` and silently falls back to the default when invalid (`RDUMP_MAX_SEARCH_MILLIS=5s` means *no budget*; `RDUMP_MCP_MAX_EXECUTION_BUDGET_MS=60s` means 600 s) | `crates/rdump/src/engine.rs:580-584`, `crates/rdump-mcp/src/lib.rs:1401-1405` and siblings |
| D5 | §1, DEPS | **defect (low):** `rayon` is a normal dependency of `rdump` but is used only by `tests/thread_safety.rs` and `examples/streaming_search.rs` (`src/lib.rs`/`main.rs` only `use rayon as _;`). Every library consumer builds it | `grep -rn 'rayon::' crates/` |
| D6 | FUZZ-2 | **defect:** `fuzz_targets/preset_expansion.rs` writes a temp project and calls `load_config_report_for_dir`, which also reads the host's global config; the harness is neither side-effect free nor deterministic | fixed in the fifth pass (explicit-config API for the harness) |
| D7 | §1 | **defect:** no license file in the repository, the three packages, or release archives although all declare `license = "MIT"` | fixed 2026-12-02: `LICENSE-MIT` and `LICENSE-APACHE` at the root and in every package (`license = "MIT OR Apache-2.0"`) and release archive; `cargo xtask package-contents` keeps the copies identical |

## CLI failure reporting (CLI)

| Rule | Status | Where / decision |
| --- | --- | --- |
| CLI-1 context | implemented | `.with_context` at file/config/output boundaries; `ClassifiedError` keeps the source (fifth-pass fix restores `{err}` text). Tests: `engine_budget_and_errors.rs`, `cli_output_contract.rs` |
| CLI-2 classification | implemented | exit 0/1/2/3 and 101 contract in `crates/rdump/src/main.rs`, listed in `--help`; incomplete results summarized on stderr; tests `cli_failure_contract.rs`, `cli_stderr_exact.rs` (exact stderr text). Sixth pass: `query explain`, `--root FILE`, unknown `lang`/`preset` names and an empty `RDUMP_MAX_SEARCH_MILLIS` now follow the contract. `--fail-over-budget` maps a `--token-budget` cut to exit 3 (`cli_token_budget.rs`) |
| CLI-3 panic path | implemented | **Decision (proposed default, now recorded):** no custom panic report. No `[profile]` sets `panic`, so dev and release unwind (Cargo default); the CLI keeps Rust's default hook (message + location on stderr, exit **101**, documented in `main.rs`), which is distinct from every operational code. The only `catch_unwind` (`parser.rs`, Pratt parser) relies on unwinding; switching a profile to `panic = "abort"` would turn that into a crash and must not happen without replacing it. MCP: request handlers run in their own task (`route_isolated`) and a panic becomes a JSON-RPC internal error while the server keeps running (test `a_panicking_handler_still_gets_an_internal_error_reply`); a panic in the transport loop itself ends the process (exit 101, client sees EOF). Panic text is not sent to the client (D2 fixed: generic `Request handler failed`). No failpoint exists in the CLI, so the CLI panic report is verified by configuration only |
| CLI-4 output integrity | implemented | `atomic_write.rs`: exclusive unique partial name, observed write/flush/rename, destination preserved; tests incl. planted-symlink seam, collision, `/dev/full`. Signal measurement below |
| CLI-5 pipelines/signals | partial (D3) | Broken pipe: quiet exit 0 (`main.rs` `is_broken_pipe`; Rust ignores `SIGPIPE`, so `EPIPE` arrives as an error). **Signals, measured:** CLI has no handler; SIGINT/SIGTERM terminate by signal (`-2`/`-15`; shell `130`/`143`), the previous destination is preserved, the partial file stays (D3). MCP has no handler either: SIGINT/SIGTERM during a search terminate immediately (0.0 s), the in-flight request gets no response, no drain. **Proposed default:** this is the contract — default signal disposition, no cleanup handler; stdio clients own the server process and treat its exit as cancellation of everything in flight. Stdin EOF, not a signal, is the graceful MCP shutdown |
| CLI-6 concurrent workers | N/A | No worker pool writes output: evaluation is sequential (`rayon` is a dev-dependency only). The concurrent producers are the async API's single `spawn_blocking` producer (errors and panics surface on the stream via its join watcher, `async_api.rs`) and MCP request tasks (per-request reply, one writer task). Revisit if parallel evaluation is added |

## Untrusted input (INPUT)

| Rule | Status | Where / decision |
| --- | --- | --- |
| INPUT-1 limit before materialization | implemented | queries 64 KiB / depth 64 / 1,024 predicates; files 10 MiB bounded read; config 1 MiB; ignore files 1 MiB each, 2 MiB and 10,000 rules per walk; presets 32/256/64 KiB/16 MiB; MCP line 10 MiB in and out, 64 running + 256 / 32 MiB queued, field bounds; highlighting caps. Every file rdump opens by name (config, ignore files, `query dialect` input, searched files) goes through a non-blocking regular-file open with identity re-check. Tests: `ignore_differential.rs`, `safe_files` unit tests, MCP queue-bound tests; seventh pass: `contains:` is linear (it was quadratic and ran past the between-files budget), tree-sitter parses share a 10 MiB-of-source process-wide gate (`parse_gate.rs`; four concurrent searches 3.5 GB → 1.2 GB), and paged searches no longer walk the tree outside the budget. Context packing: `max_total_tokens` page budget (MCP caps `null` at `SERVER_MAX_TOTAL_TOKENS`); `--format xml` keeps hostile text inside its `<content>` (`xml_format_contract.rs`, property test in `formatter/xml.rs`); `changed:` values validated before git runs, option injection and repo hooks tested (`changed_predicate.rs`, `predicates/changed.rs`); outline parses go through the parse gate, budgets and cancellation, `max_matches_per_file` caps definitions, signatures are capped at 512 bytes and a sentinel test checks no body text is printed in any supported language (`code_aware/outline.rs`, `outline_contract.rs`); `--pack-instructions` is read through `read_regular_bounded` (non-blocking regular-file open, 1 MiB, UTF-8; FIFOs, directories and oversize files refused, `pack_format_contract.rs`); pack and `--format markdown` keep file text inside its delimiters (`markdown_fence_tests`); `rdump::render::Renderer` over contract types, `Box<dyn Renderer>` checked in `api_exports.rs`; `--pack-diff` reuses the hardened git runner (option-shaped bases, repository diff config, quoted file names and per-file/total caps tested in `pack_diff_contract.rs` and `changed.rs`); `--remove-comments` parses through the parse gate and semantic budget and never drops text (`code_aware/comments.rs`, `content_shaping_contract.rs`); MCP `pack`: instructions ≤ 64 KiB, pack ≤ 4 MiB, per-body cap (`pack_e2e.rs`, `rdump-mcp/src/pack.rs` tests); exact token counting is linear (`o200k_counts_a_megabyte_of_whitespace_without_failing`) |
| INPUT-2 domain invariants | implemented | RQL grammar + `parse_query`; contract types with `deny_unknown_fields` on request types; escaping of control, bidi and line-separator characters in names, terminal content and final error messages (`formatter/shared.rs`, `main.rs`; `cli_stderr_exact.rs`) |
| INPUT-3 arithmetic | implemented | checked expansion budget (`config.rs`), saturating context lines (published semantics), `TryFrom` for sizes; `clippy::as_conversions` denied workspace-wide with one recorded exception (`clippy::arithmetic_side_effects` is not enabled; overflow-relevant sums are reviewed, not linted) |
| INPUT-4 external interpreters | N/A | no subprocess in shipped code: the only `Command::new` calls in `crates/*/src` are `mkfifo` inside the `#[cfg(test)]` modules of `config.rs` and `backend/safe_files.rs`; integration tests spawn the built binaries. No SQL or shell composition (SQL dialects are only *parsed* by tree-sitter) |
| INPUT-5 paths | partial / accepted | `RDUMP_MCP_ALLOWED_ROOTS` canonical-prefix check, fails closed when set but empty or unresolvable (`search.rs::check_root_allowed_in`); symlinks not followed; root-only config. Sixth pass: searched files are opened without following a leaf symlink and re-resolved candidates outside the root are dropped (a racing leaf swap leaked in 17/150 runs, 0/900 after). Accepted (decisions "Open gaps"): directory swaps above the file, hard links, and ignore files in ancestors of the root; the post-open identity re-check is Unix-only (Windows: a check-to-open swap is not detected, a symlink already in place is rejected); seventh pass: the re-check compares against the canonical root, so non-canonical library roots keep their files |
| INPUT-6 schemas | implemented | closed: `SearchRequest`, request `Limits`; open: MCP top-level tool args (clients add fields) and response-only types (`Unknown` variants, tolerant capability lists); response fields that echo request enums (`output`, `error_mode`) stay strict by decision (fifth pass) |
| INPUT-7 failure | implemented | typed `ErrorCode`, exit codes, `invalid_request` with one message for missing/disallowed roots; private keys withheld (D1); no panic text to clients (D2) |
| INPUT-8 foreign buffers | implemented | rdump calls no C API itself. Inputs reaching C code through safe wrappers are bounded in **bytes** before the call: tree-sitter (C runtime + grammars) receives at most the 10 MiB file read (`limits::MAX_FILE_SIZE`) with parse/query deadlines when a budget is set; Oniguruma (via `syntect`) receives only lines ≤ 4 KiB in content ≤ 1 MiB (`formatter/shared.rs`), and only built-in grammars/patterns. User regexes go to the Rust `regex` crate with `size_limit`/`dfa_size_limit`, never to Oniguruma |

## API semantic boundaries (API)

| Rule | Status | Where / decision |
| --- | --- | --- |
| API-1 generic `T` / coherence | implemented | no blanket or reference-specialized impls in the published crates (only `ObservedWriter<W: Write>`, crate-private) |
| API-2 borrowed inputs | implemented | queries are `&str`; `SearchOptions`/`SearchRequest` are owned because they are retained by iterators/pagers and moved into `spawn_blocking` |
| API-3 `'static` | implemented | `'static` appears only on progress callbacks and blocking closures moved to `spawn_blocking` (required by the spawn API), not as a lifetime promise |
| API-4 `?Sized` | N/A | none in public API |
| API-5 trait promises | implemented | `From` impls are total enum-to-enum maps (`lib.rs`, the `From` impls after `CLI API`); `From<&str> for PredicateKey` is lossless (unknown keys become `Other`); no `Deref`/`Borrow`; `AsRef<str> for PredicateKey` only. Result iterators are `FusedIterator`; `size_hint` upper bounds count `Err` items (sixth pass: a discovery-phase budget error was outside the bound) |
| API-6 contract tests | implemented | serde round-trip and golden tests (`rdump-contracts`), `LimitValue` serialization, fingerprint goldens, `ClassifiedError` chain test |
| API-7 interior mutability | implemented | cancellation tokens and the search clock are atomics behind `&self` and are documented as cancellation/budget state; no public `RefCell`/`Cell` |
| API-8 errors/panics/compat | implemented | `# Errors` sections on every fallible public fn (seventh pass added 12; `clippy::missing_errors_doc` finds none missing); semver classification in CHANGELOG; deserialize-only `Unknown` on every response-only enum (status, result kind, path resolution, skip reason, error code, item, progress, stability and language tiers; request enums echoed in responses stay strict); capability lists drop unknown values; `search`, `search_paths` and `search_all_async` share `error_mode`; a zero budget takes the profile budget; async API errors outside Tokio; a panicked stream task is `AsyncJoin`; env-sized pools capped, including `RDUMP_MCP_MAX_CONCURRENT_SEARCHES` (seventh pass: `u64::MAX` crashed the server) |
| API-9 `Copy`, callables | implemented | `Copy` decision recorded (third pass); progress callbacks are `FnMut` |

## Async: task actors (ACTOR) and Tokio performance (ASYNC)

| Rule | Status | Where / decision |
| --- | --- | --- |
| ACTOR task/handle/message | implemented | MCP: transport loop owns the in-flight map; one writer task owns stdout; requests carry their id as the responder key |
| ACTOR capacity | implemented | 64 running requests + wait queue of 256 / 32 MiB, bounded progress and response queues, search-permit semaphore, session cache by count and bytes; queue bounds tested |
| ACTOR backpressure/overload | implemented | stdin always read; past the queue `server_overloaded`; reading pauses while the transport's reply backlog is full and resumes after 5 s with no output, then drops replies, counted as `replies_dropped` (sixth pass: 565 of 1,000 pipelined requests had no reply; 1,000/1,000 after) |
| ACTOR responses/cancellation | implemented | `notifications/cancelled` cancels and suppresses; duplicate ids rejected; id-less requests never run; shutdown answers every queued request; `pack` is cancelled through search, git, comment removal and outlines (`a_cancelled_pack_stops_and_is_not_answered`) |
| ACTOR shutdown/cycles | implemented | drain + grace deadlines, writer abandon; bounded after stdin EOF even for a client that never reads stdout |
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
| Regression controls | implemented | `perf-review` lane: warm-up, median of 5, budgets ≈5× local medians, reproduction command printed on failure; `perf_budget_wiring.rs` fails if the workflow's budget keys and the harness drift apart |

## Fuzzing (FUZZ)

| Rule | Status | Where / decision |
| --- | --- | --- |
| FUZZ-1 boundary + invariants | implemented | `rql_parse` (no panic, bounded depth, classified error), `preset_expansion` (bounded memory via `-rss_limit_mb=2048`, config-class error); context packing: `prompt_output` (well-formed XML, one document per result, content round-trip, Markdown fence containment across xml, pack, markdown and `XmlRenderer`), and `rql_parse` checks that accepted `changed:` values are never option-shaped |
| FUZZ-2 deterministic, side-effect free | implemented | `rql_parse` is pure; `preset_expansion` uses an explicit-config API (no host config) on a per-input temp project; `prompt_output` builds its response templates once from a temp directory and is otherwise pure |
| FUZZ-3 seeded corpus | implemented | `fuzz/corpus/*` with regression seeds; seeds of both targets replayed on every push by `tests/fuzz_seed_replay.rs`. Sixth pass: both targets ran 60 s without findings |
| FUZZ-4 command/budget/owner | implemented | `cargo xtask fuzz <target>`; weekly `fuzz-smoke` (sixth pass: it could not pass, its offline build lacked the workspace graph), 30 s per target, artifacts kept 7 days, fails the run; triage owner = repository admin |
| FUZZ-5 findings → regression | implemented | each fuzz-found crash has a seed under `regression-*` and an ordinary test |
| Coverage of other parsers | accepted | MCP line framing and dialect input are covered by boundary tests, not fuzz targets. The fifth-pass ignore reimplementation is covered by `ignore_differential.rs` (400 seeded trees must match the previous `ignore` crate walk) instead of a fuzz target. Proposed default: add a target when one of them gains a new parser |

## Verification strength (TEST)

| Rule | Status | Where / decision |
| --- | --- | --- |
| TEST-1 baseline | implemented | `cargo xtask ci`: fmt, check, features, clippy/rustdoc `-D warnings`, tests, doctests, deny, docs drift |
| TEST-2/3 coverage/CRAP worklist | implemented | baseline 82.7% → 85.4% regions, CRAP worklist applied (decisions "Second pass"); no threshold gate (recorded) |
| TEST-4 mutation pilot | implemented | cargo-mutants 27.1.0 pilots on `parser.rs`, then scoped runs in passes 4-6 (sixth: `safe_files`, escaping, stderr summary, MCP queue); no PR mutation lane (budget not measured) |
| TEST-5 triage of survivors | implemented | sixth pass killed the security-relevant survivors (identity re-check, ignore precedence, stderr escaping, MCP queue bounds) with new tests; remaining survivors are listed with reasons in decisions "Sixth pass" |
| Test hermeticity | implemented | spawned binaries: `tests/support/isolated.rs`; in-process tests: `[env] RDUMP_TEST_CONFIG_DIR` in `.cargo/config.toml` (an invalid real config failed 18 test targets before); the global ignore file follows the same relocation; guard tests in `test_isolation_guard.rs`. Perf tests run `--release`, where the variable is ignored; tests that read files outside the package are excluded from it, and the in-process guard skips inside an extracted package (a published crate cannot carry `.cargo/config.toml`, so those tests read the real global config) |

## Unsafe and FFI (SAFE, FFI)

| Rule | Status | Where / decision |
| --- | --- | --- |
| SAFE all | N/A (policy) | `unsafe_code = "forbid"` in `[workspace.lints.rust]`, inherited by all three crates; `xtask` and `fuzz` set the same in their own `[lints.rust]`; `grep -rn 'unsafe' crates/*/src` finds no unsafe block |
| FFI all | N/A for authored FFI | no `extern` blocks or bindings in the workspace; C code is reached only through maintained safe wrappers (tree-sitter, onig via syntect). Input bounds: INPUT-8. Unwind: tree-sitter/onig do not call back into Rust closures that can panic across `extern "C"` in rdump's use |

## Dependencies (DEPS), CI selection (CI), tools (TOOLS)

| Rule | Status | Where / decision |
| --- | --- | --- |
| DEPS-1 owner + criteria | implemented | owner = repository admin; criteria `safe-to-deploy` |
| DEPS-2 verified invocation | implemented | `cargo vet --locked --no-minimize-exemptions` (cargo-vet 0.10.2), informational `vet` lane |
| DEPS-3 exemption inventory | partial | 192 exemptions (179 from adoption, dev-only `roxmltree`, 5 for the optional `tokenizer` feature, whose `bpe-openai` build script is allow-listed in `deny.toml`/`deny-dev.toml`, and 7 for jiff, which replaced chrono) recorded as unaudited with owner/cadence ("Open gaps") |
| DEPS-4 pinned invocation | implemented | versions pinned in `tooling/tools.json`; `cargo xtask toolchain-pins` checks every `tool: PACKAGE@VERSION` in the workflow against it (sixth pass: a drifted pin passed before) |
| DEPS-5 policy diffs reviewed | partial | `supply-chain/` is a CODEOWNERS path; review is only *requested* until a ruleset exists. The fuzz graph is checked by deny (`deny-fuzz.toml`) and the weekly advisory scan, not vet (accepted) |
| CI-1 toolchain + `rust-version` | implemented | 1.98.1 in `rust-toolchain.toml`, `rust-version`, workflow; `cargo xtask toolchain-pins` |
| CI-2 `--locked` protected checks | implemented | every required lane |
| CI-3 MSRV lane | implemented | required `test` lane runs on the MSRV (= pinned toolchain) plus an informational `stable` lane |
| CI-4 fresh dependencies | implemented | weekly `fresh-deps` lane with `CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=allow`; Dependabot for Cargo and Actions; a `minimal-versions` lane |
| CI-5 feature/target matrix | implemented | `cargo xtask features` (default, no-default, async, and `rdump-mcp` alone as `cargo install` builds it); `platforms` (macOS required, Windows informational on branches, blocking on tags); the `platforms` lane also runs clippy on macOS and Windows (seventh pass: Windows failed it); clippy cross-checked locally for Linux, FreeBSD and Windows. Owner of every cell: repository admin |
| CI-6 non-host targets | partial | every release binary runs `--help` before packaging; `x86_64-apple-darwin` runs under Rosetta on the arm64 runner (assumed installed; a missing Rosetta fails before `publish`). Its test suite never runs ("Open gaps") |
| CI-7 compatibility classification | implemented | CHANGELOG classification; informational `semver` lane |
| CI lint exceptions | implemented | `#[expect(…, reason)]` table in decisions |
| TOOLS-1..6 | implemented | `cargo xtask cargo-aliases` rejects aliases that shadow a tool, in the root and in `fuzz/.cargo` (sixth pass: `fuzz/` was not read); each adopted tool (cargo-deny, cargo-vet, cargo-semver-checks, cargo-mutants, cargo-fuzz) has a claim, pinned version, lane and failure policy in decisions "CI lanes"; no tool was adopted from the "candidate directions" list beyond these |

## Build storage (BUILD), typed runtime boundaries (TYPE), PostgreSQL (PG), authority (AUTH)

| Rule | Status | Where / decision |
| --- | --- | --- |
| BUILD | N/A | no committed `target-dir`/`build-dir` (`.cargo/config.toml` holds aliases and the test-isolation `[env]` entry); no measured storage budget |
| TYPE | N/A | no batch/columnar engine with runtime-tagged compound storage |
| PG | N/A | no PostgreSQL (or any database) crate in `Cargo.lock`; no migrations |
| AUTH | implemented | decisions cite rule families and the adopted revision; local stricter rules (lint profile) record scope and escape hatch |

## Engineering standards (§1-§10)

| Section | Status | Where / decision |
| --- | --- | --- |
| §1 toolchain/package | covered | edition 2024, resolver 3, MSRV, lockfile, fmt, `[workspace.lints]`, `cargo publish --dry-run` in `smoke`, build-script and proc-macro allow-lists, `cargo xtask package-contents` (no hidden files, no include or test reading outside the package; seventh pass found a developer-local `.claude/` file in published 0.1.11), lower bounds checked by `minimal-versions`. License texts in every package and archive (D7, fixed) |
| §2 API/docs | implemented | crate docs, doctests, `# Errors`, docs.rs `all-features`, READMEs rewritten with a compiled options snippet |
| §3 safety/FFI/concurrency | implemented | safe-only; async shutdown and cancellation above |
| §4 verification/perf | implemented | see TEST, FUZZ, PERF. Language queries: every query compiles against its grammar (`every_query_compiles_against_its_grammar`) and every predicate of every profile has an exact-capture test with negative cases (`profiles/*.rs` test modules), plus end-to-end checks in `language_predicates_contract.rs`; `def:` equals the union of the definition predicates in every language (`def_is_the_union_of_the_definition_predicates_in_every_language`); `modified:` parsing and find time formatting have zone-explicit unit tests (DST gap and fold, midnight transitions, leap second, LMT rounding, range limits) and subprocess `TZ` tests (`modified_predicate.rs`) |
| §5 supply chain | partial | deny (three graphs), weekly advisories (three graphs), vet (fuzz graph excluded), build-script and proc-macro allow-lists; 179 vet exemptions unaudited; no `cargo-auditable` (accepted: binaries ship `SHA256SUMS`; proposed default: revisit with provenance) |
| §6 operations/delivery | partial | release record = tag + CI run + `SHA256SUMS`; rollback = yank + new patch release (SECURITY.md). No service deployment |
| §7 platform | implemented / partial | targets in CI-5/CI-6; no `no_std`/Wasm/TLS in scope |
| §8 provenance | partial | per-archive digests verified across jobs; `SOURCE_COMMIT` asset and build-provenance attestations; release binaries smoke-run before packaging; reproducible builds **not** claimed (proposed default: out of scope until a consumer needs them). Security response: SECURITY.md (private reporting must be enabled by the owner) |
| §9 activation | see below | |
| §10 governance | partial | threat model maintained; CODEOWNERS; versioning contract in CHANGELOG/SECURITY.md. **Maintainer handoff and access revocation — proposed default:** the repository admin is the sole maintainer and the second write collaborator is the designated successor; on handoff or departure, (1) transfer crates.io ownership with `cargo owner --add` before removing the old owner, (2) rotate or delete `CARGO_REGISTRY_TOKEN` (or move to trusted publishing), (3) remove the departing account's repository write access and environment-reviewer role, (4) re-check CODEOWNERS. Owner to confirm |

### §9 product-domain activation

| Row | Applies | Status | Contract / decision |
| --- | --- | --- | --- |
| untrusted text/bytes/files | yes | partial | INPUT above; threat model B1-B6 |
| JSON / serialized records | yes | implemented | `rdump.v2` schema, closed request types, `Unknown` variants, schema snapshots in `docs/generated/` |
| HTTP/RPC/messaging endpoints | yes (MCP JSON-RPC over stdio) | implemented | limits, cancellation, error mapping and JSON-RPC conformance in `crates/rdump-mcp/docs/` |
| persistent data | N/A | — | only user config files (presets) are written, through `atomic_write`; no database |
| authenticates users/services | N/A | — | stdio server trusts its single client (the process owner); `RDUMP_MCP_ALLOWED_ROOTS` is scoping, not authorization. Continuation tokens are sequential counters and are not authorization (accepted: one client per process) |
| credentials/keys | yes | partial | rdump holds no credentials. CI: `CARGO_REGISTRY_TOKEN` (repository-scoped, owner action recorded). Searched content: heuristic withholding (private-key headers, tokens); a heuristic cannot be complete |
| telemetry | N/A | — | none emitted |
| deploys a service | N/A | — | `rdump-mcp` is a subprocess launched by the client; no deployment plane |
| availability/privacy/legal obligations | N/A | — | **proposed default:** none declared; no SLO |
| CLI / automation endpoint | yes | implemented | grammar via clap, `--help`/`--version`, stdout/stderr and exit contract in `main.rs`, JSON as stable machine output; exit codes listed in `--help` (sixth pass); `rdump-mcp --help`/`--version`, other arguments exit 2 (seventh pass) |
| configuration (files/args/env) | yes | implemented | precedence: CLI flags > execution profile > `RDUMP_MAX_SEARCH_MILLIS` fallback; config files: local `.rdump.toml` presets override global presets; invalid config files fail with `config` errors; invalid numeric env vars fail with the variable named: the CLI checks `RDUMP_MAX_SEARCH_MILLIS` (empty means unset) and `RDUMP_LOG_DIAGNOSTICS` (exit 2); `rdump-mcp` checks every `RDUMP_MCP_*` setting and `RDUMP_MAX_CONCURRENT_SEARCHES` at startup (empty is invalid there). The library policy variables (`RDUMP_MAX_CONCURRENT_SEARCHES`, `RDUMP_SEARCH_CHANNEL_CAPACITY` / `RDUMP_ASYNC_CHANNEL_CAPACITY`, `RDUMP_CANCEL_CHECK_INTERVAL`) are trimmed, fall back to the default when invalid (a library has no process to stop) and are capped at 1,048,576; `RDUMP_CANCEL_CHECK_INTERVAL` sets how often (every Nth candidate, default 1) the engine checks cancellation between files; semantic parsing, querying and parse-gate waits check it within a file (eighth pass). Env vars: `RDUMP_LOG_DIAGNOSTICS`, `RDUMP_MAX_SEARCH_MILLIS`, `RDUMP_MAX_CONCURRENT_SEARCHES`, `RDUMP_SEARCH_CHANNEL_CAPACITY`, `RDUMP_ASYNC_CHANNEL_CAPACITY`, `RDUMP_CANCEL_CHECK_INTERVAL`, `RDUMP_TEST_CONFIG_DIR` (debug builds only), and the `RDUMP_MCP_*` set documented in `crates/rdump-mcp/docs/runtime-guide.md` (guarded by `doc_sync.rs::runtime_guide_documents_every_mcp_environment_variable`). No secrets are read from env; no reload |
| files, temp space, child processes | yes (no children) | implemented | atomic publication, symlink policy, size limits, non-blocking regular-file opens; children N/A (INPUT-4) |
| human text / identifiers | yes | implemented | **proposed default (recorded here):** bytes are UTF-8 (lossy for non-UTF-8 file names in human output, raw bytes in fingerprints); no Unicode normalization; `contains:` is case-insensitive with Unicode `to_lowercase` per line, `ext:` with ASCII-only `eq_ignore_ascii_case`, `name:`/`path:` globs and `matches:` are case-sensitive; no localization; bidi and line separators escaped |
| containers | N/A | — | no Dockerfile or image |
| finite resources / caches | yes | implemented / partial | budgets above; MCP session cache: TTL 15 min, 16 sessions, 256 MiB, LRU; parse gate 10 MiB of source process-wide (proposed default). Gap: first-result latency target (≤ 150 ms under 50k files) not met, 2.9 s measured (`docs/operational-targets.md`) |
| sensitive data | yes | partial | rdump stores nothing; it may *emit* sensitive file content to stdout or an MCP client. Withholding is heuristic; `RDUMP_MCP_ALLOWED_ROOTS` limits scope |
| time / random / identifiers | yes | partial | budgets use monotonic `Instant`; `modified:` relative values use `SystemTime::now()`, absolute dates are interpreted in the **local time zone** via `chrono::Local` and a date in a DST gap or overlap is rejected (`helpers.rs`, `.single()`); tests use explicit mtimes. No randomness; session ids are process-local counters. **Proposed default:** document the local-time-zone interpretation in the `modified:` reference |

## Counts

| Status | Rows |
| --- | --- |
| implemented | 59 |
| partial | 17 |
| accepted | 1 |
| N/A | 18 |
| **total** | **95** |

Counted over every rule row above, excluding the defects table and the `§9 activation` pointer
row; a row whose status mentions "partial" (including "partial / accepted") counts as partial.
Re-counted after the sixth-pass merge (was 42 / 34 / 1 / 18). The remaining partial rows are
owner actions (vet exemptions, repository settings), recorded accepted risks
(INPUT-5 races, heuristic secret withholding, untested `x86_64-apple-darwin`), or measurement
not yet in place (MCP latency).
