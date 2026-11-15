//! CLI integration tests for `query` and `config` subcommands (explain, reference, doctor).

#[path = "support/linked_deps.rs"]
mod linked_deps;

use predicates::prelude::*;
use serde_json::Value as JsonValue;
use std::fs;
use tempfile::tempdir;

#[test]
fn query_explain_outputs_effective_query() {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .args(["query", "explain", "ext:rs & func:main"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Effective query: ext:rs & func:main",
        ))
        .stdout(predicate::str::contains("Estimated cost:"));
}

#[test]
fn config_path_and_show_work() {
    let dir = tempdir().expect("create temp dir");
    fs::write(
        dir.path().join(".rdump.toml"),
        "[presets]\nrust = \"ext:rs\"\n",
    )
    .expect("write fixture file");

    let mut path_cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    // The global file is per-user, never `<cwd>/.rdump/config.toml`.
    let _cmd = path_cmd.current_dir(dir.path()).args(["config", "path"]);
    let _assert = path_cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("rdump/config.toml"))
        .stdout(predicate::str::contains(".rdump/config.toml").not());

    let mut show_cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd_2 = show_cmd.current_dir(dir.path()).args(["config", "show"]);
    let _assert_2 = show_cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("[presets]"))
        .stdout(predicate::str::contains("rust = \"ext:rs\""));
}

#[test]
fn query_reference_json_lists_aliases_and_deprecations() {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let output = cmd
        .args(["query", "reference", "--json"])
        .output()
        .expect("run rdump");
    assert!(
        output.status.success(),
        "rdump failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: JsonValue = serde_json::from_slice(&output.stdout).expect("stdout is valid JSON");
    let predicates = json
        .get("predicates")
        .and_then(|value| value.as_array())
        .expect("predicate catalog should contain predicates");
    let contains = predicates
        .iter()
        .find(|entry| entry.get("name").and_then(|value| value.as_str()) == Some("contains"))
        .expect("contains predicate should be present");
    assert_eq!(
        contains
            .get("aliases")
            .and_then(|value| value.as_array())
            .map(|values| values
                .iter()
                .filter_map(|value| value.as_str())
                .collect::<Vec<_>>()),
        Some(vec!["c"])
    );
    assert_eq!(
        contains
            .get("deprecated_aliases")
            .and_then(|value| value.as_array())
            .map(|values| values
                .iter()
                .filter_map(|value| value.as_str())
                .collect::<Vec<_>>()),
        Some(vec!["content"])
    );
}

#[test]
fn query_why_no_results_reports_engine_hints() {
    let dir = tempdir().expect("create temp dir");
    fs::write(dir.path().join("main.rs"), "fn main() {}\n").expect("write fixture file");

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(dir.path())
        .args(["query", "why-no-results", "ext:py & func:main"])
        .assert()
        .success()
        .stdout(predicate::str::contains("No results."))
        .stdout(predicate::str::contains("Engine stats:"))
        .stdout(predicate::str::contains("Hint:"));
}

#[test]
fn query_why_no_results_reports_invalid_query_instead_of_bailing() {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .args(["query", "why-no-results", "ext:rs func:main"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Invalid query."))
        .stdout(predicate::str::contains("explicit '&' or '|' operators"));
}

#[test]
fn query_why_no_results_reports_unsupported_language_hint() {
    let dir = tempdir().expect("create temp dir");
    fs::write(dir.path().join("hello.txt"), "hello world\n").expect("write fixture file");

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(dir.path())
        .args(["query", "why-no-results", "func:main"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "unsupported languages in 1 candidate file(s)",
        ));
}

#[test]
fn query_why_file_outputs_diagnostics_json() {
    let dir = tempdir().expect("create temp dir");
    fs::create_dir_all(dir.path().join("src")).expect("create fixture directory");
    fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").expect("write fixture file");

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let output = cmd
        .current_dir(dir.path())
        .args(["query", "why-file", "ext:rs & func:main", "src/main.rs"])
        .output()
        .expect("run rdump");
    assert!(
        output.status.success(),
        "rdump failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: JsonValue = serde_json::from_slice(&output.stdout).expect("stdout is valid JSON");
    assert_eq!(
        json.get("metadata_result").and_then(|value| value.as_str()),
        Some("boolean:true"),
        "metadata stage should report a boolean match"
    );
    assert!(
        json.get("full_result")
            .and_then(|value| value.as_str())
            .is_some(),
        "why-file should report the full evaluation result"
    );
}

#[test]
fn query_dialect_reports_detected_sql_profile() {
    let dir = tempdir().expect("create temp dir");
    let sql_path = dir.path().join("schema.sql");
    fs::write(
        &sql_path,
        "DELIMITER //\nCREATE PROCEDURE foo() BEGIN SELECT 1; END//\n",
    )
    .expect("write fixture file");

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .args([
            "query",
            "dialect",
            sql_path.to_str().expect("temp path is UTF-8"),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("detected_dialect=sqlmysql"));
}

#[test]
fn config_doctor_reports_runtime_defaults() {
    let dir = tempdir().expect("create temp dir");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(dir.path())
        .args(["config", "doctor"])
        .assert()
        .success()
        .stdout(predicate::str::contains("rdump doctor"))
        .stdout(predicate::str::contains("execution_policy="))
        .stdout(predicate::str::contains("default_limits="));
}

#[test]
fn lang_matrix_json_reports_support_tiers() {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let output = cmd
        .args(["lang", "matrix", "--json"])
        .output()
        .expect("run rdump");
    assert!(
        output.status.success(),
        "rdump failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: JsonValue = serde_json::from_slice(&output.stdout).expect("stdout is valid JSON");
    let languages = json
        .get("languages")
        .and_then(|value| value.as_array())
        .expect("language matrix should contain languages");
    assert!(
        languages.iter().any(|entry| {
            entry.get("id").and_then(|value| value.as_str()) == Some("rs")
                && entry.get("support_tier").and_then(|value| value.as_str()) == Some("stable")
        }),
        "Rust should be listed as a stable language"
    );
}
