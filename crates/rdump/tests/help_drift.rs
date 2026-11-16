//! Guards `rdump --help` output against drifting from the documented query and config surfaces.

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
use std::path::PathBuf;

#[test]
fn cli_help_mentions_new_query_and_config_surfaces() {
    let mut cmd = isolated::rdump();
    let _assert = cmd
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("query"))
        .stdout(predicate::str::contains("config"))
        .stdout(predicate::str::contains("lang"))
        .stdout(predicate::str::contains("preset"));
}

/// Rust-OE CLI-2: the exit statuses are part of the automation contract, so `--help` lists
/// every one of them (the full contract is documented in `src/main.rs`).
#[test]
fn cli_help_lists_every_exit_status() {
    let output = isolated::rdump()
        .arg("--help")
        .output()
        .expect("run rdump --help");
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("Exit status:"), "{help}");
    for line in [
        "\n  0  success",
        "\n  1  any other failure",
        "\n  2  invalid input",
        "\n  3  a time budget",
        "--fail-over-budget)",
        "\n  101  internal error",
    ] {
        assert!(help.contains(line), "missing {line:?} in {help}");
    }
}

#[test]
fn search_help_mentions_error_modes_and_budgets() {
    let mut cmd = isolated::rdump();
    let _assert = cmd
        .args(["search", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--skip-errors"))
        .stdout(predicate::str::contains("--fail-fast"))
        .stdout(predicate::str::contains("--execution-budget-ms"))
        .stdout(predicate::str::contains("--semantic-budget-ms"))
        .stdout(predicate::str::contains("--token-budget <TOKENS>"))
        .stdout(predicate::str::contains("--fail-over-budget"))
        .stdout(predicate::str::contains(
            "--token-estimator <TOKEN_ESTIMATOR>",
        ))
        .stdout(predicate::str::contains("--pack-style <STYLE>"))
        .stdout(predicate::str::contains("--pack-content <CONTENT>"))
        .stdout(predicate::str::contains("--pack-tree <TREE>"))
        .stdout(predicate::str::contains("--pack-instructions <FILE>"))
        .stdout(predicate::str::contains("--pack-diff"))
        .stdout(predicate::str::contains("--pack-diff-base <BASE>"))
        .stdout(predicate::str::contains("--remove-comments"))
        .stdout(predicate::str::contains("--remove-empty-lines"))
        .stdout(predicate::str::contains("--language-override"))
        .stdout(predicate::str::contains("--semantic-match-mode"));
}

#[test]
fn readme_mentions_current_query_and_config_commands() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let readme = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("README.md");
    let text = fs::read_to_string(readme).unwrap();

    assert!(text.contains("rdump query explain") || text.contains("query explain"));
    assert!(text.contains("rdump config show") || text.contains("config show"));
    assert!(text.contains("SearchRuntime::with_backend"));
    assert!(text.contains("SearchBackend"));
}
