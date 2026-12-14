# rdump-mcp

`rdump-mcp` exposes `rdump` search, language metadata, and query-inspection capabilities over the Model Context Protocol.

## Install and run

```sh
cargo install rdump-mcp
```

The server speaks MCP over stdin/stdout and takes no arguments except `--help` and
`--version`. Configure your host to launch the `rdump-mcp` executable, for example:

```json
{ "mcpServers": { "rdump": { "command": "rdump-mcp" } } }
```

With Claude Code:

```sh
claude mcp add rdump -e RDUMP_MCP_ALLOWED_ROOTS="$PWD" -- rdump-mcp
```

Set `RDUMP_MCP_ALLOWED_ROOTS` (a platform path list) to restrict which directories may be
searched; see `docs/runtime-guide.md` for every `RDUMP_MCP_*` setting.

## Tools

- `search`
- `pack`: one prompt-ready document (XML or Markdown) from a search: summary, tree of
  the packed files, documents (full text, snippets or outline; optional git diffs and
  comment removal) and inline instructions, cut to `limits` and paged with
  `continuation_token`
- `validate_query`
- `explain_query`
- `list_languages`
- `describe_language`
- `language_matrix`
- `predicate_catalog`
- `rql_reference`
- `sdk_reference`
- `capability_metadata`

## Resources

- `rdump://docs/rql`
- `rdump://docs/sdk`
- `rdump://docs/runtime`
- `rdump://docs/stdio`
- `rdump://docs/session-cache`
- `rdump://docs/schema-examples`
- `rdump://docs/stability`
- `rdump://docs/capabilities`
- `rdump://docs/predicates`
- `rdump://docs/languages`
- `rdump://docs/language-matrix`
- `rdump://docs/examples`
- `rdump://config/active`
- `rdump://config/presets`

## Contracts

- Structured tool outputs include `schema_version`.
- Tool errors use typed error payloads with `code`, `message`, and remediation hints.
- Requests accept `error_mode` so hosts can choose `skip_errors` or `fail_fast`.
- Hosts should branch on `schema_version` instead of assuming payload stability across major changes.

## Limits and defaults

- Default output is `snippets`.
- Default limits come from `capability_metadata`.
- Error handling defaults to `skip_errors`.
- Prefer `summary` or `paths` for broad repo scans before escalating to `full`.
- `output: "outline"` returns definition signatures without bodies (`definitions` per item: `kind`, `name`, `start_line`, `end_line`, `signature`); by default the definitions containing a match, or all of them with `outline_all: true`. `describe_language` reports each language's `outline` support (`signatures`, `partial`, `none`).
- Responses estimate tokens (`bytes_div_4`): each text-carrying item has `tokens_estimate` and each page `estimated_tokens`. Set `limits.max_total_tokens` to end a page at that many estimated tokens (`truncation_reason: "token_budget"`) and fetch the rest with `continuation_token`. A server built with `--features tokenizer` also accepts `token_estimator: "o200k_base"` for exact BPE counts (`capability_metadata.token_estimators` lists what it accepts).

## Host expectations

- The server is stdio-based. Requests are independent, but it keeps per-process state: paged searches leave continuation sessions in a bounded in-memory cache (`RDUMP_MCP_MAX_CACHED_SESSIONS`, `RDUMP_MCP_MAX_CACHED_SESSION_BYTES`, `RDUMP_MCP_SESSION_TTL_SECONDS`), so `continuation_token`s only work against the process that issued them.
- A client can search any directory the server process can read. Set `RDUMP_MCP_ALLOWED_ROOTS` (a platform path list) to restrict the `root` a search may name, and run the server with the least filesystem access your client needs. Every setting is listed in `docs/runtime-guide.md`.
- Search concurrency is bounded; tune with `RDUMP_MCP_MAX_CONCURRENT_SEARCHES`.
- Searches without a budget get a 60 s default (`RDUMP_MCP_DEFAULT_EXECUTION_BUDGET_MS`); `notifications/cancelled` stops a search. See `docs/mcp-stdio-guide.md`.
- Hosts should respect typed diagnostics, truncation flags, and typed errors instead of scraping plain text.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
