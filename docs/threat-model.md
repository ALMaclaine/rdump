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
| B4 | Directory tree | names, symlinks, ignore files | `ignore` walker; root-boundary checks; root ignore files read through a 1 MiB bound; walk inside the execution budget and cancellation; optional `max_depth` |
| B5 | Config files (`.rdump.toml` at the search root — repository-controlled — and the global config) | TOML | 1 MiB bound before parsing; preset include depth 32, 256 presets, expansion bounded to 64 KiB / 1,024 clauses with checked arithmetic; typed `config` errors |
| B6 | MCP stdio requests | JSON-RPC from the client | 10 MiB line bound before buffering; 64 in-flight requests with stdin backpressure; per-field string/collection bounds; server-side output ceilings; optional `RDUMP_MCP_ALLOWED_ROOTS`; default 60 s execution budget; `notifications/cancelled` honored; drain on EOF bounded by `RDUMP_MCP_SHUTDOWN_DRAIN_MS` (10 s) then cancel; broken stdout cancels in-flight work |
| B7 | Outputs (`--output`, config saves, generated docs) | n/a (integrity) | write to a uniquely named temporary file created with `create_new` (never opens an existing file or symlink), rename on success; previous file preserved on failure |
| B8 | Release pipeline (tags, CI publish, `CARGO_REGISTRY_TOKEN`) | tag pushes, dependency build code | secret-free build jobs; single gated `publish` job; tag/version check; idempotent publish; `SHA256SUMS` |

## Threats and dispositions

| Threat | Boundary | Disposition |
| --- | --- | --- |
| Stack overflow / process abort from nested or long queries | B1 | Mitigated (bounds + fuzzing; reproduced before the fix) |
| Panic from malformed token sequences | B1 | Mitigated (pre-Pratt validation; fuzz regression corpus) |
| ReDoS / regex memory exhaustion | B2 | Mitigated (regex crate is linear-time; size and time budgets) |
| Memory exhaustion from huge or growing files | B3 | Mitigated (bounded reads, including `rdump query dialect`) |
| CPU exhaustion from adversarial files (tree-sitter, highlighting) | B3 | Mitigated (parse/query deadlines; highlight size caps; both reproduced before the fix). Without a configured budget the CLI has no execution deadline |
| Memory/stack exhaustion from repository config presets | B5 | Mitigated (expansion bounds; reproduced >6 GB and a stack overflow before the fix) |
| CLI memory grows with matched content | B3 | Accepted: CLI limits are unlimited by default and results are collected before rendering (each file ≤ 10 MiB); use `--limit`/budgets on huge trees |
| Nested `.gitignore`/`.rdumpignore` and global ignore files are read by the `ignore` crate without rdump's 1 MiB bound; a FIFO named `.gitignore` at the root can block | B4 | Accepted: local, user-controlled trees; revalidate if rdump searches untrusted archives |
| Memory exhaustion from huge MCP messages or unbounded output | B6 | Mitigated (bounded reads, output ceilings, field bounds) |
| Request flood exhausting threads/memory | B6 | Mitigated, coarsely: 64 in-flight requests with stdin backpressure and a search-permit semaphore. Memory is bounded but large: up to 64 × 10 MiB inputs plus responses near the 8 MiB output ceiling (held as structured content and text), on the order of 1–1.5 GiB per session in the worst case |
| MCP client reads files outside the intended project | B6 | **Accepted by default / mitigated when configured**: without `RDUMP_MCP_ALLOWED_ROOTS` a client can read anything the server process can. The allow-list is a canonical-path prefix check at request time, not race-free confinement; run the server with least filesystem privilege |
| Secrets surfaced in results | B3 | Partially mitigated: secret-like content is suppressed heuristically; this is not a guarantee. Results go only to the invoking user/client |
| Symlink escape from `root` during the walk | B4 | Partially mitigated by root-boundary checks; a concurrent attacker able to rewrite the tree can race them (no descriptor-based confinement) |
| Truncated or corrupt output artifacts | B7 | Mitigated (exclusive temp file + rename); `--output` is not fsynced, so not durable against power loss |
| Planted `*.partial` symlink redirects a write (e.g. a cloned repo's `.rdump/config.toml.partial -> ~/.bashrc`) | B7 | Mitigated (reproduced before the fix; temp files are created exclusively under unique names) |
| Malicious dependency / build script | supply chain | Partially mitigated: cargo-deny (advisories, licenses, sources, exact build-script allow-list) on the shipped graph **and** on the dev graph (build scripts run on every CI and developer build); cargo-vet imports and per-crate publisher trust; SHA-pinned CI actions. Residual: 179 cargo-vet exemptions are an unaudited inventory and the vet lane is informational |
| Registry token or release theft / unreviewed release | B8 | Partially mitigated: build steps run without secrets; one `publish` job in the `release` environment; tag must match all crate versions. Residual until the owner configures it: no branch/tag protection or environment reviewers, a second write collaborator can push a `v*` tag; token is a stored secret, not OIDC trusted publishing |
| Grammar/parser bugs in tree-sitter or Oniguruma C code | B3 | Accepted: upstream C code processes untrusted file bytes; updates follow advisories |

## Out of scope

Multi-user or network-exposed deployments (rdump-mcp is a local stdio server for one
client); authentication/authorization (the MCP client is trusted to the extent of the
server's filesystem access).
