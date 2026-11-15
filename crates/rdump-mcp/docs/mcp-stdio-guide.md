# rdump MCP stdio Integration Guide

## Process model

- Launch `rdump-mcp` as a long-lived stdio subprocess.
- Requests are independent and safe to pipeline within the configured concurrency limit.
- At most 64 requests execute at once; beyond that the server stops reading stdin until one finishes.
- Search work runs in blocking tasks. Sending `notifications/cancelled` with the request's `requestId` stops that search at its next per-file check; as the MCP specification asks, the cancelled request then gets no response.
- Notifications (messages without an `id`) are never answered. Errors for lines that cannot be tied to a request (oversized, not UTF-8, not JSON-RPC) carry `"id": null`.
- Shutdown: close stdin. In-flight requests may finish and be answered for up to `RDUMP_MCP_SHUTDOWN_DRAIN_MS` (default 10000); then they are cancelled and the server exits. If stdout is closed (broken pipe), in-flight searches are cancelled and the server exits with status 0.

## Safe defaults

- Start with `validate_query`, then `explain_query`, then `search`.
- Prefer `output=summary` or `output=paths` first.
- Keep default limits unless a host explicitly needs more output.
- Treat `schema_version` as the contract key for structured payloads.
- Follow `continuation_token` exactly as returned; tokens are versioned and carry a staleness checksum (not tamper protection: they only name sessions cached in this process).

## Concurrency and limits

- `RDUMP_MCP_MAX_CONCURRENT_SEARCHES` controls concurrent searches.
- `RDUMP_MCP_SESSION_TTL_SECONDS` bounds cached continuation-session lifetime.
- `RDUMP_MCP_MAX_CACHED_SESSIONS` bounds retained pagination sessions in memory.
- `execution_budget_ms` bounds total search runtime. When a search sets neither it nor a `batch`/`agent` `execution_profile` (which carry their own budgets), the server applies 60000 ms; override with `RDUMP_MCP_DEFAULT_EXECUTION_BUDGET_MS` (`0` disables the default).
- A `null` output limit means the server maximum (see `rdump://docs/capabilities`), not unlimited.
- `semantic_budget_ms` and `max_semantic_matches_per_file` bound semantic evaluation.
- `error_mode` chooses `skip_errors` vs `fail_fast`.

## Integration notes

- Resources expose docs, capabilities, active config, and presets.
- `rdump://docs/session-cache` exposes live session-cache limits, eviction counters, and `progress_dropped` (progress notifications dropped because the client read too slowly) for operators.
- `rdump://docs/schema-examples` exposes sample request and response payloads for contract validation.
- Hosts that include `_meta.progressToken` on `tools/call` requests for `search` receive `notifications/progress` updates before the final tool result.
- Prompts expose onboarding and conservative search workflow guidance.
- Tool results can be returned with `is_error=true` and a typed error payload; do not assume protocol-level failure for all tool errors.
