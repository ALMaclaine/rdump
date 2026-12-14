//! Contract tests for `rdump query` subcommand outputs and errors (explain, effective,
//! validate, reference, why-no-results, why-file, and dialect).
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
use serde_json::Value as JsonValue;
use std::fs;
use std::path::Path;
use tempfile::{TempDir, tempdir};

/// A project with a local `rust` preset and one Rust and one Markdown file.
fn project() -> TempDir {
    let dir = tempdir().expect("create temp dir");
    fs::write(
        dir.path().join(".rdump.toml"),
        "[presets]\nrust = \"ext:rs\"\n",
    )
    .expect("write config");
    fs::write(
        dir.path().join("main.rs"),
        "fn main() { println!(\"hi\"); }\n",
    )
    .expect("write rust file");
    fs::write(dir.path().join("notes.md"), "# notes\n").expect("write markdown file");
    dir
}

fn rdump_in(dir: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
    let mut cmd = isolated::rdump();
    let _cmd = cmd.current_dir(dir).args(args);
    cmd.assert()
}

fn stdout_json(assert: &assert_cmd::assert::Assert) -> JsonValue {
    serde_json::from_slice(&assert.get_output().stdout).expect("stdout is JSON")
}

#[test]
fn explain_text_lists_predicate_families_stages_and_preset_provenance() {
    let dir = project();
    let _assert = rdump_in(
        dir.path(),
        &[
            "query",
            "explain",
            "--preset",
            "rust",
            "contains:main & func:main",
        ],
    )
    .success()
    .stdout(predicate::str::contains(
        "Original query: contains:main & func:main",
    ))
    .stdout(predicate::str::contains("Metadata predicates: ext"))
    .stdout(predicate::str::contains("Content predicates: contains"))
    .stdout(predicate::str::contains("Semantic predicates: func"))
    .stdout(predicate::str::contains("Stage "))
    .stdout(predicate::str::contains("Preset provenance:"))
    .stdout(predicate::str::contains("  - rust => ext:rs"))
    .stdout(predicate::str::contains("Predicate plan:"));
}

#[test]
fn explain_json_is_machine_readable() {
    let dir = project();
    let assert = rdump_in(dir.path(), &["query", "explain", "--json", "ext:rs"]).success();
    let json = stdout_json(&assert);
    assert_eq!(
        json.get("effective_query").and_then(JsonValue::as_str),
        Some("ext:rs"),
        "explain --json reports the effective query: {json}"
    );
}

#[test]
fn explain_rejects_an_invalid_query_with_status_2() {
    let dir = project();
    let _assert = rdump_in(dir.path(), &["query", "explain", "ext:rs & &"])
        .code(2)
        .stderr(predicate::str::contains("invalid query syntax"));
}

#[test]
fn effective_applies_presets_and_accepts_a_missing_query() {
    let dir = project();
    let _assert = rdump_in(dir.path(), &["query", "effective", "--preset", "rust"])
        .success()
        .stdout(predicate::str::contains("ext:rs"));
}

#[test]
fn validate_text_and_json_report_normalized_forms() {
    let dir = project();
    let _text = rdump_in(dir.path(), &["query", "validate", "ext:rs | ext:rs"])
        .success()
        .stdout(predicate::str::starts_with("Valid\n"))
        .stdout(predicate::str::contains("Simplified query: ext:rs"));

    let assert = rdump_in(dir.path(), &["query", "validate", "--json", "ext:rs"]).success();
    let json = stdout_json(&assert);
    assert_eq!(
        json.get("valid").and_then(JsonValue::as_bool),
        Some(true),
        "validate --json marks a valid query: {json}"
    );
    assert!(
        json.get("warnings").is_some_and(JsonValue::is_array),
        "validate --json lists lint warnings: {json}"
    );
}

#[test]
fn reference_text_lists_families_and_aliases() {
    let dir = project();
    let _assert = rdump_in(dir.path(), &["query", "reference"])
        .success()
        .stdout(predicate::str::contains("Metadata predicates: "))
        .stdout(predicate::str::contains("React predicates: "))
        .stdout(predicate::str::contains("\nAliases:\n"));
}

