# rdump threat model

Required by Rust-OE standards §10 because rdump accepts untrusted input across several trust
boundaries. Owner: rdump maintainer. Revalidate when a new input source, transport, output
path, subprocess, or network access is added, and before each release.

## System and assets

rdump is a local, read-only code search tool: a CLI (`rdump`), a library (`rdump`,
`rdump-contracts`), and an MCP stdio server (`rdump-mcp`) for AI clients. It walks a
directory tree, reads files, parses them with tree-sitter, and returns matches.

Assets: confidentiality of files the process can read (source, secrets); availability of the
host (CPU, memory, stack, disk) and of the MCP session; integrity of files rdump writes
(`--output`, `rdump preset` config, generated docs).

rdump never executes searched code, spawns no subprocesses at search time, and makes no
network requests.

## Trust boundaries

| # | Boundary | Untrusted input | Controls |
| --- | --- | --- | --- |
| B1 | RQL query (CLI args, MCP `query`) | text of any shape | 64 KiB / depth 64 / 1,024 predicates checked on the token stream (quoted parentheses do not count) before recursion; alternating-token validation before Pratt parsing; `rql_parse` fuzz target; typed `QueryValidation` errors |
| B2 | User regex/glob predicates | patterns | 10 MiB compiled regex limit, 200 ms evaluation budget, linear-time regex engine; globs bounded by B1 |
| B3 | Searched file contents | bytes of any file under `root` | 10 MiB size limit enforced on metadata *and* bytes read (reads stop at limit + 1); binary and secret-like content suppressed; tree-sitter parse and query matching stop at the semantic/execution deadline; syntax highlighting (syntect + Oniguruma C library) skipped for lines over 4 KiB or content over 1 MiB |
| B4 | Directory tree | names, symlinks, ignore files | `ignore` walker with rdump's own ignore-file loading: every ignore file (root and nested `.rdumpignore`/`.gitignore`/`.ignore`, `info/exclude`, global) is opened only if it is a regular file, non-blocking (`O_NONBLOCK`), and re-checked by identity after open; 1 MiB per file, 2 MiB and 10,000 rules per walk; root-boundary checks; walk inside the execution budget and cancellation; unreadable entries and default-depth skips reported as `partial_success`; optional `max_depth` |
| B5 | Config files (`.rdump.toml` at the search root only — repository-controlled — and the per-user global `<config dir>/rdump/config.toml`) | TOML | candidates must be regular files owned by the current user (the local one not a symlink), re-checked after open, so a FIFO cannot block; 1 MiB bound before parsing; preset include depth 32, 256 presets, expansion bounded to 64 KiB / 1,024 clauses, total resolution 16 MiB, checked arithmetic; typed `config` errors; saves refuse symlinked config dirs and unmanaged keys |
| B6 | MCP stdio requests | JSON-RPC from the client | 10 MiB line bound before buffering; stdin always read; 64 running requests plus a bounded wait queue (256 / 32 MiB, then `server_overloaded`); id-less requests never executed; replies capped at 10 MiB; invalid numeric `RDUMP_MCP_*` settings fail startup; per-field string/collection bounds; server-side output ceilings; optional `RDUMP_MCP_ALLOWED_ROOTS`; default 60 s execution budget, client budgets clamped (0 → default, max 600 s); `notifications/cancelled` honored, including for searches queued on a permit and for semantic work in progress (parse, query, parse-gate wait); `validate_query`/`explain_query` take a search slot and run under the default budget; panic payloads never sent; duplicate in-flight ids rejected; drain on EOF bounded by `RDUMP_MCP_SHUTDOWN_DRAIN_MS` (10 s) plus 5 s grace even when stdout is not read; session cache bounded by count and bytes (256 MiB); broken stdout cancels in-flight work |
| B7 | Outputs (`--output`, config saves, generated docs) | n/a (integrity) | write to a uniquely named temporary file created with `create_new` (never opens an existing file or symlink), rename on success; previous file preserved on failure |
| B8 | Release pipeline (tags, CI publish, `CARGO_REGISTRY_TOKEN`) | tag pushes, dependency build code | secret-free build jobs record per-archive digests; `publish` verifies the exact artifact set and digests and requires the tag on `main`; tag/version check; exact internal requirements; idempotent publish; `SHA256SUMS`; `publish` refuses a release recorded for another commit or left incomplete, never replaces assets, ships `SOURCE_COMMIT`, and attests build provenance (only in the no-build `publish` job). The `release` environment gate exists only once the owner configures it |

