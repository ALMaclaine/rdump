//! What the published `.crate` files contain (Rust-OE standards section 1, section 8).
//!
//! `cargo package --list` is the exact file list `cargo publish` uploads. This check rejects:
//!
//! - hidden files and directories (`.claude/`, `.idea/`, `.env`, ...) other than the
//!   `.cargo_vcs_info.json` cargo writes itself: editor and agent settings carry local paths
//!   and must not ship (rdump 0.1.11 on crates.io contains `.claude/settings.local.json`);
//! - an `include_str!`/`include_bytes!` whose file is not in the package, which breaks
//!   `cargo test` (and `cargo build`, for library code) of the published crate;
//! - a runtime read of workspace files the package does not contain, in a packaged test or
//!   bench (what `cargo test` runs): a string literal reaching two directories up
//!   (`"../../"`), or `CARGO_MANIFEST_DIR` followed by `.parent()`. Examples are only built
//!   by `cargo test`, so they may default to the repository root.
//!
//! Workspace-only tests are kept out of the package with `exclude` in the crate manifest.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use xshell::{Shell, cmd};

/// Publishable packages and their directories.
const CRATES: [(&str, &str); 3] = [
    ("rdump-contracts", "crates/rdump-contracts"),
    ("rdump", "crates/rdump"),
    ("rdump-mcp", "crates/rdump-mcp"),
];

/// Files cargo adds to every package itself.
const CARGO_GENERATED: [&str; 3] = [".cargo_vcs_info.json", "Cargo.toml.orig", "Cargo.lock"];

/// Check every publishable package's file list.
///
/// # Errors
/// Returns an error after printing every problem, or if `cargo package --list` fails.
pub fn check(sh: &Shell, root: &Path) -> Result<(), ()> {
    eprintln!(
        ">> package-contents (published files: no hidden files, nothing outside the package)"
    );
    let mut problems = Vec::new();
    for (package, dir) in CRATES {
        // `--allow-dirty`: this only lists the working tree; it builds and uploads nothing.
        let listing = cmd!(
            sh,
            "cargo package --list --locked --allow-dirty --package {package}"
        )
        .quiet()
        .read()
        .map_err(|err| eprintln!("cargo package --list for {package} failed: {err}"))?;
        let files: BTreeSet<PathBuf> = listing.lines().map(PathBuf::from).collect();
        problems.extend(
            package_problems(&root.join(dir), &files)
                .into_iter()
                .map(|problem| format!("{package}: {problem}")),
        );
    }
    if problems.is_empty() {
        return Ok(());
    }
    for problem in &problems {
        eprintln!("package-contents: {problem}");
    }
    Err(())
}

/// Problems in one package whose files (relative to `crate_dir`) are `files`.
fn package_problems(crate_dir: &Path, files: &BTreeSet<PathBuf>) -> Vec<String> {
    let mut problems = Vec::new();
    for file in files {
        if is_hidden(file) {
            problems.push(format!(
                "{} is a hidden file; exclude it in the manifest",
                file.display()
            ));
        }
        if file.extension().is_some_and(|ext| ext == "rs")
            && let Ok(source) = fs::read_to_string(crate_dir.join(file))
        {
            problems.extend(source_problems(file, &source, files));
        }
    }
    problems
}

fn is_hidden(file: &Path) -> bool {
    if CARGO_GENERATED
        .iter()
        .any(|generated| file == Path::new(generated))
    {
        return false;
    }
    file.components().any(|component| {
        matches!(component, Component::Normal(name) if name.to_string_lossy().starts_with('.'))
    })
}

/// Problems in the source of packaged file `file`.
fn source_problems(file: &Path, source: &str, files: &BTreeSet<PathBuf>) -> Vec<String> {
    let mut problems = Vec::new();
    let base = file.parent().unwrap_or_else(|| Path::new(""));
    for macro_name in ["include_str!(", "include_bytes!("] {
        for (start, _) in source.match_indices(macro_name) {
            let Some(target) = first_string_literal(source.get(start + macro_name.len()..)) else {
                continue;
            };
            let resolved = normalize(&base.join(&target));
            if !resolved.as_ref().is_some_and(|path| files.contains(path)) {
                problems.push(format!(
                    "{} includes {target:?}, which is not in the package",
                    file.display()
                ));
            }
        }
    }
    let run_by_cargo_test = file
        .components()
        .next()
        .is_some_and(|first| matches!(first.as_os_str().to_str(), Some("tests" | "benches")));
    if run_by_cargo_test && reads_above_the_package(source) {
        problems.push(format!(
            "{} reads a path above the package at run time; exclude it in the manifest",
            file.display()
        ));
    }
    problems
}

