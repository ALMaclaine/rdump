//! The MCP error envelope serializes exactly as the committed snapshot.

// Dependencies used by other targets of this package (unused_crate_dependencies is forbidden).
use anyhow as _;
use rdump_contracts as _;
use schemars as _;
use serde as _;
use tempfile as _;
use tokio as _;
use turbomcp as _;
use turbomcp_client as _;
use turbomcp_protocol as _;
use turbomcp_server as _;
use turbomcp_transport as _;

use rdump_mcp::responses::tool_error_result;

#[test]
fn mcp_error_envelope_snapshot_matches() {
    let error = rdump::request::contract_error(
        rdump::contracts::ErrorCode::QueryValidation,
        "Invalid query syntax: expected value".to_string(),
        Some("query".to_string()),
        false,
        Some("Use `rdump query explain` to inspect the normalized query.".to_string()),
    );
    let result = tool_error_result(&error, "Query is invalid".to_string())
        .expect("error envelope should build");
    let structured = result
        .structured_content
        .expect("tool error should include structured content");
    let rendered =
        serde_json::to_string_pretty(&structured).expect("envelope should serialize") + "\n";
    assert_eq!(
        rendered,
        include_str!("../../../docs/generated/mcp-error-envelope.snapshot.json"),
        "MCP error envelope diverged from docs/generated/mcp-error-envelope.snapshot.json"
    );
}
