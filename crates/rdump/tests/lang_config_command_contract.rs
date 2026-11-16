//! Contract tests for `rdump lang` (list, describe, inventory, matrix) and
//! `rdump config` (validate, doctor) outputs and errors.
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

/// A project with one preset, two Rust files, and an extensionless file.
fn project() -> TempDir {
    let dir = tempdir().expect("create temp dir");
    fs::write(
        dir.path().join(".rdump.toml"),
        "[presets]\nrust = \"ext:rs\"\n",
    )
    .expect("write config");
    fs::write(dir.path().join("a.rs"), "fn a() {}\n").expect("write a.rs");
    fs::write(dir.path().join("b.rs"), "fn b() {}\n").expect("write b.rs");
    fs::write(dir.path().join("Makefile"), "all:\n").expect("write Makefile");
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
fn lang_list_prints_a_header_and_one_row_per_profile() {
    let dir = project();
    let _assert = rdump_in(dir.path(), &["lang", "list"])
        .success()
        .stdout(predicate::str::starts_with("ID "))
        .stdout(predicate::str::contains("EXTENSIONS\n"))
        .stdout(predicate::str::contains("\nrs             Rust "));
}

#[test]
fn lang_describe_lists_predicate_sections_and_aliases() {
    let dir = project();
    let _assert = rdump_in(dir.path(), &["lang", "describe", "rust"])
        .success()
        .stdout(predicate::str::contains("Id: rs\n"))
        .stdout(predicate::str::contains("Support tier: "))
        .stdout(predicate::str::contains(
            "\nMETADATA\n  ext, name, path, in, size, modified, changed\n",
        ))
        .stdout(predicate::str::contains("\nCONTENT\n  contains, matches\n"))
        .stdout(predicate::str::contains("\nSEMANTIC\n"))
        .stdout(predicate::str::contains("\nALIASES\n"));
}

#[test]
fn lang_describe_rejects_an_unknown_language() {
    let dir = project();
    let _assert = rdump_in(dir.path(), &["lang", "describe", "klingon"])
        .failure()
        .stderr(predicate::str::contains("language 'klingon' not supported"));
}

#[test]
fn lang_inventory_counts_files_by_extension_in_text_and_json() {
    let dir = project();
    let _text = rdump_in(dir.path(), &["lang", "inventory"])
        .success()
        .stdout(predicate::str::starts_with("EXT "))
        .stdout(predicate::str::is_match(r"\nrs\s+2\s+rs\n").expect("valid regex"))
        .stdout(predicate::str::contains("<none>"));

    let assert = rdump_in(dir.path(), &["lang", "inventory", "--json"]).success();
    let json = stdout_json(&assert);
    let rust_files = json.as_array().and_then(|entries| {
        entries
            .iter()
            .find(|entry| entry.get("extension").and_then(JsonValue::as_str) == Some("rs"))
            .and_then(|entry| entry.get("files"))
            .and_then(JsonValue::as_u64)
    });
    assert_eq!(
        rust_files,
        Some(2),
        "inventory --json counts rs files: {json}"
    );
}

#[test]
fn lang_matrix_text_summarizes_each_language() {
    let dir = project();
    let _assert = rdump_in(dir.path(), &["lang", "matrix"])
        .success()
        .stdout(predicate::str::starts_with("Capture convention: "))
        .stdout(
            predicate::str::is_match(r"\n- \S.* \[\w+\] metadata=\d+ content=\d+ semantic=\d+")
                .expect("valid regex"),
        );
}

#[test]
fn config_validate_reports_presets_in_text_and_json() {
    let dir = project();
    let _text = rdump_in(dir.path(), &["config", "validate"])
        .success()
        .stdout(predicate::str::starts_with("Valid\nschema_version="))
        .stdout(predicate::str::contains("preset_count="));

    let assert = rdump_in(dir.path(), &["config", "validate", "--json"]).success();
    let json = stdout_json(&assert);
    assert_eq!(
        json.get("valid").and_then(JsonValue::as_bool),
        Some(true),
        "validate --json marks the config valid: {json}"
    );
    assert!(
        json.get("preset_count")
            .and_then(JsonValue::as_u64)
            .is_some_and(|count| count >= 1),
        "the local preset is counted: {json}"
    );
}

#[test]
fn config_validate_rejects_malformed_toml() {
    let dir = project();
    fs::write(dir.path().join(".rdump.toml"), "[presets\n").expect("write bad config");
    let _assert = rdump_in(dir.path(), &["config", "validate"]).failure();
}

#[test]
fn config_doctor_json_reports_policy_and_limits() {
    let dir = project();
    let assert = rdump_in(dir.path(), &["config", "doctor", "--json"]).success();
    let json = stdout_json(&assert);
    for field in [
        "config_path",
        "temp_dir",
        "execution_policy",
        "default_limits",
    ] {
        assert!(
            json.get(field).is_some(),
            "doctor --json has {field}: {json}"
        );
    }
}
