//! Every integration test that runs the `rdump` binary must go through
//! `support/isolated.rs`, so no test reads the developer's real global configuration (a broken
//! `config.toml` on the maintainer's machine used to fail `golden_cli`). This test scans the
//! test sources for any other way of spawning the binary.

#[path = "support/linked_deps.rs"]
mod linked_deps;

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;

/// Sixth-pass audit: the global rdump `ignore` file was read from the real platform config
/// directory even when the config directory was relocated, so in-process tests applied the
/// developer's own ignore rules (16 test targets failed with `*.rs` in it). It now sits next
/// to `global_config_path()`, which the debug-build test override relocates.
#[cfg(feature = "cli")]
#[test]
fn the_global_ignore_file_follows_the_relocated_config_dir() {
    let tree = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
    fs::write(tree.path().join("keep.rs"), "fn keep() {}\n")
        .unwrap_or_else(|err| panic!("write: {err}"));
    fs::write(tree.path().join("drop.txt"), "drop\n").unwrap_or_else(|err| panic!("write: {err}"));
    let config = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
    fs::create_dir(config.path().join("rdump")).unwrap_or_else(|err| panic!("mkdir: {err}"));
    fs::write(config.path().join("rdump/ignore"), "*.txt\n")
        .unwrap_or_else(|err| panic!("write: {err}"));
    let output = isolated::rdump()
        .current_dir(tree.path())
        .env("RDUMP_TEST_CONFIG_DIR", config.path())
        .args([
            "search", "--format", "paths", "--color", "never", "size:>0b",
        ])
        .output()
        .unwrap_or_else(|err| panic!("spawn rdump: {err}"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(stdout.contains("keep.rs"), "{stdout}");
    assert!(
        !stdout.contains("drop.txt"),
        "the relocated global ignore file applies: {stdout}"
    );
}

use std::fs;
use std::path::Path;

/// Spellings that spawn the `rdump` binary directly. Built with `concat!` so this file does
/// not match itself.
const DIRECT_SPAWNS: [&str; 3] = [
    concat!("cargo_bin_cmd", "!"),
    concat!("CARGO_BIN_EXE", "_rdump"),
    concat!("cargo_", "bin("),
];

fn offending_files(dir: &Path, found: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            offending_files(&path, found);
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "rs") || path.ends_with("support/isolated.rs") {
            continue;
        }
        let Ok(source) = fs::read_to_string(&path) else {
            continue;
        };
        if let Some(spawn) = DIRECT_SPAWNS.iter().find(|spawn| source.contains(**spawn)) {
            found.push(format!("{} uses `{spawn}`", path.display()));
        }
    }
}

#[test]
fn tests_spawn_the_binary_only_through_the_isolated_helper() {
    let tests_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut found = Vec::new();
    offending_files(&tests_dir, &mut found);
    assert!(
        found.is_empty(),
        "spawn the binary with `isolated::rdump()` / `isolated::rdump_std()` instead:\n{}",
        found.join("\n")
    );
}

/// In-process library calls (and doctests, and the debug `rdump-mcp` binary) resolve the
/// global configuration through `global_config_path`; `.cargo/config.toml` points it at an
/// empty directory under `target/`. Sixth-pass audit: without that, 18 test targets failed when
/// the developer's own `config.toml` was invalid, although only binary spawns were guarded.
///
/// A published crate (`cargo package` writes `Cargo.toml.orig` next to the manifest) ships
/// without the workspace's `.cargo/config.toml`, and nothing else can set the variable for
/// in-process tests, so there the guard does not apply: in-process tests of an extracted
/// package read the real global config (recorded limitation).
#[test]
fn in_process_tests_never_read_the_developers_global_config() {
    if Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("Cargo.toml.orig")
        .exists()
        && std::env::var_os("RDUMP_TEST_CONFIG_DIR").is_none()
    {
        return;
    }
    let resolved = rdump::config::global_config_path()
        .unwrap_or_else(|| panic!("a global config path is always resolvable under test"));
    if let Some(platform) = dirs::config_dir() {
        assert!(
            !resolved.starts_with(&platform),
            "in-process tests resolve the real global config {}; run them through cargo so \
             `.cargo/config.toml` sets RDUMP_TEST_CONFIG_DIR (debug builds only)",
            resolved.display()
        );
    }
    let explicit = std::env::var_os("RDUMP_TEST_CONFIG_DIR")
        .is_some_and(|dir| !Path::new(&dir).ends_with("target/rdump-test-config-home"));
    assert!(
        explicit || !resolved.exists(),
        "{} exists (a debug `cargo run` wrote it?); delete it so tests see no global config",
        resolved.display()
    );
}

#[test]
fn the_guard_detects_a_direct_spawn() {
    let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
    let source = format!(
        "fn f() {{ let _ = assert_cmd::cargo::{}(\"rdump\"); }}",
        DIRECT_SPAWNS[0]
    );
    fs::write(dir.path().join("bad.rs"), source).unwrap_or_else(|err| panic!("write: {err}"));
    let mut found = Vec::new();
    offending_files(dir.path(), &mut found);
    assert_eq!(found.len(), 1, "{found:?}");
}
