//! Basic rdump library usage example
//!
//! Demonstrates common patterns for using the rdump library API.
//! Run with: `cargo run --example basic_search`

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
use rdump::{Match, SearchOptions, SearchResult, SqlDialect, search_iter};
use std::io::{self, Write};
use std::path::PathBuf;

fn main() -> Result<()> {
    let mut out = io::stdout();
    writeln!(out, "rdump Library API Examples\n")?;

    example_extension_search()?;
    example_function_search()?;
    example_compound_query()?;
    example_custom_options()?;
    example_working_with_results()?;
    example_utility_patterns()?;

    writeln!(out, "\nAll examples completed successfully!")?;
    Ok(())
}

/// Example 1: Search by file extension
fn example_extension_search() -> Result<()> {
    print_heading("Example 1: Extension Search")?;

    let results = run_query(
        "ext:rs",
        SearchOptions {
            root: fixture_root(),
            ..Default::default()
        },
    )?;
    report_results(&results, 5)?;

    Ok(())
}

/// Example 2: Search for functions by name
fn example_function_search() -> Result<()> {
    let mut out = io::stdout();
    print_heading("Example 2: Function Search (func:main)")?;

    let results = run_query(
        "func:main",
        SearchOptions {
            root: fixture_root(),
            ..Default::default()
        },
    )?;
    if results.is_empty() {
        writeln!(out, "No files with a main function.\n")?;
        return Ok(());
    }

    for result in &results {
        if result.is_whole_file_match() {
            writeln!(out, "{} (whole file match)", result.path.display())?;
        } else {
            for m in &result.matches {
                writeln!(
                    out,
                    "{}:{} - {}",
                    result.path.display(),
                    m.start_line,
                    m.first_line()
                )?;
            }
        }
    }
    writeln!(out)?;
    Ok(())
}

/// Example 3: Compound queries with AND/OR
fn example_compound_query() -> Result<()> {
    let mut out = io::stdout();
    print_heading("Example 3: Compound Query")?;

    let query = "ext:rs & (func:test | func:main)";
    let results = run_query(
        query,
        SearchOptions {
            root: fixture_root(),
            ..Default::default()
        },
    )?;

    writeln!(out, "Query: {query}")?;
    report_results(&results, 5)?;
    Ok(())
}

/// Example 4: Custom search options
fn example_custom_options() -> Result<()> {
    print_heading("Example 4: Custom Options")?;

    let options = SearchOptions {
        root: fixture_root(),                    // search the sample project
        presets: vec![],                         // no presets required
        no_ignore: true,                         // include gitignored files if any
        hidden: true,                            // include hidden files
        max_depth: Some(4),                      // limit traversal depth
        sql_dialect: Some(SqlDialect::Postgres), // demonstrate dialect override
        ..Default::default()
    };

    let results = run_query("ext:rs | ext:sql", options)?;
    report_results(&results, 5)?;
    Ok(())
}

/// Example 5: Working with SearchResult and Match
fn example_working_with_results() -> Result<()> {
    let mut out = io::stdout();
    print_heading("Example 5: Working with Results")?;

    let results = run_query(
        "func:main",
        SearchOptions {
            root: fixture_root(),
            ..Default::default()
        },
    )?;
    let Some(first) = results.first() else {
        writeln!(out, "No functions found.\n")?;
        return Ok(());
    };
    writeln!(out, "First file: {}", first.path.display())?;
    writeln!(out, "  Whole file match? {}", first.is_whole_file_match())?;
    writeln!(out, "  Matches: {}", first.match_count())?;
    writeln!(out, "  Matched lines: {:?}\n", first.matched_lines())?;

    if let Some(m) = first.matches.first() {
        describe_match(m)?;
    }

    Ok(())
}

/// Utility examples: counting, collecting, filtering
fn example_utility_patterns() -> Result<()> {
    let mut out = io::stdout();
    print_heading("Utility Patterns")?;

    let results = run_query(
        "func:main",
        SearchOptions {
            root: fixture_root(),
            ..Default::default()
        },
    )?;

    // Count functions per file
    for result in &results {
        writeln!(
            out,
            "{} => {} functions",
            result.path.display(),
            result.match_count()
        )?;
    }

    // Collect function signatures (first line of each match)
    let signatures: Vec<String> = results
        .iter()
        .flat_map(|r| r.matches.iter())
        .map(|m| m.first_line().to_string())
        .collect();
    writeln!(out, "\nCollected {} function signatures", signatures.len())?;

    // Filter results programmatically (only files with more than one match)
    let multi_match: Vec<&SearchResult> = results.iter().filter(|r| r.match_count() > 1).collect();
    writeln!(out, "Files with multiple matches: {}", multi_match.len())?;

    // Show streaming pattern with early termination
    let iter = search_iter(
        "ext:rs",
        SearchOptions {
            root: fixture_root(),
            ..Default::default()
        },
    )?;
    let first_two: Vec<_> = iter.take(2).filter_map(Result::ok).collect();
    writeln!(
        out,
        "Streaming preview (first {} results):",
        first_two.len()
    )?;
    for r in first_two {
        writeln!(out, "  - {}", r.path.display())?;
    }

    writeln!(out)?;
    Ok(())
}

fn report_results(results: &[SearchResult], sample: usize) -> Result<()> {
    let mut out = io::stdout();
    writeln!(out, "Found {} results", results.len())?;
    for result in results.iter().take(sample) {
        writeln!(
            out,
            "  - {} ({} matches)",
            result.path.display(),
            result.match_count()
        )?;
    }
    if results.len() > sample {
        writeln!(out, "  ... and {} more", results.len() - sample)?;
    }
    writeln!(out)?;
    Ok(())
}

fn describe_match(m: &Match) -> Result<()> {
    let mut out = io::stdout();
    writeln!(out, "Example match:")?;
    writeln!(out, "  Lines: {}-{}", m.start_line, m.end_line)?;
    writeln!(out, "  Bytes: {:?}", m.byte_range)?;
    writeln!(out, "  First line: {}", m.first_line())?;
    writeln!(out)?;
    Ok(())
}

fn print_heading(title: &str) -> Result<()> {
    let mut out = io::stdout();
    writeln!(out, "{}", title)?;
    writeln!(out, "{}", "-".repeat(title.len()))?;
    Ok(())
}

fn run_query(query: &str, options: SearchOptions) -> Result<Vec<SearchResult>> {
    // Use the iterator form so we can gracefully skip per-file errors (e.g., binary files).
    let iter = search_iter(query, options)?;
    Ok(iter.filter_map(Result::ok).collect())
}

fn fixture_root() -> PathBuf {
    PathBuf::from("tests/fixtures/rust_project")
}
