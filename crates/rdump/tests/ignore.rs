//! Integration tests for `.rdumpignore` / `.gitignore` handling and their precedence.

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

// In rdump/tests/ignore.rs

use predicates::prelude::*;
use std::fs;
use std::io::Write;
use std::process::{Command as StdCommand, Stdio};
use tempfile::tempdir;

#[test]
fn test_rdumpignore() {
    let dir = tempdir().expect("create temp dir");
    let root = dir.path();

    // Create a file that should be ignored
    fs::File::create(root.join("ignored.txt"))
        .expect("create fixture file")
        .write_all(b"This should be ignored.")
        .expect("write fixture file");

    // Create a file that should not be ignored
    fs::File::create(root.join("not_ignored.txt"))
        .expect("create fixture file")
        .write_all(b"This should not be ignored.")
        .expect("write fixture file");

    // Create a .rdumpignore file
    fs::File::create(root.join(".rdumpignore"))
        .expect("create fixture file")
        .write_all(b"ignored.txt")
        .expect("write fixture file");

    let mut cmd = isolated::rdump();
    let _assert = cmd
        .current_dir(root)
        .arg("search")
        .arg("contains:\"This should be ignored.\"")
        .assert()
        .success()
        .stdout(predicate::str::is_empty());
}

#[test]
fn test_rdumpignore_excludes_matching_pattern() {
    let dir = tempdir().expect("create temp dir");
    let root = dir.path();

    fs::File::create(root.join("app.log"))
        .expect("create fixture file")
        .write_all(b"log content")
        .expect("write fixture file");
    fs::File::create(root.join(".rdumpignore"))
        .expect("create fixture file")
        .write_all(b"*.log")
        .expect("write fixture file");

    let mut cmd = isolated::rdump();
    let _assert = cmd
        .current_dir(root)
        .arg("search")
        .arg("ext:log")
        .assert()
        .success()
        .stdout(predicate::str::is_empty());
}

#[test]
fn test_rdumpignore_unignore_overrides_gitignore() {
    let dir = tempdir().expect("create temp dir");
    let root = dir.path();

    // Initialize a git repository so .gitignore is respected
    let _status = StdCommand::new("git")
        .arg("init")
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run git");

    fs::File::create(root.join("main.log"))
        .expect("create fixture file")
        .write_all(b"main log")
        .expect("write fixture file");
    fs::File::create(root.join("debug.log"))
        .expect("create fixture file")
        .write_all(b"debug log")
        .expect("write fixture file");

    fs::File::create(root.join(".gitignore"))
        .expect("create fixture file")
        .write_all(b"*.log")
        .expect("write fixture file");
    fs::File::create(root.join(".rdumpignore"))
        .expect("create fixture file")
        .write_all(b"!main.log")
        .expect("write fixture file");

    let mut cmd = isolated::rdump();
    let _assert = cmd
        .current_dir(root)
        .arg("search")
        .arg("ext:log")
        .assert()
        .success()
        .stdout(predicate::str::contains("main.log"))
        .stdout(predicate::str::contains("debug.log").not());
}

#[test]
fn test_rdumpignore_unignore_overrides_default_ignores() {
    let dir = tempdir().expect("create temp dir");
    let root = dir.path();

    let target_dir = root.join("target");
    fs::create_dir(&target_dir).expect("create fixture directory");
    fs::File::create(target_dir.join("build_info.txt"))
        .expect("create fixture file")
        .write_all(b"build info")
        .expect("write fixture file");

    fs::File::create(root.join(".rdumpignore"))
        .expect("create fixture file")
        .write_all(b"!target/")
        .expect("write fixture file");

    let mut cmd = isolated::rdump();
    let _assert = cmd
        .current_dir(root)
        .arg("search")
        .arg("path:build_info")
        .assert()
        .success()
        .stdout(predicate::str::contains("build_info.txt"));
}
