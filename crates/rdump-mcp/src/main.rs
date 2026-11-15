//! `rdump-mcp`: serves the rdump MCP server over stdin/stdout.

use std::io::Write as _;
use std::process::ExitCode;
use std::time::Duration;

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

/// How long process exit waits for blocking-pool work (searches that have been
/// cancelled but are still inside one file's evaluation) before abandoning it.
const RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Stack size for runtime worker and blocking threads. Query parsing and
/// tree-sitter evaluation recurse; the parser bounds nesting, and this keeps a
/// margin above Tokio's 2 MiB default for that bounded depth.
const THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(THREAD_STACK_BYTES)
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            report(&format!("failed to start the async runtime: {err}"));
            return ExitCode::FAILURE;
        },
    };
    let result = runtime.block_on(rdump_mcp::run_stdio());
    // Do not let a search stuck in one file's evaluation hold the process open.
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            report(&err.to_string());
            ExitCode::FAILURE
        },
    }
}

/// Writes a fatal error to stderr (stdout carries the protocol). A failed
/// stderr write is ignored: there is nowhere else to report it.
fn report(message: &str) {
    let _ignored = writeln!(std::io::stderr().lock(), "rdump-mcp: {message}");
}
