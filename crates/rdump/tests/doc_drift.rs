//! Checks that architecture and operational docs mention the current public surface.
#![cfg(test)]

#[path = "support/linked_deps.rs"]
mod linked_deps;

use std::fs;
use std::path::PathBuf;

#[test]
fn architecture_doc_mentions_current_public_surface() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let architecture = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("docs")
        .join("architecture.md");
    let text = fs::read_to_string(architecture).unwrap();

    for expected in [
        "search_with_stats",
        "search_path_iter",
        "search_paths",
        "explain_query",
        "SearchRuntime",
        "SearchBackend",
        "ContentState",
        "SearchDiagnostic",
    ] {
        assert!(
            text.contains(expected),
            "architecture doc is missing current API marker: {expected}"
        );
    }
}

#[test]
fn operational_docs_track_current_output_and_platform_contracts() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let docs_dir = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("docs");

    let output_parity = fs::read_to_string(docs_dir.join("output-parity.md")).unwrap();
    for expected in ["summary", "matches", "snippets", "full"] {
        assert!(
            output_parity.contains(expected),
            "output-parity.md is missing `{expected}`"
        );
    }

    let runtime = fs::read_to_string(
        docs_dir
            .parent()
            .unwrap()
            .join("crates/rdump-mcp/docs/runtime-guide.md"),
    )
    .unwrap();
    for expected in [
        "search_with_stats",
        "search_path_iter",
        "SearchRuntime::with_backend",
        "execute_search_request_with_runtime",
        "search_async_with_runtime",
        "schema_version",
    ] {
        assert!(
            runtime.contains(expected),
            "runtime-guide.md is missing `{expected}`"
        );
    }

    let platform = fs::read_to_string(docs_dir.join("cross-platform-semantics.md")).unwrap();
    for expected in [
        "root_relative_path",
        "permissions_display",
        "resolved_path",
        "stable_token",
        "line endings",
    ] {
        assert!(
            platform.contains(expected),
            "cross-platform-semantics.md is missing `{expected}`"
        );
    }
}

/// The architecture sections of both READMEs name the crates each component is built on
/// (`**Library:**` / `**Libraries:**` lines). Each named crate must be a normal dependency of
/// `rdump` (Rust-OE §2), and neither README may mention `rayon`, `par_iter` or `once_cell`
/// unless it is one. The seventh-pass audit found both READMEs crediting `rayon` with parallel
/// evaluation although it is a dev-dependency and a search runs on one thread, and the crate
/// README naming `once_cell`, which is not a dependency at all.
#[test]
fn readme_component_libraries_are_real_dependencies() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let manifest = fs::read_to_string(manifest_dir.join("Cargo.toml")).unwrap();
    let normal_deps = manifest
        .split("\n[dependencies]\n")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .unwrap_or_default()
        .to_owned();
    let is_dependency = |name: &str| {
        name == "par_iter" && is_dependency_line(&normal_deps, "rayon")
            || is_dependency_line(&normal_deps, name)
    };
    let workspace_readme = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("README.md");
    let mut wrong = Vec::new();
    for readme in [manifest_dir.join("README.md"), workspace_readme] {
        let text = fs::read_to_string(&readme).unwrap();
        for line in text.lines() {
            let mut names: Vec<&str> = Vec::new();
            let names_crates = line.contains("**Library:**") || line.contains("**Libraries:**");
            if names_crates && !line.contains("Standard Rust") {
                names.extend(line.split('`').skip(1).step_by(2));
            }
            names.extend(
                ["once_cell", "rayon", "par_iter"]
                    .into_iter()
                    .filter(|word| line.contains(word)),
            );
            for name in names {
                if !is_dependency(name) {
                    wrong.push(format!("{}: `{name}` in {line:?}", readme.display()));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "README names crates rdump does not depend on:\n{}",
        wrong.join("\n")
    );
}

/// Whether `[dependencies]` text has an entry named `name`.
fn is_dependency_line(dependencies: &str, name: &str) -> bool {
    dependencies.lines().any(|line| {
        line.split_once('=')
            .is_some_and(|(key, _)| key.trim() == name)
    })
}