## Threats and dispositions

| Threat | Boundary | Disposition |
| --- | --- | --- |
| Stack overflow / process abort from nested or long queries | B1 | Mitigated (bounds + fuzzing; reproduced before the fix) |
| Panic from malformed token sequences | B1 | Mitigated (pre-Pratt validation; fuzz regression corpus) |
| ReDoS / regex memory exhaustion | B2 | Mitigated (regex crate is linear-time; size and time budgets) |
| Memory exhaustion from huge or growing files | B3 | Mitigated (bounded reads, including `rdump query dialect`). Semantic parsing amplifies memory 90–450× per source byte (one 10 MiB bracket-dense file peaked at 4.6 GB without a budget); a process-wide parse gate (10 MiB of source) keeps concurrent searches from multiplying it (a thread already holding a permit is admitted at once, so one thread holding several trees can exceed it) |
| CPU exhaustion from adversarial files (tree-sitter, highlighting, many matches) | B3 | Mitigated when a budget is set (parse/query deadlines; highlight size caps; `contains:` and `matches:` are linear in file size (seventh pass: `contains:` was quadratic and ran past the budget); semantic-budget exhaustion is reported and exits 3). **Accepted for the CLI default:** the interactive profile has no execution deadline, so deeply nested source can run a semantic predicate for minutes; use `--execution-budget-ms` or `--execution-profile agent` on untrusted trees. MCP always has a budget |
| Memory/stack exhaustion from repository config presets | B5 | Mitigated (expansion bounds and a 16 MiB total resolution cap; reproduced >6 GB, a stack overflow, and 12.4 GB via metadata amplification before the fixes; fuzzed by `preset_expansion`) |
| Hang from a non-regular config or ignore file (FIFO) or config planted above the root | B4, B5 | Mitigated (root-only config lookup; regular-file check, `O_NONBLOCK` open, identity/owner re-check after open). Residual: on Unix targets not listed in `backend/safe_files.rs` (Linux, Android, Apple, the BSDs, illumos, Solaris, Haiku, QNX, AIX, Hurd, Cygwin, Redox, Emscripten), `O_NONBLOCK` is not set, so a FIFO swapped in between check and open can block |
| Untrusted text drives the terminal (escape sequences, bidi overrides, line separators in file names or content) | B3, B4 | Mitigated (C0/C1 controls, Unicode `Bidi_Control` and U+2028/2029 escaped in names in every human format and stderr; neutralized in content when stdout is a terminal). `cat`, `-o` and JSON stay byte-exact by design |
| Slow or hung MCP client blocks shutdown or cancellation | B6 | Mitigated (stdin is always read, so EOF and `notifications/cancelled` are seen at any load; writer task; bounded drain abandons unread output; replies capped at the 10 MiB message limit) |
| CLI memory grows with matched content | B3 | Accepted: CLI limits are unlimited by default and results are collected before rendering (each file ≤ 10 MiB); use `--limit`/budgets on huge trees |
| Ignore files exhausting memory/CPU or blocking the walk | B4 | Mitigated (fifth pass; reproduced a 12 MB nested `.rdumpignore` at 54 s / 5.4 GB and FIFO hangs before the fix): safe open, per-file/total byte and rule budgets, skipped files reported |
| Memory exhaustion from huge MCP messages or unbounded output | B6 | Mitigated (bounded reads, output ceilings, field bounds) |
| Request flood exhausting threads/memory | B6 | Mitigated, coarsely: 64 running requests, a bounded wait queue (256 requests / 32 MiB) then `server_overloaded`, and a search-permit semaphore. Memory is bounded but large: queued input up to 32 MiB, running requests' file reads (≤ 10 MiB each) and responses near the 8 MiB output ceiling, plus parse trees for about 10 MiB of source at a time (the parse gate). The fifth-pass estimate of 1–1.5 GiB was low: four concurrent semantic searches measured 3.5 GB before the gate and 1.2 GB after |
| MCP client reads files outside the intended project | B6 | **Accepted by default / mitigated when configured**: without `RDUMP_MCP_ALLOWED_ROOTS` a client can read anything the server process can. The allow-list is a canonical-path prefix check at request time, not race-free confinement; run the server with least filesystem privilege |
| Hard link inside an allowed root to a file outside it | B6, B4 | **Accepted**: `RDUMP_MCP_ALLOWED_ROOTS` compares canonical paths, and a hard link has no outside path to detect (reproduced). Needs an attacker who can create entries under the root (git clones cannot create hard links); use OS-level confinement where that matters |
| Secrets surfaced in results | B3 | Partially mitigated: secret-like content is suppressed heuristically; this is not a guarantee. Results go only to the invoking user/client |
| Symlink escape from `root` during the walk | B4 | Partially mitigated: root-boundary checks; searched files are opened without following a leaf symlink and re-checked by identity after open (Unix only: on Windows a swap between the check and the open is not detected, a symlink already in place is rejected); re-resolved candidates outside the root are dropped (a racing leaf swap leaked in 17 of 150 runs before, 0 of 900 after). Residual: a concurrent attacker who swaps a *directory* above the file can still race the checks (no descriptor-based confinement) |
| Ignore file planted in a parent of the root hides files | B4 | Accepted: `.rdumpignore` and `.ignore` files in ancestors of the root are honoured (and `.gitignore` within the same git repository), as ripgrep does; ignore files are bounded and opened safely |
| Truncated or corrupt output artifacts | B7 | Mitigated (exclusive temp file + rename); `--output` is not fsynced, so not durable against power loss |
| Planted `*.partial` symlink redirects a write (e.g. a cloned repo's `.rdump/config.toml.partial -> ~/.bashrc`) | B7 | Mitigated (reproduced before the fix; temp files are created exclusively under unique names) |
| Malicious dependency / build script | supply chain | Partially mitigated: cargo-deny (advisories, licenses, sources, exact build-script allow-list) on the shipped graph **and** on the dev graph (build scripts run on every CI and developer build); cargo-vet imports and per-crate publisher trust; SHA-pinned CI actions. Residual: 179 cargo-vet exemptions are an unaudited inventory and the vet lane is informational |
| Registry token or release theft / unreviewed release | B8 | Partially mitigated: build steps run without secrets; one `publish` job in the `release` environment; tag must match all crate versions. Residual until the owner configures it: `CARGO_REGISTRY_TOKEN` is a **repository** secret, so any workflow on any pushed branch can read it and environment reviewers cannot guard it; no branch/tag protection or environment reviewers; not OIDC trusted publishing |
| Dependency proc macros and build scripts run at build time | B8 | Partially mitigated: build scripts allow-listed by cargo-deny (workspace, dev and fuzz graphs); registry proc macros allow-listed at exact versions (`supply-chain/proc-macros.toml`, `cargo xtask proc-macros`); neither list is an audit. `release.sh prepare` runs no build, so dependency code never runs next to the maintainer's release credentials |
| Grammar/parser bugs in tree-sitter or Oniguruma C code | B3 | Accepted: upstream C code processes untrusted file bytes; updates follow advisories |

## Out of scope

Multi-user or network-exposed deployments (rdump-mcp is a local stdio server for one
client); authentication/authorization (the MCP client is trusted to the extent of the
server's filesystem access).
