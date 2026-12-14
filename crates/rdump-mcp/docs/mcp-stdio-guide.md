# rdump MCP stdio Integration Guide

## Process model

- Launch `rdump-mcp` as a long-lived stdio subprocess.
- Requests are independent and safe to pipeline within the configured concurrency limit.
- Send `initialize` first: until then, every request except `initialize` and `ping` is answered with `invalid_request`.
- stdin is always read, so closing stdin and `notifications/cancelled` take effect even when the server is busy. At most 64 requests execute at once; up to 256 more (32 MiB of request text) wait in arrival order, and further requests are answered at once with `server_overloaded` (retry later). `ping` is answered immediately, even at capacity.
- Search work runs in blocking tasks, as does the repository walk of `validate_query` and `explain_query`, which also take a search slot, run under the default execution budget, and stop when cancelled. Sending `notifications/cancelled` with the request's `requestId` stops that search at its next cancellation check (during discovery, before each file, and during semantic parsing and querying), or at once if it is still queued or waiting for a search slot; as the MCP specification asks, the cancelled request then gets no response, and any continuation session it created is dropped. The id can be reused immediately.
- Request ids are compared by JSON value (`1` and `"1"` are different requests). Ids must be strings or integers that fit in 64 bits; `null`, fractional, larger, boolean, array, and object ids are rejected with `invalid_request`. A request whose id is still queued or in flight is answered with `invalid_request` and not executed.
- One JSON-RPC object per line: batches (arrays), a missing or wrong `"jsonrpc": "2.0"`, and a non-string `method` are rejected with `invalid_request`; `params` that is not an object gets `invalid_params`.
- A panic in a request handler is answered with a generic internal error.
- Notifications (messages without an `id`) are never answered and never run work: only `notifications/cancelled` has an effect. A request method sent without an id (for example `tools/call`) is ignored. Errors for lines that cannot be tied to a request (oversized, not UTF-8, not JSON, invalid id) carry `"id": null`.
- No output line exceeds the 10 MiB message limit: a response that would (JSON escaping can make a response several times larger than its raw content) is replaced by an error naming the limit (an `isError` tool result for `tools/call`); lower the output limits or use `summary`/`paths`.
- Shutdown: close stdin. Queued and in-flight requests may finish and be answered for up to `RDUMP_MCP_SHUTDOWN_DRAIN_MS` (default 10000); then queued requests are answered with a cancellation error, in-flight work is cancelled, and after a further 5 s the server exits, abandoning output the client has not read (even if a stdout write is blocked). This bound holds at any load. If stdout is closed (broken pipe), in-flight searches are cancelled and the server exits with status 0.
- Numeric `RDUMP_MCP_*` settings must be integers; a value that does not parse (for example `60s`) stops the server at startup with a message naming the variable.

## Safe defaults

- Start with `validate_query`, then `explain_query`, then `search`.
- Prefer `output=summary` or `output=paths` first.
- Use `output=outline` to see a file's definitions (signatures without bodies) before reading it in full; `outline_all=true` lists every definition, not only those containing a match.
- Use the `pack` tool to get the results as one prompt-ready document (`style` xml or markdown; `content` full, snippets or outline; `diff`, `remove_comments`, inline `instructions` up to 64 KiB). The pack is the text content; the structured content is its summary.
- Keep default limits unless a host explicitly needs more output.
- Treat `schema_version` as the contract key for structured payloads.
- Follow `continuation_token` exactly as returned; tokens are versioned and carry a staleness checksum (not tamper protection: they only name sessions cached in this process).

## Concurrency and limits

- `RDUMP_MCP_MAX_CONCURRENT_SEARCHES` controls concurrent searches.
- `RDUMP_MCP_SESSION_TTL_SECONDS` bounds cached continuation-session lifetime.
- `RDUMP_MCP_MAX_CACHED_SESSIONS` bounds retained pagination sessions in memory.
- `RDUMP_MCP_MAX_CACHED_SESSION_BYTES` (default 268435456, 256 MiB) bounds their estimated state; least-recently-used sessions are evicted to fit, and a search whose state alone is larger gets no `continuation_token` (rerun with `offset` set to `next_offset`).
- `execution_budget_ms` bounds total search runtime. When a search sets neither it nor a `batch`/`agent` `execution_profile` (which carry their own budgets), the server applies 60000 ms; override with `RDUMP_MCP_DEFAULT_EXECUTION_BUDGET_MS` (`0` disables the default). A client `execution_budget_ms` of `0` means "no preference" (the default or profile budget applies), and larger values are capped at 600000 ms (`RDUMP_MCP_MAX_EXECUTION_BUDGET_MS`).
- A `null` output limit means the server maximum (see `rdump://docs/capabilities`), not unlimited. For `max_total_tokens` (no default) that is 2097152, the token estimate of the 8 MiB `max_total_bytes` ceiling.
- `semantic_budget_ms` and `max_semantic_matches_per_file` bound semantic evaluation.
- `pack` is bounded by `limits.max_results` (documents), `limits.max_bytes_per_file` (each document body, cut at a line and marked `truncated`), and `limits.max_total_bytes` and `limits.max_total_tokens` for the whole pack, with the `search` defaults. `max_total_bytes` is capped at 4 MiB (half the stdio message limit, so the pack fits after JSON escaping). The first document is always kept. Its `continuation_token` is stateless (an offset plus a fingerprint of the arguments, refused for other arguments; no session is cached): the next call runs the search again and packs the files after the previous pack, with a tree of its own files.
- `error_mode` chooses `skip_errors` vs `fail_fast`.

## Integration notes

- Resources expose docs, capabilities, active config, and presets.
- `rdump://docs/session-cache` exposes live session-cache limits, eviction counters, `progress_dropped` (progress notifications dropped because the client read too slowly), and `replies_dropped` (transport rejections and `ping` replies dropped because the client read nothing from stdout for 5 s while they piled up; otherwise the server stops reading stdin until they are delivered) for operators.
- An unknown, expired, or mismatched `continuation_token` is answered like any other search failure: an `isError` tool result with an `invalid_request` error envelope.
- `rdump://docs/schema-examples` exposes sample request and response payloads for contract validation.
- Hosts that include `_meta.progressToken` on `tools/call` requests for `search` receive `notifications/progress` updates before the final tool result. The token is echoed unchanged (a number stays a number); `progress` is a sequence number that increases with every notification, the phase and its counts are in `message`, and `total` is set on the final notification.
- Prompts expose onboarding and conservative search workflow guidance.
- Tool results can be returned with `is_error=true` and a typed error payload; do not assume protocol-level failure for all tool errors.
