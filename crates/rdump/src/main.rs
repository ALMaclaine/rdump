//! `rdump` command-line entry point.
//!
//! Exit-status and failure-reporting contract (Rust-OE CLI-1, CLI-2, CLI-5):
//!
//! - `0`: success, including when stdout's reader closes the pipe early (for example
//!   `rdump search … | head`). A broken pipe is an expected downstream close, so the
//!   process exits quietly with no stderr output.
//! - `2`: invalid input (query syntax/validation or an invalid request).
//! - `1`: any other failure, including other stdout/output write failures such as
//!   `ENOSPC`. The full context chain is reported on stderr.
//!
//! Panics are program bugs and keep Rust's default report and exit status (101).

// Dependencies of this package used only by its other targets
// (`unused_crate_dependencies` is forbidden workspace-wide).
#[cfg(test)]
use assert_cmd as _;
use chrono as _;
use clap as _;
use dirs as _;
use dunce as _;
#[cfg(test)]
use filetime as _;
#[cfg(any(test, feature = "async"))]
use futures as _;
use glob as _;
use globset as _;
use ignore as _;
use pest as _;
use pest_derive as _;
#[cfg(test)]
use predicates as _;
#[cfg(test)]
use rayon as _;
use rdump_contracts as _;
use regex as _;
use serde as _;
use syntect as _;
#[cfg(test)]
use tempfile as _;
#[cfg(any(test, feature = "async"))]
use tokio as _;
#[cfg(feature = "async")]
use tokio_stream as _;
use toml as _;
use tree_sitter as _;
use tree_sitter_bash as _;
use tree_sitter_c as _;
use tree_sitter_c_sharp as _;
use tree_sitter_cpp as _;
use tree_sitter_css as _;
use tree_sitter_elixir as _;
use tree_sitter_go as _;
use tree_sitter_haskell as _;
use tree_sitter_html as _;
use tree_sitter_java as _;
use tree_sitter_javascript as _;
use tree_sitter_lua as _;
use tree_sitter_ocaml as _;
use tree_sitter_php as _;
use tree_sitter_python as _;
use tree_sitter_ruby as _;
use tree_sitter_rust as _;
use tree_sitter_scala as _;
use tree_sitter_sequel as _;
use tree_sitter_swift as _;
use tree_sitter_typescript as _;
use tree_sitter_zig as _;

use std::io::{self, ErrorKind, Write};
use std::process::ExitCode;

use rdump::contracts::ErrorCode;

fn main() -> ExitCode {
    match rdump::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if is_broken_pipe(&err) => ExitCode::SUCCESS,
        Err(err) => {
            // Nowhere else to report a failure to write the error itself.
            drop(writeln!(io::stderr().lock(), "{err:#}"));
            // CLI-2: explicit classes first, then I/O, then the legacy message heuristic.
            exit_code_for(rdump::request::classify_error(&err).code)
        },
    }
}

/// Maps a classified error to the process exit status.
fn exit_code_for(code: ErrorCode) -> ExitCode {
    match code {
        ErrorCode::QuerySyntax | ErrorCode::QueryValidation | ErrorCode::InvalidRequest => {
            ExitCode::from(2)
        },
        // `ErrorCode` is non-exhaustive: codes added later are operational failures.
        ErrorCode::Config
        | ErrorCode::SearchExecution
        | ErrorCode::SearchBudgetExceeded
        | ErrorCode::SearchCancelled
        | ErrorCode::AsyncJoin
        | ErrorCode::UnsupportedLanguage
        | ErrorCode::Internal
        | _ => ExitCode::from(1),
    }
}

/// Whether any cause in the chain is a broken pipe from a write.
///
/// `rdump` starts no child processes and writes non-stdout output to files, so a
/// broken pipe can only mean the reader of stdout (or of a FIFO given to
/// `--output`) went away.
fn is_broken_pipe(err: &anyhow::Error) -> bool {
    let is_pipe = |cause: &(dyn std::error::Error + 'static)| {
        let io_kind = cause.downcast_ref::<io::Error>().map(io::Error::kind);
        let json_kind = cause
            .downcast_ref::<serde_json::Error>()
            .and_then(serde_json::Error::io_error_kind);
        io_kind == Some(ErrorKind::BrokenPipe) || json_kind == Some(ErrorKind::BrokenPipe)
    };
    err.chain().any(|cause| {
        // A classified error displays its wrapped error but does not repeat it as a
        // cause, so look at the wrapped error itself too.
        is_pipe(cause)
            || cause
                .downcast_ref::<rdump::request::ClassifiedError>()
                .and_then(rdump::request::ClassifiedError::inner)
                .is_some_and(|inner| is_pipe(inner.as_ref()))
    })
}
