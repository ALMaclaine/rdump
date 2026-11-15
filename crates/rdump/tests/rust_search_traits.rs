//! CLI integration tests for Rust trait predicates.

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
fn test_trait_predicate() {
    let dir = setup_test_project();
    let _assert = isolated::rdump()
        .current_dir(dir.path())
        .arg("search")
        .arg("trait:Summary")
        .assert()
        .success()
        .stdout(predicate::str::contains("src/traits.rs"))
        .stdout(predicate::str::contains("pub trait Summary"));
}

#[test]
fn test_impl_predicate() {
    let dir = setup_test_project();
    let _assert = isolated::rdump()
        .current_dir(dir.path())
        .arg("search")
        .arg("impl:NewsArticle")
        .assert()
        .success()
        .stdout(predicate::str::contains("src/traits.rs"))
        .stdout(predicate::str::contains("impl Summary for NewsArticle"));
}
