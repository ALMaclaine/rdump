//! `rdump-mcp`: serves the rdump MCP server over stdin/stdout.

// Dependencies used by the library target of this package (unused_crate_dependencies is forbidden).
use rdump as _;
use rdump_contracts as _;
use schemars as _;
use serde as _;
use serde_json as _;
use turbomcp as _;
use turbomcp_server as _;
// Dev-dependencies used by integration tests, visible to this target's test build.
#[cfg(test)]
use anyhow as _;
#[cfg(test)]
use tempfile as _;
#[cfg(test)]
use turbomcp_client as _;
#[cfg(test)]
use turbomcp_protocol as _;
#[cfg(test)]
use turbomcp_transport as _;

/// Error type returned by the server entry point.
type MainError = Box<dyn std::error::Error>;

#[tokio::main]
async fn main() -> Result<(), MainError> {
    rdump_mcp::run_stdio().await
}
