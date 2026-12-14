//! Reject cargo aliases that shadow the external tools CI relies on (Rust-OE DEPS/CI).
//!
//! Cargo resolves a user alias before an external subcommand: an `[alias] deny = "..."` in a
//! repository `.cargo/config.toml` (or `CARGO_ALIAS_DENY` in the environment) turns
//! `cargo deny check` into any other command, which then "passes" with only a warning. Built-in
//! commands (`test`, `clippy`, ...) cannot be shadowed. This check reads the config files Cargo
//! would load for the workspace and for the fuzz harness directory (`fuzz/`, the workspace
//! directory, its ancestors, and `CARGO_HOME`) and the environment, and fails if any alias
//! names a tool below.
//!
//! The parser understands `[alias]` tables and dotted `alias.NAME = ...` keys, the forms Cargo
//! documents for aliases; an alias defined through an unusual TOML spelling (for example an
//! inline table) is not detected.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// External cargo subcommands invoked by `cargo xtask` or the CI workflow.
const GUARDED: [&str; 8] = [
    "deny",
    "vet",
    "fuzz",
    "semver-checks",
    "mutants",
    "llvm-cov",
    "miri",
    "nextest",
];

/// Fail if any config file or environment variable aliases a guarded tool.
///
/// # Errors
/// Returns an error after printing every shadowing alias found.
pub fn check(root: &Path) -> Result<(), ()> {
    eprintln!(
        ">> cargo-aliases (no alias may shadow {})",
        GUARDED.join(", ")
    );
    let mut problems = Vec::new();
    for path in config_files(root) {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for name in alias_names(&text) {
            if GUARDED.contains(&name.as_str()) {
                problems.push(format!(
                    "{} defines alias `{name}`, which shadows `cargo {name}`",
                    path.display()
                ));
            }
        }
    }
    for (key, _) in env::vars() {
        if let Some(name) = key.strip_prefix("CARGO_ALIAS_") {
            let name = name.to_ascii_lowercase().replace('_', "-");
            if GUARDED.contains(&name.as_str()) {
                problems.push(format!("environment variable {key} shadows `cargo {name}`"));
            }
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    for problem in &problems {
        eprintln!("cargo-aliases: {problem}");
    }
    Err(())
}

/// Config files Cargo loads for a build in `root` or in `root/fuzz`, most specific first.
///
/// CI runs `cargo fuzz build` from `fuzz/`, where `fuzz/.cargo/config.toml` also applies;
/// the ancestors of `root/fuzz` are that directory, `root`, and `root`'s ancestors.
fn config_files(root: &Path) -> Vec<PathBuf> {
    let fuzz = root.join("fuzz");
    let mut dirs: Vec<PathBuf> = fuzz.ancestors().map(|dir| dir.join(".cargo")).collect();
    if let Some(home) = env::var_os("CARGO_HOME") {
        dirs.push(PathBuf::from(home));
    } else if let Some(home) = env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".cargo"));
    }
    dirs.into_iter()
        .flat_map(|dir| [dir.join("config.toml"), dir.join("config")])
        .filter(|path| path.is_file())
        .collect()
}

/// Alias names defined in a Cargo config file.
fn alias_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_alias = false;
    // Dotted keys are relative to the current table, so `alias.NAME` defines an alias only
    // before the first table header.
    let mut at_top_level = true;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            at_top_level = false;
            in_alias = line.trim_start_matches('[').trim_end_matches(']').trim() == "alias";
            continue;
        }
        let Some((key, _)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().trim_matches('"');
        let name = if in_alias {
            Some(key)
        } else if at_top_level {
            key.strip_prefix("alias.")
        } else {
            None
        };
        if let Some(name) = name {
            names.push(name.trim().trim_matches('"').to_owned());
        }
    }
    names
}

#[cfg(test)]
#[expect(clippy::missing_panics_doc, reason = "test assertions")]
mod tests {
    use super::alias_names;

    #[test]
    fn finds_table_and_dotted_aliases() {
        let text = "alias.vet = \"help\"\n[alias]\nxtask = \"run -p xtask --\"\n\
                    deny = \"version\" # shadow\n[build]\njobs = 2\nalias.fuzz = \"x\"\n";
        // `alias.fuzz` under [build] is `build.alias.fuzz`, not an alias.
        assert_eq!(alias_names(text), ["vet", "xtask", "deny"]);
    }

    #[test]
    fn ignores_other_tables() {
        assert_eq!(alias_names("[build]\ndeny = 1\n"), Vec::<String>::new());
    }
}
