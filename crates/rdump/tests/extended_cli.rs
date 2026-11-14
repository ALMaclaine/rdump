//! Additional CLI tests for grouped/negated queries and output options.
#![cfg(test)]

#[path = "support/linked_deps.rs"]
mod linked_deps;

// In rdump/tests/extended_cli.rs

use predicates::prelude::*;
use std::fs;
use std::io::Write;
use tempfile::tempdir;

/// Helper to create a directory with a few files for testing complex queries.
fn setup_query_test_dir() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();

    // A file that will match multiple criteria (44 bytes)
    fs::File::create(root.join("main.rs"))
        .unwrap()
        .write_all(b"// main file\nfn main() {\n    println!(\"hello\");\n}")
        .unwrap();

    // A file with a different name but similar content (44 bytes)
    fs::File::create(root.join("utils.rs"))
        .unwrap()
        .write_all(b"// utility file\nfn helper() {\n    println!(\"world\");\n}")
        .unwrap();

    // A file to test case-insensitivity (8 bytes)
    fs::File::create(root.join("README.md"))
        .unwrap()
        .write_all(b"# Readme")
        .unwrap();

    (dir, root)
}

#[test]
fn test_complex_query_with_grouping() {
    let (_dir, root) = setup_query_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    // Query: (contains:"main" or contains:"utility") and ext:rs
    let _cmd2 = cmd
        .arg("search")
        .arg("(contains:main | contains:utility) & ext:rs");

    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("main.rs"))
        .stdout(predicate::str::contains("utils.rs"))
        .stdout(predicate::str::contains("README.md").not());
}

#[test]
fn test_name_predicate_case_insensitivity() {
    let (_dir, root) = setup_query_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    // Query: name should match "readme.md" case-insensitively by default
    let _cmd2 = cmd.arg("search").arg("name:readme.md");

    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("README.md"));
}

#[test]
fn test_matches_predicate_with_regex() {
    let (_dir, root) = setup_query_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    // Query: matches a regex pattern for "hello" or "world"
    let _cmd2 = cmd.arg("search").arg("matches:\"(hello|world)\"");

    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("main.rs"))
        .stdout(predicate::str::contains("utils.rs"))
        .stdout(predicate::str::contains("README.md").not());
}

#[test]
fn test_size_predicate() {
    let (_dir, root) = setup_query_test_dir();

    // Test for files greater than 40 bytes
    let mut cmd_gt = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd_gt.current_dir(&root);
    let _cmd2 = cmd_gt.arg("search").arg("size:>40b").arg("--format=paths");

    let output_gt = cmd_gt.output().unwrap().stdout;
    let output_gt_str = String::from_utf8_lossy(&output_gt);
    assert_eq!(
        output_gt_str.lines().count(),
        2,
        "Expected 2 files greater than 40 bytes, found: {}",
        output_gt_str
    );

    // Test for files less than 40 bytes
    let mut cmd_lt = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd3 = cmd_lt.current_dir(&root);
    let _cmd4 = cmd_lt.arg("search").arg("size:<40b").arg("--format=paths");

    let output_lt = cmd_lt.output().unwrap().stdout;
    let output_lt_str = String::from_utf8_lossy(&output_lt);
    assert_eq!(
        output_lt_str.lines().count(),
        1,
        "Expected 1 file less than 40 bytes, found: {}",
        output_lt_str
    );
}

#[test]
fn test_complex_predicate_combination() {
    let (_dir, root) = setup_query_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    // Query: (name:main.rs or name:utils.rs) and contains:hello
    let _cmd2 = cmd
        .arg("search")
        .arg("(name:main.rs | name:utils.rs) & contains:hello");

    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("main.rs"))
        .stdout(predicate::str::contains("utils.rs").not());
}
