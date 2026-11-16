//! Streaming search example for rdump library
//!
//! Demonstrates memory-efficient patterns for processing large codebases
//! using the `search_iter` API.
//! Run with: `cargo run --example streaming_search`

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
use rdump_contracts as _;
use regex as _;
use roxmltree as _;
use serde as _;
use serde_json as _;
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

use anyhow::Result;
use rayon::prelude::*;
use rdump::{SearchOptions, SearchResult, search_iter};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Instant;

fn main() -> Result<()> {
    let mut out = io::stdout();
    writeln!(out, "rdump Streaming API Examples\n")?;

    example_basic_streaming()?;
    example_early_termination()?;
    example_skip_errors()?;
    example_progress_reporting()?;
    example_parallel_processing()?;
    example_memory_efficient_aggregation()?;
    example_additional_patterns()?;

    writeln!(out, "\nAll streaming examples completed!")?;
    Ok(())
}

fn example_basic_streaming() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 1: Basic Streaming")?;
    let iter = search_iter("ext:rs", default_options())?;

    let total = iter.remaining();
    writeln!(out, "Processing {} files lazily...", total)?;
    let mut seen = 0;
    for result in iter {
        let r = result?;
        seen += 1;
        if seen <= 3 {
            writeln!(out, "  - {} ({} bytes)", r.path.display(), r.content.len())?;
        }
    }
    if seen > 3 {
        writeln!(out, "  ...and {} more", seen - 3)?;
    }
    writeln!(out)?;
    Ok(())
}

fn example_early_termination() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 2: Early Termination (.take())")?;
    let iter = search_iter("ext:rs", default_options())?;
    let total = iter.remaining();
    let first_two: Vec<SearchResult> = iter.take(2).filter_map(Result::ok).collect();

    for r in &first_two {
        writeln!(out, "  - {}", r.path.display())?;
    }
    writeln!(
        out,
        "Processed {} of {} results (rest never read from disk)\n",
        first_two.len(),
        total
    )?;
    Ok(())
}

fn example_skip_errors() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 3: Error Handling (skip/collect)")?;
    let iter = search_iter("ext:rs", default_options())?;

    let mut successes = Vec::new();
    let mut errors = Vec::new();
    for res in iter {
        match res {
            Ok(r) => successes.push(r),
            Err(e) => errors.push(e.to_string()),
        }
    }

    writeln!(out, "Successes: {}", successes.len())?;
    if !errors.is_empty() {
        writeln!(out, "Errors:")?;
        for e in &errors {
            writeln!(out, "  - {e}")?;
        }
    } else {
        writeln!(out, "No errors encountered (still demonstrates pattern).")?;
    }
    writeln!(out)?;
    Ok(())
}

fn example_progress_reporting() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 4: Progress Reporting")?;
    let iter = search_iter("ext:rs", default_options())?;
    let total = iter.remaining().max(1); // avoid divide-by-zero

    let mut processed = 0usize;
    let start = Instant::now();
    for res in iter {
        if res.is_ok() {
            processed += 1;
            if processed.is_multiple_of(2) || processed == total {
                let pct = processed * 100 / total;
                writeln!(out, "  processed {processed}/{total} ({pct}%)")?;
            }
        }
    }
    writeln!(out, "Completed in {:.2?}\n", start.elapsed())?;
    Ok(())
}

fn example_parallel_processing() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 5: Parallel Processing (rayon)")?;
    let iter = search_iter("ext:rs", default_options())?;
    let results: Vec<_> = iter.filter_map(Result::ok).collect();

    let total_matches: usize = results.par_iter().map(|r| r.match_count()).sum();
    writeln!(
        out,
        "Processed {} files in parallel; total matches: {}",
        results.len(),
        total_matches
    )?;
    writeln!(out)?;
    Ok(())
}

fn example_memory_efficient_aggregation() -> Result<()> {
    let mut out = io::stdout();
    heading("Example 6: Memory-Efficient Aggregation")?;
    let iter = search_iter("ext:rs", default_options())?;

    let mut file_count = 0usize;
    let mut byte_total = 0usize;
    for res in iter {
        let r = res?;
        file_count += 1;
        byte_total += r.content.len();
    }

    writeln!(out, "Files: {}", file_count)?;
    writeln!(out, "Total bytes (approx): {}", byte_total)?;
    writeln!(out)?;
    Ok(())
}

fn example_additional_patterns() -> Result<()> {
    let mut out = io::stdout();
    heading("Additional Patterns")?;
    let iter = search_iter("ext:rs", default_options())?;

    // Find first file with more than one match
    let first_multi = iter.filter_map(Result::ok).find(|r| r.match_count() > 1);
    if let Some(r) = first_multi {
        writeln!(
            out,
            "First with >1 match: {} ({} matches)",
            r.path.display(),
            r.match_count()
        )?;
    } else {
        writeln!(out, "No file with multiple matches found.")?;
    }

    // Batch processing (windowed)
    let batch_iter = search_iter("ext:rs", default_options())?;
    let mut batch = Vec::with_capacity(2);
    for r in batch_iter.flatten() {
        batch.push(r);
        if batch.len() == 2 {
            writeln!(out, "Batch of 2:")?;
            for item in &batch {
                writeln!(out, "  {}", item.path.display())?;
            }
            batch.clear();
        }
    }
    if !batch.is_empty() {
        writeln!(out, "Final partial batch of {} items", batch.len())?;
    }

    // Two-phase processing: collect light metadata, defer content-heavy work
    let phase_iter = search_iter("ext:rs", default_options())?;
    let light: Vec<PathBuf> = phase_iter
        .filter_map(Result::ok)
        .map(|r| r.path.clone())
        .collect();
    writeln!(out, "\nCollected {} paths for phase two.\n", light.len())?;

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

fn heading(title: &str) -> Result<()> {
    let mut out = io::stdout();
    writeln!(out, "{title}")?;
    writeln!(out, "{}", "-".repeat(title.len()))?;
    Ok(())
}
