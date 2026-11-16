//! Async search examples for rdump.
//!
//! Run with: `cargo run --features async --example async_search`

#![cfg(feature = "async")]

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
use serde_json as _;
use syntect as _;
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

use anyhow::Result;
use futures::{StreamExt, TryStreamExt};
use rdump::{SearchOptions, SearchResult, search_async};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Instant;
use tokio::time::{Duration, sleep};

#[tokio::main]
async fn main() -> Result<()> {
    let mut out = io::stdout();
    writeln!(out, "rdump Async API Examples\n")?;

    example_basic_async().await?;
    example_early_termination().await?;
    example_concurrent_streams().await?;
    example_with_other_async().await?;
    example_error_handling().await?;

    writeln!(out, "\nAll async examples completed!")?;
    Ok(())
}

/// Example 1: Basic async streaming
async fn example_basic_async() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 1: Basic Async Streaming")?;

    let mut stream = search_async("ext:rs", default_options()).await?;
    let mut count = 0;
    while let Some(res) = stream.next().await {
        let r = res?;
        count += 1;
        if count <= 3 {
            writeln!(out, "  - {} ({} bytes)", r.path.display(), r.content.len())?;
        }
    }
    if count > 3 {
        writeln!(out, "  ... and {} more", count - 3)?;
    }
    writeln!(out)?;
    Ok(())
}

/// Example 2: Early termination with .take()
async fn example_early_termination() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 2: Early Termination")?;

    let start = Instant::now();
    let stream = search_async("ext:rs", default_options()).await?;
    let first_two: Vec<SearchResult> = stream.take(2).try_collect().await?;

    writeln!(
        out,
        "Took {} results in {:?}",
        first_two.len(),
        start.elapsed()
    )?;
    for r in &first_two {
        writeln!(out, "  - {}", r.path.display())?;
    }
    writeln!(out)?;
    Ok(())
}

/// Example 3: Concurrent stream processing
async fn example_concurrent_streams() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 3: Concurrent Streams")?;

    let opts = default_options();
    let (rust, funcs) = tokio::try_join!(
        collect_paths("ext:rs", opts.clone()),
        collect_paths("func:main", opts.clone())
    )?;

    writeln!(out, "Rust files: {}", rust.len())?;
    writeln!(out, "Files with main(): {}", funcs.len())?;
    writeln!(out)?;
    Ok(())
}

/// Example 4: Integrate with other async work (simulate I/O + delay)
async fn example_with_other_async() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 4: With Other Async Work")?;

    let mut stream = search_async("ext:rs", default_options()).await?;
    let out_dir = tempfile::tempdir()?;

    while let Some(res) = stream.next().await {
        let r = res?;
        let out_file = out_dir.path().join(
            r.path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
        );
        tokio::fs::write(&out_file, &r.content).await?;
        // Simulate additional async work
        sleep(Duration::from_millis(5)).await;
    }

    writeln!(out, "Wrote copies to {}", out_dir.path().display())?;
    writeln!(out)?;
    Ok(())
}

/// Example 5: Error handling in async context
async fn example_error_handling() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 5: Error Handling")?;

    match search_async("invalid((query", default_options()).await {
        Ok(mut stream) => {
            if let Some(err) = stream.next().await {
                writeln!(io::stderr(), "Unexpected: {err:?}")?;
            }
        },
        Err(e) => {
            writeln!(out, "Caught query error early: {e}")?;
        },
    }

    writeln!(out)?;
    Ok(())
}

fn heading(title: &str) -> Result<()> {
    let mut out = io::stdout();
    writeln!(out, "{title}")?;
    writeln!(out, "{}", "-".repeat(title.len()))?;
    Ok(())
}

fn default_options() -> SearchOptions {
    SearchOptions {
        root: fixture_root(),
        ..Default::default()
    }
}

fn fixture_root() -> PathBuf {
    PathBuf::from("tests/fixtures/rust_project")
}

async fn collect_paths(query: &str, options: SearchOptions) -> Result<Vec<PathBuf>> {
    let mut stream = search_async(query, options).await?;
    let mut paths = Vec::new();
    while let Some(item) = stream.next().await {
        let r = item?;
        paths.push(r.path);
    }
    Ok(paths)
}
