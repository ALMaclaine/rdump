//! Generates the machine-readable references committed under `docs/generated/`.
//!
//! Run with `cargo run -p rdump --example generate_docs -- <kind>`; the output goes
//! to stdout and `scripts/regenerate-generated-docs.sh` publishes it through a
//! `.partial` file (Rust-OE CLI-4). Write failures are returned, never ignored.

// Dependencies of this package used only by its other targets
// (`unused_crate_dependencies` is forbidden workspace-wide).
use assert_cmd as _;
#[cfg(feature = "tokenizer")]
use bpe_openai as _;
use chrono as _;
#[cfg(feature = "cli")]
use clap as _;
use dirs as _;
use dunce as _;
use filetime as _;
use futures as _;
use glob as _;
use globset as _;
use ignore as _;
use pest as _;
use pest_derive as _;
use predicates as _;
use rayon as _;
use rdump_contracts as _;
use regex as _;
use roxmltree as _;
use serde as _;
use syntect as _;
use tempfile as _;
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

use anyhow::{Result, bail};
use std::io::{self, Write};

fn main() -> Result<()> {
    let Some(kind) = std::env::args().nth(1) else {
        bail!(
            "usage: cargo run --example generate_docs -- <predicate-catalog|language-matrix|language-profiles|support-matrix>"
        );
    };

    let mut out = io::stdout().lock();
    match kind.as_str() {
        "predicate-catalog" => {
            let catalog = serde_json::to_string_pretty(&rdump::request::predicate_catalog())?;
            writeln!(out, "{catalog}")?;
        },
        "language-matrix" => {
            let matrix =
                serde_json::to_string_pretty(&rdump::request::language_capability_matrix())?;
            writeln!(out, "{matrix}")?;
        },
        "language-profiles" => {
            let reference =
                rdump::predicates::code_aware::profiles::render_language_profile_reference();
            write!(out, "{reference}")?;
        },
        "support-matrix" => {
            let matrix = rdump::support_matrix::render_support_matrix_markdown();
            write!(out, "{matrix}")?;
        },
        other => bail!("unknown doc kind `{other}`"),
    }
    out.flush()?;

    Ok(())
}
