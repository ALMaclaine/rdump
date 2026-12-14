//! CLI integration tests for Rust macro predicates.

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
use predicates::prelude::*;
mod common;
use common::setup_test_project;

#[test]
fn test_macro_def_predicate() {
    let dir = setup_test_project();
    let _assert = isolated::rdump()
        .current_dir(dir.path())
        .arg("search")
        .arg("macro:my_macro")
        .assert()
        .success()
        .stdout(predicate::str::contains("src/macros.rs"))
        .stdout(predicate::str::contains("macro_rules! my_macro"));
}

#[test]
fn test_macro_call_predicate() {
    let dir = setup_test_project();
    let _assert = isolated::rdump()
        .current_dir(dir.path())
        .arg("search")
        .arg("call:my_macro")
        .assert()
        .success()
        .stdout(predicate::str::contains("src/main.rs"))
        .stdout(predicate::str::contains("my_macro!"));
}
