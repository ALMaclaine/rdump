# rdump-contracts

Shared, serializable contract types for the [rdump](https://github.com/almaclaine/rdump)
CLI, Rust SDK, and MCP server: `SearchRequest`, `SearchResponse`, `Limits`, `ErrorCode`,
`SearchStatus`, progress events, and related enums. Every type implements `serde`
`Serialize`/`Deserialize` and `schemars::JsonSchema`.

The wire format is versioned by `SCHEMA_VERSION` (currently `rdump.v2`); hosts should gate
behavior on the `schema_version` field of responses. Evolving enums are `#[non_exhaustive]`,
so match them with a wildcard arm.

Most users want the [`rdump`](https://crates.io/crates/rdump) crate (search engine and SDK)
or [`rdump-mcp`](https://crates.io/crates/rdump-mcp) (MCP stdio server) rather than this
crate directly.

License: MIT OR Apache-2.0
