//! Contract tests for untrusted-input bounds reachable from the CLI: query nesting,
//! repository-supplied preset expansion, `query dialect` reads, and predicate errors.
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
use std::fs;
use std::path::Path;
use tempfile::tempdir;

fn rdump_in(dir: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
    let mut cmd = isolated::rdump();
    let _cmd = cmd.current_dir(dir).args(args);
    cmd.assert()
}

/// A `)` inside a quoted value must not hide real nesting from the depth bound; the
/// process previously aborted with a stack overflow (exit 134).
#[test]
fn quoted_parentheses_cannot_bypass_the_nesting_bound() {
    let dir = tempdir().unwrap();
    let unit = format!("{}contains:\"{}\" & ", "(".repeat(60), ")".repeat(60));
    let query = unit.repeat(40);
    let _assert = rdump_in(dir.path(), &["query", "validate", &query])
        .code(2)
        .stderr(predicate::str::contains("nest deeper"));
}

/// A small `.rdump.toml` in a searched repository previously expanded presets to
/// gigabytes on every search, even one naming no preset.
#[test]
fn repository_config_cannot_exhaust_memory_through_preset_includes() {
    let dir = tempdir().unwrap();
    let presets: String = (0..30)
        .map(|k| {
            format!(
                "[presets.p{k}]\nincludes = [\"p{n}\", \"r{n}\"]\nquery = \"ext:rs\"\n[presets.r{k}]\nincludes = [\"p{n}\"]\nquery = \"ext:rs\"\n",
                n = k + 1
            )
        })
        .collect();
    let mut body = format!("schema_version = 1\n{presets}");
    body.push_str("[presets.p30]\nquery = \"ext:rs\"\n[presets.r30]\nquery = \"ext:rs\"\n");
    fs::write(dir.path().join(".rdump.toml"), body).unwrap();
    fs::write(dir.path().join("main.rs"), "fn main() {}\n").unwrap();
    let _assert = rdump_in(dir.path(), &["search", "ext:rs"])
        .code(1)
        .stderr(predicate::str::contains("expands to more than"));
}

/// `query dialect` keeps the I/O error in the chain, so a path containing "query" is an
/// operational failure (exit 1), not an invalid query (exit 2).
#[test]
fn dialect_read_failure_is_operational_whatever_the_path_contains() {
    let dir = tempdir().unwrap();
    let _assert = rdump_in(dir.path(), &["query", "dialect", "missing_query.sql"])
        .code(1)
        .stderr(predicate::str::contains("Failed to read missing_query.sql"));
}

/// `query dialect` reads through the searched-content size bound.
#[test]
fn dialect_rejects_files_over_the_content_size_bound() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("big.sql");
    let file = fs::File::create(&path).unwrap();
    file.set_len(rdump::limits::MAX_FILE_SIZE + 1).unwrap();
    let _assert = rdump_in(dir.path(), &["query", "dialect", "big.sql"])
        .failure()
        .stderr(predicate::str::contains("exceeds the maximum size"));
}

#[test]
fn invalid_size_value_names_the_predicate_value() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "x\n").unwrap();
    let _assert = rdump_in(dir.path(), &["search", "size:abc"])
        .code(2)
        .stderr(predicate::str::contains("Invalid size value 'abc'"));
}

/// Rust-OE CLI-2: `query validate` and `query explain` exited 1 (operational failure) for
/// an invalid `size:`/`modified:` value that `search` rejects with exit 2.
#[test]
fn invalid_size_and_time_values_are_invalid_input_for_every_query_command() {
    let dir = tempdir().unwrap();
    for query in ["size:abc", "size:1e400", "modified:E", "modified:>-5d"] {
        for command in [
            &["query", "validate"][..],
            &["query", "explain"],
            &["search"],
        ] {
            let mut args = command.to_vec();
            args.push(query);
            let _assert = rdump_in(dir.path(), &args).code(2);
        }
    }
}

/// Rust-OE INPUT-7: a file over the content size bound that a content predicate could not
/// examine used to leave the search `full_success` with no diagnostic, so `contains:`
/// silently missed a match the bound had hidden.
#[test]
fn content_skipped_as_too_large_makes_a_non_matching_search_partial() {
    let dir = tempdir().unwrap();
    let limit = usize::try_from(rdump::limits::MAX_FILE_SIZE).unwrap();
    fs::write(dir.path().join("big.txt"), "needle\n".repeat(limit / 7 + 2)).unwrap();
    fs::write(dir.path().join("small.txt"), "nothing here\n").unwrap();

    let output = isolated::rdump()
        .current_dir(dir.path())
        .args(["search", "--format", "json", "contains:needle"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report.get("status").and_then(serde_json::Value::as_str),
        Some("partial_success"),
        "{report}"
    );
    let names_big_file = |diagnostic: &serde_json::Value| {
        diagnostic
            .get("path")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|path| path.ends_with("big.txt"))
            && diagnostic
                .get("message")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|message| message.contains("max file size"))
    };
    assert!(
        report
            .get("diagnostics")
            .and_then(serde_json::Value::as_array)
            .unwrap()
            .iter()
            .any(names_big_file),
        "{report}"
    );

    let library = rdump::search_with_stats(
        "contains:needle",
        rdump::SearchOptions {
            root: dir.path().to_path_buf(),
            ..rdump::SearchOptions::default()
        },
    )
    .unwrap();
    assert!(library.results.is_empty());
    assert_eq!(
        library.status(),
        rdump_contracts::SearchStatus::PartialSuccess,
        "{:?}",
        library.diagnostics
    );
}
