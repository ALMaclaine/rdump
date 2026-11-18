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

/// `.` matches any value for the substring predicates too (`call`, `import`, `comment`,
/// `str`), not only captures that contain a literal dot.
#[test]
fn test_dot_is_match_any_for_substring_predicates() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("a.py"),
        "import os\n# note\nx = 'hi'\nprint(x)\n",
    )
    .expect("write");
    std::fs::write(dir.path().join("b.py"), "y = 1\n").expect("write");
    let paths = |query: &str| {
        let output = isolated::rdump()
            .arg("search")
            .arg("--root")
            .arg(dir.path())
            .arg("--format=paths")
            .arg(query)
            .output()
            .expect("run rdump");
        assert!(output.status.success(), "{query}: {output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    for query in ["call:.", "import:.", "comment:.", "str:."] {
        let out = paths(query);
        assert!(
            out.contains("a.py") && !out.contains("b.py"),
            "{query}: {out}"
        );
    }
    let out = paths("ext:py & !import:.");
    assert!(
        out.contains("b.py") && !out.contains("a.py"),
        "!import:. : {out}"
    );
}
