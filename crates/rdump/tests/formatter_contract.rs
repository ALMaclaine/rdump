//! Contract tests for output formats otherwise unexercised: the CLI `diagnostics`
//! format and the library `formatter::print_output` hunks renderer.
#![cfg(test)]

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

use predicates::prelude::*;
use rdump::{Format, TimeFormat};
use std::fs;
use tempfile::tempdir;
use tree_sitter::{Point, Range};

#[test]
fn diagnostics_format_reports_per_file_match_and_content_state() {
    let dir = tempdir().expect("create temp dir");
    fs::write(dir.path().join("a.rs"), "fn main() {}\n").expect("write a.rs");
    fs::write(dir.path().join("b.rs"), "fn main() {}\n").expect("write b.rs");

    let mut cmd = isolated::rdump();
    let _assert = cmd
        .current_dir(dir.path())
        .args(["search", "--format", "diagnostics", "contains:main"])
        .assert()
        .success()
        .stdout(predicate::str::contains("File: ./a.rs\n---\n"))
        .stdout(predicate::str::contains("\n---\n\nFile: ./b.rs"))
        .stdout(predicate::str::contains(
            "matches=1\twhole_file_match=false\tcontent_state=loaded\ndiagnostics=0\n",
        ));

    // The CLI maps --no-headers to the cat format, so the headerless diagnostics view
    // is reachable only through the library renderer.
    let options = rdump::SearchOptions {
        root: dir.path().to_path_buf(),
        ..Default::default()
    };
    let report = rdump::search_with_stats("contains:main", options).expect("search");
    let mut output = Vec::new();
    rdump::formatter::print_report_output(
        &mut output,
        &report,
        &Format::Diagnostics,
        false,
        true,
        false,
        0,
        false,
        TimeFormat::Local,
    )
    .expect("render diagnostics");
    let rendered = String::from_utf8(output).expect("utf-8 output");
    assert!(!rendered.contains("File:"), "no headers: {rendered:?}");
    assert_eq!(
        rendered.matches("diagnostics=0\n").count(),
        2,
        "one diagnostics line per file: {rendered:?}"
    );
}

fn line_range(row: usize, line: &str, start_byte: usize) -> Range {
    Range {
        start_byte,
        end_byte: start_byte + line.len(),
        start_point: Point { row, column: 0 },
        end_point: Point {
            row,
            column: line.len(),
        },
    }
}

/// A matched file and its hunk ranges, as accepted by `print_output`.
type MatchedFile = (std::path::PathBuf, Vec<Range>);

fn render_hunks(files: &[MatchedFile], context_lines: usize) -> String {
    let mut output = Vec::new();
    rdump::formatter::print_output(
        &mut output,
        files,
        &Format::Hunks,
        false,
        false,
        false,
        context_lines,
        TimeFormat::Local,
    )
    .expect("render hunks");
    String::from_utf8(output).expect("utf-8 output")
}

#[test]
fn library_hunks_renderer_prints_context_and_separators() {
    let dir = tempdir().expect("create temp dir");
    let path = dir.path().join("notes.txt");
    let lines = [
        "one\n",
        "two hit\n",
        "three\n",
        "four\n",
        "five\n",
        "six hit\n",
    ];
    fs::write(&path, lines.concat()).expect("write notes");

    let first = line_range(1, "two hit", 4);
    let second = line_range(5, "six hit", 28);
    let rendered = render_hunks(&[(path.clone(), vec![first, second])], 0);

    assert!(
        rendered.starts_with(&format!("File: {}\n---\n", path.display())),
        "header precedes hunks: {rendered:?}"
    );
    assert!(
        rendered.contains("two hit\n...\nsix hit\n"),
        "disjoint hunks are separated by '...': {rendered:?}"
    );
    assert!(
        !rendered.contains("one"),
        "no context lines requested: {rendered:?}"
    );

    let with_context = render_hunks(&[(path, vec![first])], 1);
    assert!(
        with_context.contains("one\ntwo hit\nthree\n"),
        "context_lines adds surrounding lines: {with_context:?}"
    );
}

#[test]
fn library_hunks_renderer_prints_whole_file_without_hunks() {
    let dir = tempdir().expect("create temp dir");
    let first = dir.path().join("a.txt");
    let second = dir.path().join("b.txt");
    fs::write(&first, "alpha\n").expect("write a");
    fs::write(&second, "beta\n").expect("write b");

    let rendered = render_hunks(&[(first, Vec::new()), (second.clone(), Vec::new())], 0);
    assert!(
        rendered.contains("alpha\n"),
        "whole file printed: {rendered:?}"
    );
    assert!(
        rendered.contains(&format!("\n---\n\nFile: {}\n---\nbeta\n", second.display())),
        "files are separated by a '---' block: {rendered:?}"
    );
}
