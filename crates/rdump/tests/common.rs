//! Shared fixtures and assertion helpers for rdump integration tests.
//!
//! Each integration test crate includes this module with `mod common;` and uses a
//! different subset of it, so unused helpers are expected per crate.
#![cfg(test)]
#![allow(
    dead_code,
    reason = "shared helper module; each including test crate uses a different subset"
)]

// Marks every package dependency used, both for this file's own test crate and for
// each crate that includes `mod common;` (unused_crate_dependencies is forbidden).
#[path = "support/linked_deps.rs"]
mod linked_deps;
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated {
    include!("support/isolated.rs");
}

use predicates::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;
use tempfile::tempdir;

/// One CLI search expectation: run `rdump search QUERY` inside a copied fixture.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CliSearchCase<'a> {
    /// Fixture directory name under `tests/fixtures`.
    pub(crate) fixture: &'a str,
    /// RQL query passed to `rdump search`.
    pub(crate) query: &'a str,
    /// Substrings that must appear in stdout.
    pub(crate) expected: &'a [&'a str],
    /// Substrings that must not appear in stdout.
    pub(crate) absent: &'a [&'a str],
}

/// Environment variable marking a re-executed child test process.
pub(crate) const CHILD_MARKER_VAR: &str = "RDUMP_TEST_CHILD";

/// Environment variable carrying the parent-created fixture root into the child.
pub(crate) const CHILD_FIXTURE_VAR: &str = "RDUMP_TEST_FIXTURE_ROOT";

/// Run `body` in a child copy of the current test binary with extra environment.
///
/// Mutating the process environment inside the multi-threaded libtest harness is
/// unsound (Rust-OE SAFE; `std::env::set_var` is `unsafe` in edition 2024), so
/// tests that need environment-dependent behavior re-execute themselves instead:
///
/// - In the parent (marker absent), `prepare` builds the fixture, `env_for` derives
///   the variables from its root, and the binary is re-run with
///   `--exact TEST_NAME --test-threads=1` and those variables set via
///   [`Command::env`]. The parent asserts the child ran exactly one passing test.
/// - In the child (marker present), `body` runs with the parent's fixture root.
///
/// `test_name` must be the libtest name of the calling test (for a top-level
/// integration test this is the function name).
pub(crate) fn run_in_child_with_env(
    test_name: &str,
    prepare: impl FnOnce() -> TempDir,
    env_for: impl FnOnce(&Path) -> Vec<(&'static str, PathBuf)>,
    body: impl FnOnce(&Path),
) {
    if std::env::var_os(CHILD_MARKER_VAR).is_some() {
        let root = std::env::var_os(CHILD_FIXTURE_VAR)
            .map(PathBuf::from)
            .expect("child test process must receive the parent's fixture root");
        body(&root);
        return;
    }

    let fixture = prepare();
    let exe = std::env::current_exe().expect("locate the running test binary");
    let output = Command::new(exe)
        .args(["--exact", test_name, "--nocapture", "--test-threads=1"])
        .env(CHILD_MARKER_VAR, "1")
        .env(CHILD_FIXTURE_VAR, fixture.path())
        .envs(env_for(fixture.path()))
        .output()
        .expect("spawn child test process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "child test `{test_name}` failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );
    assert!(
        stdout.contains("test result: ok. 1 passed"),
        "child process did not run exactly `{test_name}`:\n{stdout}"
    );
}

/// Create a project with a preset config under `config/rdump/config.toml` and a
/// single `code/main.rs` source file.
///
/// Pair with [`preset_config_env`] so the child resolves presets from `config/`.
pub(crate) fn setup_preset_project(config_toml: &str) -> TempDir {
    let dir = tempdir().expect("create preset project temp dir");
    let preset_dir = dir.path().join("config").join("rdump");
    fs::create_dir_all(&preset_dir).expect("create preset config dir");
    fs::write(preset_dir.join("config.toml"), config_toml).expect("write preset config");
    let code_dir = dir.path().join("code");
    fs::create_dir_all(&code_dir).expect("create code dir");
    fs::write(code_dir.join("main.rs"), "fn main() {}").expect("write code/main.rs");
    dir
}

/// Environment for [`run_in_child_with_env`] pointing rdump's global config
/// override (`RDUMP_TEST_CONFIG_DIR`) at the `config/` directory of a
/// [`setup_preset_project`] fixture.
pub(crate) fn preset_config_env(root: &Path) -> Vec<(&'static str, PathBuf)> {
    vec![("RDUMP_TEST_CONFIG_DIR", root.join("config"))]
}

/// Get the path to the fixtures directory
fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

/// Copy a directory recursively
fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !dst.exists() {
        fs::create_dir_all(dst)?;
    }

    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());

        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            let _bytes_copied = fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// Setup a test project from fixtures
