# rdump Stability Policy

## CLI

- Command names, top-level flags, and machine-oriented output modes follow semver.
- Human-readable prose and examples may evolve between minor releases.
- Scripted consumers should prefer explicit formats and timestamp flags over default prose.

## SDK

- `search`, `search_iter`, `search_with_stats`, `search_path_iter`, `search_paths`, and request/contract execution APIs are semver-governed.
- CLI-facing clap structs remain available for compatibility, but new programmatic integrations should prefer `rdump_contracts::SearchRequest` plus `execute_search_request`.

## MCP

- Structured payloads are guarded by `schema_version`.
- New response fields and new values of response-only enums (statuses, result kinds, error codes, progress events, stability and language tiers) may be added compatibly: older clients ignore unknown fields and read unknown values as `unknown`.
- Request enums (`output`, `error_mode`, `execution_profile`, …) are strict everywhere: an unknown value fails on an older server instead of being silently misread. The SDK's `SearchRequest` and its `limits` also reject unknown fields. MCP tool arguments are open: an older server ignores a tool-argument field it does not know, so check `rdump://docs/capabilities` before relying on a newer one. Responses echo `output` and `error_mode` with the same strict types.
- Breaking payload changes require a schema version change and release-note callout.
