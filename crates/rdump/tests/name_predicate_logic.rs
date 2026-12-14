//! CLI integration test for boolean logic combined with the `name:` predicate.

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
use tempfile::tempdir;

#[test]
fn test_exclude_spec_files_using_name_predicate() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // Create test files
    fs::write(root.join("component.ts"), "const component = {};").unwrap();
    fs::write(
        root.join("component.spec.ts"),
        "describe('component', () => {});",
    )
    .unwrap();
    fs::write(root.join("styles.css"), "body { color: red; }").unwrap();

    let mut cmd = isolated::rdump();
    let _cmd = cmd.current_dir(root);

    // The query should find .ts files but exclude .spec.ts files
    let _assert = cmd
        .arg("search")
        .arg(r#"(ext:ts | ext:css) & !name:"*.spec.ts""#)
        .assert()
        .success()
        .stdout(predicate::str::contains("component.ts"))
        .stdout(predicate::str::contains("styles.css"))
        .stdout(predicate::str::contains("component.spec.ts").not());
}
