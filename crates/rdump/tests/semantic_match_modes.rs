//! Contract tests for `--semantic-match-mode regex|wildcard` (Rust-OE INPUT-1, CLI-2):
//! values match captured names, and an invalid pattern is a query error (exit 2)
//! reported before any file is evaluated, instead of silently matching nothing.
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

fn fixture() -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("lib.rs"),
        "fn alpha() {}\nfn beta() {}\nfn gamma_delta() {}\n",
    )
    .unwrap();
    dir
}

fn search(dir: &Path, mode: &str, query: &str) -> assert_cmd::assert::Assert {
    rdump_in(
        dir,
        &[
            "search",
            "--semantic-match-mode",
            mode,
            "--format",
            "paths",
            query,
        ],
    )
}

#[test]
fn regex_mode_matches_captured_names() {
    let dir = fixture();
    let _hit = search(dir.path(), "regex", "ext:rs & func:\"^al\"")
        .success()
        .stdout(predicate::str::contains("lib.rs"));
    let _anchored = search(dir.path(), "regex", "ext:rs & func:\"^gamma_[a-z]+$\"")
        .success()
        .stdout(predicate::str::contains("lib.rs"));
    let _miss = search(dir.path(), "regex", "ext:rs & func:\"^zz\"")
        .success()
        .stdout(predicate::str::contains("lib.rs").not());
}

#[test]
fn invalid_semantic_regex_is_a_query_error() {
    let dir = fixture();
    let _assert = search(dir.path(), "regex", "ext:rs & func:\"(\"")
        .code(2)
        .stderr(predicate::str::contains("Invalid semantic regex"));
}

#[test]
fn oversized_semantic_regex_is_a_query_error() {
    let dir = fixture();
    // Compiles to far more than the 10 MiB program limit.
    let _assert = search(
        dir.path(),
        "regex",
        "ext:rs & func:\"(?:[a-z]{1000}){1000}\"",
    )
    .code(2)
    .stderr(predicate::str::contains("Invalid semantic regex"));
}

#[test]
fn wildcard_mode_supports_star_and_question_mark() {
    let dir = fixture();
    let _star = search(dir.path(), "wildcard", "ext:rs & func:\"al*\"")
        .success()
        .stdout(predicate::str::contains("lib.rs"));
    let _question = search(dir.path(), "wildcard", "ext:rs & func:\"b?ta\"")
        .success()
        .stdout(predicate::str::contains("lib.rs"));
    let _whole_name = search(dir.path(), "wildcard", "ext:rs & func:\"alp\"")
        .success()
        .stdout(predicate::str::contains("lib.rs").not());
    let _miss = search(dir.path(), "wildcard", "ext:rs & func:\"zz*\"")
        .success()
        .stdout(predicate::str::contains("lib.rs").not());
}

#[test]
fn regex_metacharacters_are_literal_in_wildcard_mode() {
    let dir = fixture();
    // `.+` is literal text in wildcard mode, so it must not match `alpha`.
    let _assert = search(dir.path(), "wildcard", "ext:rs & func:\"a.+\"")
        .success()
        .stdout(predicate::str::contains("lib.rs").not());
}
