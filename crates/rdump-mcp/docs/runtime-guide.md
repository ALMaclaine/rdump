# rdump Runtime Guide

## Runtime controls

- `execution_budget_ms` or `--execution-budget-ms` bounds total search time. The MCP server applies 60000 ms when a request sets no budget and no budget-carrying profile (`RDUMP_MCP_DEFAULT_EXECUTION_BUDGET_MS` overrides; `0` disables). A client cannot remove the bound: `0` from a client means the default, and client budgets are capped at 600000 ms (`RDUMP_MCP_MAX_EXECUTION_BUDGET_MS`).
- `semantic_budget_ms` or `--semantic-budget-ms` bounds semantic work per file.
- `error_mode=skip_errors` continues past per-file materialization failures.
- `error_mode=fail_fast` stops on the first per-file failure.
- `RDUMP_MCP_MAX_CONCURRENT_SEARCHES` (falling back to `RDUMP_MAX_CONCURRENT_SEARCHES`) tunes concurrency; see [Environment variables](#environment-variables).

## Environment variables

Numeric settings must be integers (surrounding whitespace is ignored); a value that does not
parse, or `0` where zero has no meaning, stops `rdump-mcp` at startup with a message naming the
variable.

| Variable | Default | Meaning |
| --- | --- | --- |
| `RDUMP_MCP_ALLOWED_ROOTS` | unset (any root the process can read) | Platform path list (`:`-separated on Unix, `;` on Windows) of directories clients may search. A requested `root` is canonicalized and must lie under one of them; when set, a missing or disallowed root is `invalid_request`, and entries that do not resolve allow nothing. A canonical-path prefix check, not race-free confinement (hard links are not detected) |
| `RDUMP_MCP_MAX_CONCURRENT_SEARCHES` | `RDUMP_MAX_CONCURRENT_SEARCHES`, else available parallelism | Searches that run at once (search slots); positive |
| `RDUMP_MAX_CONCURRENT_SEARCHES` | available parallelism (4 if unknown) | rdump's own setting, used when the variable above is unset; positive, capped at 1048576 |
| `RDUMP_MCP_DEFAULT_EXECUTION_BUDGET_MS` | `60000` | Budget for a search that sets no positive `execution_budget_ms` and no `batch`/`agent` profile; `0` disables it |
| `RDUMP_MCP_MAX_EXECUTION_BUDGET_MS` | `600000` | Ceiling on client `execution_budget_ms`; positive |
| `RDUMP_MCP_SESSION_TTL_SECONDS` | `900` | Lifetime of a cached continuation session; positive |
| `RDUMP_MCP_MAX_CACHED_SESSIONS` | `16` | Cached continuation sessions; positive |
| `RDUMP_MCP_MAX_CACHED_SESSION_BYTES` | `268435456` (256 MiB) | Estimated state of all cached sessions; positive |
| `RDUMP_MCP_QUEUE_OVERLOAD_MILLIS` | `200` | A search that waited this long for a search slot carries a `queue_overload` diagnostic; positive |
| `RDUMP_MCP_SHUTDOWN_DRAIN_MS` | `10000` | After stdin closes, how long queued and running requests may finish before they are cancelled; `0` skips the drain |

rdump's own `RDUMP_MAX_SEARCH_MILLIS` applies only to a search that ends up with no budget at all
(the server default disabled and no client budget or profile); an invalid value then fails that
search with an error naming the variable.

## MCP server settings

Every `RDUMP_MCP_*` variable the server reads. Numeric values are integers (surrounding
whitespace is ignored); one that does not parse, or is `0` where the table does not give `0`
a meaning, stops the server at startup with a message naming the variable.

| Variable | Default | Meaning |
| --- | --- | --- |
| `RDUMP_MCP_ALLOWED_ROOTS` | unset (any readable root) | Platform path list (`:` on Unix, `;` on Windows) of directories searches may use; a root outside every entry, or one that does not exist, is `invalid_request`. When set but no entry resolves, every search is denied. Canonical-prefix check, not race-free confinement |
| `RDUMP_MCP_MAX_CONCURRENT_SEARCHES` | available parallelism (or 4) | Searches running at once; others wait for a slot |
| `RDUMP_MCP_QUEUE_OVERLOAD_MILLIS` | 200 | A search that waited at least this long for a slot gets a `queue_overload` diagnostic |
| `RDUMP_MCP_DEFAULT_EXECUTION_BUDGET_MS` | 60000 | Budget for a search that sets none and no budget-carrying profile; `0` disables it |
| `RDUMP_MCP_MAX_EXECUTION_BUDGET_MS` | 600000 | Cap on a client's `execution_budget_ms` |
| `RDUMP_MCP_SESSION_TTL_SECONDS` | 900 | Lifetime of a cached continuation session |
| `RDUMP_MCP_MAX_CACHED_SESSIONS` | 16 | Continuation sessions kept in memory |
| `RDUMP_MCP_MAX_CACHED_SESSION_BYTES` | 268435456 (256 MiB) | Estimated state of all cached sessions; least recently used are evicted |
| `RDUMP_MCP_SHUTDOWN_DRAIN_MS` | 10000 | After stdin closes, how long queued and running requests may finish; `0` cancels at once |

The library settings (`RDUMP_MAX_CONCURRENT_SEARCHES`, `RDUMP_SEARCH_CHANNEL_CAPACITY`,
`RDUMP_MAX_SEARCH_MILLIS`, `RDUMP_LOG_DIAGNOSTICS`) apply as well.

## Troubleshooting

- Use `rdump query explain` or the MCP `explain_query` tool before broad semantic searches.
- Prefer `output=summary` or `output=paths` first on large repositories.
- Inspect typed diagnostics, typed errors, and `schema_version` before retrying with larger limits.
- Use explicit language overrides for extensionless or ambiguous files.
- If searches are truncated, increase limits or narrow the query with `ext:` or presets.

## Partial failures

- CLI, SDK request execution, and MCP all support explicit error modes.
- Skipped files surface as typed diagnostics or typed `errors` entries rather than silent drops.
- During metadata-only evaluation, predicates absent from the active registry are treated as neutral and deferred to later stages.

## Library and request surfaces

- `search_with_stats` is the easiest SDK entry point when you need results plus engine stats and diagnostics.
- `search_path_iter` is the path-only SDK surface when a caller does not need file text.
- `SearchRuntime::with_backend(...)` lets SDK, MCP, or adapter code bind searches to a custom `SearchBackend` instead of the default real filesystem.
- `execute_search_request_with_runtime(...)` and `repo_language_inventory_with_runtime(...)` are the backend-aware request and planner entry points.
- `search_async_with_runtime(...)` and `search_async_with_runtime_and_progress(...)` mirror the same runtime seam for Tokio callers.
- Request/response payloads are versioned by `schema_version`; pin automation to that field rather than prose output.
