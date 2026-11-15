//! Integration tests for semantic predicates with wildcard values.

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

use predicates::prelude::*;
use std::path::PathBuf;

fn insane_test_bed() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../insane_test_bed"
    ))
}

#[test]
fn test_semantic_wildcard_matches_any_struct() {
    let root = insane_test_bed();
    let mut cmd = isolated::rdump();
    let _cmd = cmd
        .arg("search")
        .arg("--root")
        .arg(root)
        .arg("--format=paths")
        .arg("struct:."); // The "." is the "match any" wildcard

    // Should find code.rs (has MyStruct) but not files that only use it
    // or files without structs like calls.rs or enum.rs
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("code.rs"))
        .stdout(predicate::str::contains("complex_query.rs").not())
        .stdout(predicate::str::contains("calls.rs").not())
        .stdout(predicate::str::contains("enum.rs").not());
}

#[test]
fn test_semantic_wildcard_matches_any_function() {
    let root = insane_test_bed();
    let mut cmd = isolated::rdump();
    let _cmd = cmd
        .arg("search")
        .arg("--root")
        .arg(root)
        .arg("--format=paths")
        .arg("func:."); // Match any function

    // Should find all files with function definitions
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("calls.rs"))
        .stdout(predicate::str::contains("code.rs"))
        .stdout(predicate::str::contains("complex_query.rs"))
        .stdout(predicate::str::contains("same_file_def_call.rs"))
        .stdout(predicate::str::contains("trait.rs"))
        .stdout(predicate::str::contains("enum.rs").not()); // enums have variants, not funcs
}
