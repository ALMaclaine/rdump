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

const USAGE: &str = "\
Usage: rdump-mcp [--help | --version]

Serves the rdump MCP server over stdin/stdout (JSON-RPC, one message per line).
Settings come from RDUMP_MCP_* environment variables; see docs/runtime-guide.md.

Exit status: 0 after stdin closes or stdout's reader goes away, 1 on a fatal error
(for example an invalid RDUMP_MCP_* value), 2 on an invalid command line.";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Invocation {
    Serve,
    Help,
    Version,
    /// An argument the server does not accept; it must not be ignored, because a host
    /// that passes options (for example a root to confine searches to) would otherwise
    /// get an unconfined server (Rust-OE CLI-2).
    Invalid(String),
}

fn invocation(mut args: impl Iterator<Item = std::ffi::OsString>) -> Invocation {
    let Some(first) = args.next() else {
        return Invocation::Serve;
    };
    let parsed = match first.to_str() {
        Some("-h" | "--help") => Invocation::Help,
        Some("-V" | "--version") => Invocation::Version,
        _ => Invocation::Invalid(first.to_string_lossy().into_owned()),
    };
    if matches!(parsed, Invocation::Invalid(_)) {
        return parsed;
    }
    match args.next() {
        Some(extra) => Invocation::Invalid(extra.to_string_lossy().into_owned()),
        None => parsed,
    }
}

fn main() -> ExitCode {
    match invocation(std::env::args_os().skip(1)) {
        Invocation::Serve => {},
        Invocation::Help => return print_stdout(USAGE),
        Invocation::Version => {
            return print_stdout(concat!("rdump-mcp ", env!("CARGO_PKG_VERSION")));
        },
        Invocation::Invalid(arg) => {
            report(&format!(
                "unexpected argument '{}'\n\n{USAGE}",
                arg.escape_debug()
            ));
            return ExitCode::from(2);
        },
    }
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

/// Prints `text` and a newline to stdout; a failed write (for example a closed pipe) is
/// exit status 1.
fn print_stdout(text: &str) -> ExitCode {
    if writeln!(std::io::stdout().lock(), "{text}").is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Writes a fatal error to stderr (stdout carries the protocol). A failed
/// stderr write is ignored: there is nowhere else to report it.
fn report(message: &str) {
    let _ignored = writeln!(std::io::stderr().lock(), "rdump-mcp: {message}");
}

#[cfg(test)]
mod tests {
    use super::{Invocation, invocation};
    use std::ffi::OsString;

    fn parse(args: &[&str]) -> Invocation {
        invocation(args.iter().map(OsString::from))
    }

    #[test]
    fn only_help_and_version_are_accepted() {
        assert_eq!(parse(&[]), Invocation::Serve);
        assert_eq!(parse(&["--help"]), Invocation::Help);
        assert_eq!(parse(&["-h"]), Invocation::Help);
        assert_eq!(parse(&["--version"]), Invocation::Version);
        assert_eq!(parse(&["-V"]), Invocation::Version);
        assert_eq!(parse(&["--root"]), Invocation::Invalid("--root".into()));
        assert_eq!(parse(&["serve"]), Invocation::Invalid("serve".into()));
        assert_eq!(parse(&["--version", "x"]), Invocation::Invalid("x".into()));
    }
}
