//! Every integration test that runs the `rdump` binary must go through
//! `support/isolated.rs`, so no test reads the developer's real global configuration (a broken
//! `config.toml` on the maintainer's machine used to fail `golden_cli`). This test scans the
//! test sources for any other way of spawning the binary.

#[path = "support/linked_deps.rs"]
mod linked_deps;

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