/// Whether `source` builds a path above its package directory at run time.
fn reads_above_the_package(source: &str) -> bool {
    /// How far after `CARGO_MANIFEST_DIR` a `.parent()` call counts as walking up from it.
    const WINDOW: usize = 200;
    source.contains("\"../../")
        || source.contains("/../../")
        || source
            .match_indices("CARGO_MANIFEST_DIR")
            .any(|(start, _)| {
                source
                    .get(start..)
                    .unwrap_or_default()
                    .chars()
                    .take(WINDOW)
                    .collect::<String>()
                    .contains(".parent()")
            })
}

/// The first `"..."` literal in `text` (no escapes, as in a file path).
fn first_string_literal(text: Option<&str>) -> Option<String> {
    let text = text?.trim_start();
    let rest = text.strip_prefix('"')?;
    rest.split_once('"').map(|(literal, _)| literal.to_owned())
}

/// `path` with `.` and `..` folded; `None` if it climbs above its start.
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {},
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            },
            Component::Normal(part) => out.push(part),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
#[expect(clippy::missing_panics_doc, reason = "test assertions")]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> BTreeSet<PathBuf> {
        paths.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn hidden_files_are_rejected_but_cargo_metadata_is_not() {
        assert!(is_hidden(Path::new(".claude/settings.local.json")));
        assert!(is_hidden(Path::new("tests/.env")));
        assert!(!is_hidden(Path::new(".cargo_vcs_info.json")));
        assert!(!is_hidden(Path::new("src/lib.rs")));
    }

    #[test]
    fn includes_must_resolve_inside_the_package() {
        let listed = files(&["src/lib.rs", "docs/guide.md", "tests/a.rs"]);
        assert!(
            source_problems(
                Path::new("src/lib.rs"),
                r#"include_str!("../docs/guide.md")"#,
                &listed
            )
            .is_empty()
        );
        assert_eq!(
            source_problems(
                Path::new("tests/a.rs"),
                r#"include_str!("../../../docs/generated/x.json")"#,
                &listed
            )
            .len(),
            2,
            "an include outside the package is also a two-up read"
        );
        assert_eq!(
            source_problems(
                Path::new("src/lib.rs"),
                r#"include_str!("../docs/missing.md")"#,
                &listed
            )
            .len(),
            1
        );
    }

    #[test]
    fn runtime_reads_above_the_package_are_rejected_in_tests_only() {
        let listed = files(&["tests/a.rs", "src/lib.rs"]);
        let source =
            r#"PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../insane_test_bed"))"#;
        assert_eq!(
            source_problems(Path::new("tests/a.rs"), source, &listed).len(),
            1
        );
        assert!(source_problems(Path::new("src/lib.rs"), source, &listed).is_empty());
        assert!(source_problems(Path::new("examples/a.rs"), source, &listed).is_empty());
        assert!(
            source_problems(Path::new("tests/a.rs"), r#"dir.join("../x")"#, &listed).is_empty()
        );
        let walk_up = r#"PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("README.md")"#;
        assert_eq!(
            source_problems(Path::new("tests/a.rs"), walk_up, &listed).len(),
            1
        );
        let inside = r#"PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data")"#;
        assert!(source_problems(Path::new("tests/a.rs"), inside, &listed).is_empty());
    }

    #[test]
    fn normalize_folds_and_refuses_to_climb_out() {
        assert_eq!(
            normalize(Path::new("src/../docs/a.md")),
            Some(PathBuf::from("docs/a.md"))
        );
        assert_eq!(normalize(Path::new("tests/../../x")), None);
    }
}
