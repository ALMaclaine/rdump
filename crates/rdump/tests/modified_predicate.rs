//! CLI integration tests for the `modified:` time predicate.

#[path = "support/linked_deps.rs"]
mod linked_deps;

use predicates::prelude::*;
use std::fs::File;
use std::thread;
use std::time::Duration;
use tempfile::tempdir;

fn setup_test_dir() -> std::io::Result<(tempfile::TempDir, std::path::PathBuf)> {
    let dir = tempdir()?;
    let root = dir.path().to_path_buf();

    // Create files with different modification times
    thread::sleep(Duration::from_secs(2));
    drop(File::create(root.join("old.txt"))?);
    thread::sleep(Duration::from_secs(2));
    drop(File::create(root.join("recent.txt"))?);

    Ok((dir, root))
}

#[test]
fn test_modified_after() {
    let (_dir, root) = setup_test_dir().expect("set up test fixture");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(&root)
        .arg("search")
        .arg("modified:>1s")
        .assert()
        .success()
        .stdout(predicate::str::contains("recent.txt"))
        .stdout(predicate::str::contains("old.txt").not());
}

#[test]
fn test_modified_before() {
    let (_dir, root) = setup_test_dir().expect("set up test fixture");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(&root)
        .arg("search")
        .arg("modified:<1s")
        .assert()
        .success()
        .stdout(predicate::str::contains("old.txt"))
        .stdout(predicate::str::contains("recent.txt").not());
}

#[test]
fn test_modified_exact_date() {
    let (_dir, root) = setup_test_dir().expect("set up test fixture");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let now = chrono::Local::now().format("%Y-%m-%d").to_string();
    let _assert = cmd
        .arg("search")
        .arg(format!("modified:{}", now))
        .assert()
        .success()
        .stdout(predicate::str::contains("recent.txt"))
        .stdout(predicate::str::contains("old.txt"));
}

#[test]
fn test_invalid_date_format() {
    let (_dir, root) = setup_test_dir().expect("set up test fixture");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(&root)
        .arg("search")
        .arg("modified:invalid-date")
        .assert()
        .failure()
        .stderr(predicate::str::contains("Invalid date format"));
}
