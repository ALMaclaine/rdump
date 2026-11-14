//! CLI integration tests for the regex `matches:` predicate.

#[path = "support/linked_deps.rs"]
mod linked_deps;

use predicates::prelude::*;
use std::fs;
use std::io::Write;
use tempfile::tempdir;

fn setup_test_dir() -> std::io::Result<(tempfile::TempDir, std::path::PathBuf)> {
    let dir = tempdir()?;
    let root = dir.path().to_path_buf();

    fs::File::create(root.join("file1.txt"))?
        .write_all(b"hello world\n(hello world)\nHELLO WORLD")?;

    fs::File::create(root.join("file2.txt"))?.write_all(b"this is a test\nfoo bar baz")?;

    fs::File::create(root.join("unicode.txt"))?.write_all("こんにちは世界\n你好世界".as_bytes())?;

    Ok((dir, root))
}

#[test]
fn test_matches_with_special_characters() {
    let (_dir, root) = setup_test_dir().expect("set up test fixture");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(&root)
        .arg("search")
        .arg(r#"matches:'\(hello world\)'"#)
        .assert()
        .success()
        .stdout(predicate::str::contains("file1.txt"));
}

#[test]
fn test_matches_multiple_lines() {
    let (_dir, root) = setup_test_dir().expect("set up test fixture");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(&root)
        .arg("search")
        .arg(r#"matches:'hello world'"#)
        .assert()
        .success()
        .stdout(predicate::str::contains("hello world\n(hello world)"));
}

#[test]
fn test_matches_no_match() {
    let (_dir, root) = setup_test_dir().expect("set up test fixture");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(&root)
        .arg("search")
        .arg(r#"matches:'goodbye world'"#)
        .assert()
        .success()
        .stdout(predicate::str::is_empty());
}

#[test]
fn test_matches_case_insensitive() {
    let (_dir, root) = setup_test_dir().expect("set up test fixture");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(&root)
        .arg("search")
        .arg(r#"matches:'(?i)hello world'"#)
        .assert()
        .success()
        .stdout(predicate::str::contains("file1.txt"))
        .stdout(predicate::str::contains(
            "hello world\n(hello world)\nHELLO WORLD",
        ));
}

#[test]
fn test_matches_unicode() {
    let (_dir, root) = setup_test_dir().expect("set up test fixture");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(&root)
        .arg("search")
        .arg(r#"matches:'こんにちは世界'"#)
        .assert()
        .success()
        .stdout(predicate::str::contains("unicode.txt"));
}

#[test]
fn test_invalid_regex() {
    let (_dir, root) = setup_test_dir().expect("set up test fixture");
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd
        .current_dir(&root)
        .arg("search")
        .arg(r#"matches:'('"#)
        .assert()
        .failure()
        .stderr(predicate::str::contains("regex parse error"));
}
