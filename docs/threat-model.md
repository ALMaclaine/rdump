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
| B1 | RQL query (CLI args, MCP `query`) | text of any shape | 64 KiB / depth 64 / 1,024 predicates checked before recursion; alternating-token validation before Pratt parsing; `rql_parse` fuzz target; typed `QueryValidation` errors |
| B2 | User regex/glob predicates | patterns | 10 MiB compiled regex limit, 200 ms evaluation budget, linear-time regex engine; globs bounded by B1 |
| B3 | Searched file contents | bytes of any file under `root` | 10 MiB size limit enforced on metadata *and* bytes read (reads stop at limit + 1); binary and secret-like content suppressed; tree-sitter parsing of UTF-8 only |
| B4 | Directory tree | names, symlinks, ignore files | `ignore` walker; root-boundary checks; root ignore files read through a 1 MiB bound; optional `max_depth` |
| B5 | Config files (`.rdump.toml`, global config) | TOML | 1 MiB bound before parsing; typed errors |
| B6 | MCP stdio requests | JSON-RPC from the client | 10 MiB line bound before buffering; 64 in-flight requests with stdin backpressure; per-field string/collection bounds; server-side output ceilings; optional `RDUMP_MCP_ALLOWED_ROOTS`; drain on EOF |
| B7 | Outputs (`--output`, config saves, generated docs) | n/a (integrity) | write to `.partial`, rename on success; previous file preserved on failure |

## Threats and dispositions

| Threat | Boundary | Disposition |
| --- | --- | --- |
| Stack overflow / process abort from nested or long queries | B1 | Mitigated (bounds + fuzzing; reproduced before the fix) |
| Panic from malformed token sequences | B1 | Mitigated (pre-Pratt validation; fuzz regression corpus) |
| ReDoS / regex memory exhaustion | B2 | Mitigated (regex crate is linear-time; size and time budgets) |
| Memory exhaustion from huge or growing files | B3 | Mitigated (bounded reads) |
| Memory exhaustion from huge MCP messages or unbounded output | B6 | Mitigated (bounded reads, output ceilings, field bounds) |
| Request flood exhausting threads/memory | B6 | Mitigated (64 in-flight, backpressure) |
| MCP client reads files outside the intended project | B6 | **Accepted by default / mitigated when configured**: without `RDUMP_MCP_ALLOWED_ROOTS` a client can read anything the server process can. The allow-list is a canonical-path prefix check at request time, not race-free confinement; run the server with least filesystem privilege |
| Secrets surfaced in results | B3 | Partially mitigated: secret-like content is suppressed heuristically; this is not a guarantee. Results go only to the invoking user/client |
| Symlink escape from `root` during the walk | B4 | Partially mitigated by root-boundary checks; a concurrent attacker able to rewrite the tree can race them (no descriptor-based confinement) |
| Truncated or corrupt output artifacts | B7 | Mitigated (partial + rename); not durable against power loss |
| Malicious dependency / build script | supply chain | Mitigated by review controls: cargo-deny (advisories, licenses, sources, exact build-script allow-list), cargo-vet imports + reviewed exemptions, SHA-pinned CI actions. Residual: exemptions are unaudited |
| Grammar/parser bugs in tree-sitter C code | B3 | Accepted: upstream C parsers process untrusted file bytes; updates follow advisories |

## Out of scope

Multi-user or network-exposed deployments (rdump-mcp is a local stdio server for one
client); authentication/authorization (the MCP client is trusted to the extent of the
server's filesystem access).
