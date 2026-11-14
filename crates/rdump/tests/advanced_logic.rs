//! CLI tests combining hunk-producing semantic predicates with boolean logic against `insane_test_bed`.
#![cfg(test)]

#[path = "support/linked_deps.rs"]
mod linked_deps;

use predicates::prelude::*;
use std::path::PathBuf;

fn insane_test_bed() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("insane_test_bed")
}

#[test]
fn test_distinguishes_function_call_from_definition() {
    let root = insane_test_bed();
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd
        .arg("search")
        .arg("--root")
        .arg(root)
        .arg("--format=hunks")
        .arg("call:my_func & path:same_file_def_call.rs");

    // The output should contain the CALL line but not the DEFINITION line.
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("my_func();"))
        .stdout(predicate::str::contains("fn my_func()").not());
}

#[test]
fn test_and_combination_of_hunk_and_boolean_predicates() {
    let root = insane_test_bed();
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd
        .arg("search")
        .arg("--root")
        .arg(root)
        .arg("--format=hunks")
        .arg("struct:MyStruct & ext:rs & path:code.rs");

    // The output should be just the struct hunk, not the whole file.
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("struct MyStruct"))
        .stdout(predicate::str::contains("fn my_func").not());
}

#[test]
fn test_or_combination_with_negation() {
    let root = insane_test_bed();
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd
        .arg("search")
        .arg("--root")
        .arg(root)
        .arg("--format=paths")
        .arg("contains:foo | !contains:baz");

    // Should find logical1.rs (contains foo) and logical2.rs (does not contain baz),
    // but not logical3.rs (because it contains baz).
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("logical1.rs"))
        .stdout(predicate::str::contains("logical2.rs"))
        .stdout(predicate::str::contains("logical3.rs").not());
}

#[test]
fn test_graceful_failure_on_non_existent_root_path() {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd
        .arg("search")
        .arg(".")
        .arg("--root")
        .arg("/path/that/absolutely/does/not/exist");

    // Should fail with a clear error message.
    let _assert = cmd.assert().failure().stderr(predicate::str::contains(
        "root path '/path/that/absolutely/does/not/exist' does not exist",
    ));
}

#[test]
fn test_behavior_on_unknown_predicate() {
    let root = insane_test_bed();
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    // Search for a predicate that doesn't exist.
    let _cmd = cmd
        .arg("search")
        .arg("--root")
        .arg(root)
        .arg("nonexistent:predicate");

    // The correct behavior is to fail with a clear error message.
    let _assert = cmd
        .assert()
        .failure()
        .stderr(predicate::str::contains("Unknown predicate: 'nonexistent'"));
}

#[test]
fn test_negation_of_hunk_predicate_produces_boolean_match() {
    let root = insane_test_bed();
    // Case 1: Negating a predicate that DOES match the file.
    // The file code.rs contains `struct MyStruct`.
    // `!struct:MyStruct` should evaluate to false for this file.
    let mut cmd1 = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd1
        .arg("search")
        .arg("--root")
        .arg(&root)
        .arg("!struct:MyStruct & name:code.rs");

    let _assert = cmd1.assert().success().stdout(predicate::str::is_empty());

    // Case 2: Negating a predicate that does NOT match the file.
    // The file code.rs does NOT contain `struct NonExistent`.
    // `!struct:NonExistent` should evaluate to true for this file.
    let mut cmd2 = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd2 = cmd2
        .arg("search")
        .arg("--root")
        .arg(&root)
        .arg("!struct:NonExistent & name:code.rs");

    let _assert2 = cmd2
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "File: {}",
            root.join("code.rs").display()
        )));
}

#[test]
fn test_empty_contains_predicate_matches_all_files() {
    let root = insane_test_bed();
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd
        .arg("search")
        .arg("--root")
        .arg(root)
        .arg("--format=paths")
        .arg("contains:''"); // Empty string

    // An empty `contains` query should match every file.
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("code.rs"))
        .stdout(predicate::str::contains("logical1.rs"))
        .stdout(predicate::str::contains("trait.rs"));
}

#[test]
fn test_empty_name_predicate_fails_gracefully() {
    let root = insane_test_bed();
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.arg("search").arg("--root").arg(root).arg("name:''"); // Empty glob pattern

    // An empty glob is invalid, so this should fail with a clear error.
    let _assert = cmd
        .assert()
        .failure()
        .stderr(predicate::str::contains("Invalid glob pattern"));
}