///
/// Available fixtures:
/// - "rust_project" - Standard Rust project structure
/// - "c_project" - C sources exercising tree-sitter predicates
/// - "python_project" - Python with various patterns
/// - "react_project" - React/TypeScript components
/// - "mixed_project" - Multiple languages
/// - "edge_cases" - Unusual file names, encodings
/// - "malformed" - Syntax errors, binary files
pub(crate) fn setup_fixture(fixture_name: &str) -> TempDir {
    let dir = tempdir().expect("create temp dir");
    let fixture_path = fixtures_dir().join(fixture_name);

    if !fixture_path.exists() {
        let manifest = fixtures_dir().join("MANIFEST.md");
        panic!(
            "Fixture '{}' not found at {:?}. See {:?} for the fixture capability map.",
            fixture_name, fixture_path, manifest
        );
    }

    copy_dir_recursive(&fixture_path, dir.path()).expect("copy fixture into temp dir");
    dir
}

/// Setup the default test project (mixed_project) for backward compatibility
/// This maintains the same structure as the previous setup_test_project()
pub(crate) fn setup_test_project() -> TempDir {
    setup_fixture("mixed_project")
}

/// Setup a Rust-only test project
pub(crate) fn setup_rust_project() -> TempDir {
    setup_fixture("rust_project")
}

/// Setup a Python-only test project
pub(crate) fn setup_python_project() -> TempDir {
    setup_fixture("python_project")
}

/// Setup a React/TypeScript test project
pub(crate) fn setup_react_project() -> TempDir {
    setup_fixture("react_project")
}

/// Setup edge case files for testing unusual scenarios
pub(crate) fn setup_edge_cases() -> TempDir {
    setup_fixture("edge_cases")
}

/// Setup malformed files for error handling tests
pub(crate) fn setup_malformed_files() -> TempDir {
    setup_fixture("malformed")
}

/// Create an empty test directory
pub(crate) fn setup_empty_project() -> TempDir {
    tempdir().expect("create temp dir")
}

/// Create a test project with custom files
///
/// # Example
/// ```
/// let dir = setup_custom_project(&[
///     ("src/main.rs", "fn main() {}"),
///     ("README.md", "# Test"),
/// ]);
/// ```
pub(crate) fn setup_custom_project(files: &[(&str, &str)]) -> TempDir {
    let dir = tempdir().expect("create temp dir");

    for (path, content) in files {
        let file_path = dir.path().join(path);
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent).expect("create custom file parent dir");
        }
        fs::write(&file_path, content).expect("write custom project file");
    }

    dir
}

pub(crate) fn assert_cli_search_case(case: &CliSearchCase<'_>) {
    let dir = setup_fixture(case.fixture);
    let mut cmd = isolated::rdump();
    let _cmd = cmd.current_dir(dir.path()).arg("search").arg(case.query);

    let mut assertion = cmd.assert();
    assertion = assertion.success();

    for needle in case.expected {
        assertion = assertion.stdout(predicates::str::contains(*needle));
    }

    for needle in case.absent {
        assertion = assertion.stdout(predicates::str::contains(*needle).not());
    }
}

pub(crate) fn assert_cli_search_matrix(cases: &[CliSearchCase<'_>]) {
    for case in cases {
        assert_cli_search_case(case);
    }
}

pub(crate) fn assert_public_support_matrix(cases: &[rdump::support_matrix::SupportMatrixCase]) {
    for case in cases {
        assert_cli_search_case(&CliSearchCase {
            fixture: case.fixture,
            query: case.query,
            expected: case.expected,
            absent: case.absent,
        });
    }
}
