//! CLI integration test for the `--format hunks` output mode.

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
use std::io::Write;
use tempfile::tempdir;

fn setup_hunks_test_dir() -> std::io::Result<(tempfile::TempDir, std::path::PathBuf)> {
    let dir = tempdir()?;
    let root = dir.path().to_path_buf();

    let file_path = root.join("test.txt");
    let mut file = fs::File::create(&file_path)?;
    writeln!(file, "line 1")?;
    writeln!(file, "line 2")?;
    writeln!(file, "line 3")?;
    writeln!(file, "line 4")?;
    writeln!(file, "line 5")?;

    Ok((dir, root))
}

#[test]
fn test_hunks_format() {
    let (_dir, root) = setup_hunks_test_dir().expect("set up hunks fixture");

    let mut cmd = isolated::rdump();
    let _assert = cmd
        .current_dir(&root)
        .arg("search")
        .arg("contains:'line 3'")
        .arg("--format")
        .arg("hunks")
        .arg("-C")
        .arg("1")
        .assert()
        .success()
        .stdout(predicate::str::contains("line 2"))
        .stdout(predicate::str::contains("line 3"))
        .stdout(predicate::str::contains("line 4"))
        .stdout(predicate::str::contains("line 1").not())
        .stdout(predicate::str::contains("line 5").not());
}