#[test]
fn normalize_and_ast_print_one_document() {
    let dir = project();
    let _normalize = rdump_in(dir.path(), &["query", "normalize", "ext:rs & ext:rs"])
        .success()
        .stdout("ext:rs\n");
    let assert = rdump_in(dir.path(), &["query", "ast", "ext:rs & name:main"]).success();
    let _json = stdout_json(&assert);
}

#[test]
fn why_no_results_reports_matches_when_there_are_some() {
    let dir = project();
    let _assert = rdump_in(dir.path(), &["query", "why-no-results", "ext:rs"])
        .success()
        .stdout(predicate::str::contains("Query returned 1 result(s)"));
}

#[test]
fn why_no_results_hints_at_metadata_filtering() {
    let dir = project();
    let _assert = rdump_in(
        dir.path(),
        &["query", "why-no-results", "ext:go & contains:x"],
    )
    .success()
    .stdout(predicate::str::contains("No results."))
    .stdout(predicate::str::contains("Engine stats: candidates="))
    .stdout(predicate::str::contains(
        "Hint: metadata predicates filtered everything",
    ));
}

#[test]
fn why_no_results_hints_at_missing_content_matches() {
    let dir = project();
    let _assert = rdump_in(
        dir.path(),
        &["query", "why-no-results", "ext:rs & contains:absent_token"],
    )
    .success()
    .stdout(predicate::str::contains(
        "Hint: surviving files did not produce true content or semantic matches.",
    ));
}

#[test]
fn why_no_results_hints_at_zero_candidates_for_an_empty_root() {
    let dir = project();
    let empty = tempdir().expect("create empty dir");
    let root = empty.path().to_string_lossy().into_owned();
    let _assert = rdump_in(
        dir.path(),
        &["query", "why-no-results", "--root", &root, "ext:rs"],
    )
    .success()
    .stdout(predicate::str::contains(
        "Hint: the root and ignore settings produced zero candidate files.",
    ));
}

#[test]
fn why_no_results_reports_an_invalid_query_on_stdout_with_status_0() {
    let dir = project();
    let _assert = rdump_in(
        dir.path(),
        &["query", "why-no-results", "ext:rs contains:x"],
    )
    .success()
    .stdout(predicate::str::starts_with("Invalid query.\nError: "))
    .stdout(predicate::str::contains(
        "Hint: use explicit '&' or '|' operators",
    ));
}

#[test]
fn why_file_reports_metadata_and_full_results_as_json() {
    let dir = project();
    let assert = rdump_in(
        dir.path(),
        &["query", "why-file", "ext:rs & contains:main", "main.rs"],
    )
    .success();
    let json = stdout_json(&assert);
    assert_eq!(
        json.get("metadata_result").and_then(JsonValue::as_str),
        Some("boolean:true"),
        "metadata stage matches ext:rs: {json}"
    );
    assert!(
        json.get("full_result")
            .and_then(JsonValue::as_str)
            .is_some_and(|result| result.starts_with("hunks:")),
        "the content stage produces hunks: {json}"
    );
}

#[test]
fn dialect_reports_detection_and_fails_for_a_missing_file() {
    let dir = project();
    fs::write(
        dir.path().join("schema.sql"),
        "CREATE FUNCTION f() RETURNS TABLE (x int) AS $$ SELECT 1 $$ LANGUAGE sql;\n",
    )
    .expect("write sql file");
    let _detected = rdump_in(dir.path(), &["query", "dialect", "schema.sql"])
        .success()
        .stdout(predicate::str::contains("path=schema.sql"))
        .stdout(predicate::str::contains("detected_dialect="))
        .stdout(predicate::str::contains("reason="));

    let _missing = rdump_in(dir.path(), &["query", "dialect", "absent.sql"])
        .failure()
        .stderr(predicate::str::contains("failed to read absent.sql"));
}
