//! A file whose syntax tree is mostly parse errors is reported, not silently searched.
//!
//! The fixture is tree-sitter-bash's unmatched `]` inside a quoted `${…}` pattern
//! (upstream issue #285): bash reads `"${var%]}"` fine, but the grammar loses the rest of
//! the file, so `func:` finds nothing after that line. The search still runs and keeps
//! its status; the file is counted in `semantic_degraded_parses` and gets a
//! `semantic_degraded` warning, and the CLI says so on stderr.
#![cfg(test)]

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

use predicates::prelude::*;
use rdump::content::DiagnosticKind;
use rdump::{SearchOptions, SearchRuntime};
use std::fs;
use std::path::Path;
use tempfile::tempdir;

const FUNCTIONS: &str =
    "first() { echo one; }\nsecond() { echo two; }\nthird() { first; second; }\n";

fn write_scripts(root: &Path) {
    fs::write(
        root.join("broken.sh"),
        format!("#!/bin/bash\nx=\"${{var%]}}\"\n{FUNCTIONS}"),
    )
    .unwrap();
    fs::write(root.join("clean.sh"), format!("#!/bin/bash\n{FUNCTIONS}")).unwrap();
}

fn options(root: &Path) -> SearchOptions {
    SearchOptions {
        root: root.to_path_buf(),
        ..SearchOptions::default()
    }
}

fn degraded_paths(report: &rdump::SearchReport) -> Vec<String> {
    report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.kind == DiagnosticKind::SemanticDegraded)
        .filter_map(|diagnostic| diagnostic.path.as_ref())
        .map(|path| path.display().to_string())
        .collect()
}

#[test]
fn mostly_error_parse_is_counted_and_reported_once() {
    let temp = tempdir().unwrap();
    write_scripts(temp.path());

    // Two semantic predicates reuse each file's tree; the parse is still reported once.
    let report = SearchRuntime::real_fs()
        .search_with_stats("func:third | call:second", &options(temp.path()))
        .unwrap();

    let matched: Vec<_> = report
        .results
        .iter()
        .map(|result| result.path.display().to_string())
        .collect();
    assert!(
        matched.iter().all(|path| !path.ends_with("broken.sh")),
        "the grammar loses broken.sh's functions: {matched:?}"
    );
    assert!(matched.iter().any(|path| path.ends_with("clean.sh")));

    assert_eq!(
        report.stats.semantic_degraded_parses, 1,
        "{:?}",
        report.stats
    );
    assert_eq!(
        report.stats.semantic_degraded_parses_by_language.get("sh"),
        Some(&1)
    );
    let paths = degraded_paths(&report);
    assert!(
        matches!(paths.as_slice(), [only] if only.ends_with("broken.sh")),
        "{paths:?} / {:?}",
        report.diagnostics
    );
    assert_eq!(
        report.status(),
        rdump::contracts::SearchStatus::FullSuccess,
        "a degraded parse is reported without changing the status"
    );
}

#[test]
fn clean_and_mildly_broken_files_are_not_reported() {
    let temp = tempdir().unwrap();
    fs::write(
        temp.path().join("clean.sh"),
        format!("#!/bin/bash\n{FUNCTIONS}"),
    )
    .unwrap();
    // A local error that tree-sitter recovers from leaves most of the file intact.
    fs::write(
        temp.path().join("local.rs"),
        "fn ok() {}\nfn broken( {}\nfn also_ok() {}\nfn more() {}\nfn fine() {}\n",
    )
    .unwrap();

    let report = SearchRuntime::real_fs()
        .search_with_stats("func:ok | func:third", &options(temp.path()))
        .unwrap();

    assert_eq!(
        report.stats.semantic_degraded_parses, 0,
        "{:?}",
        report.stats
    );
    assert!(
        degraded_paths(&report).is_empty(),
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn cli_warns_on_stderr_and_still_succeeds() {
    let temp = tempdir().unwrap();
    write_scripts(temp.path());

    let _assert = isolated::rdump()
        .current_dir(temp.path())
        .args(["search", "func:third"])
        .assert()
        .success()
        .stdout(predicate::str::contains("clean.sh"))
        .stderr(predicate::str::contains(
            "rdump: warning: 1 file mostly failed to parse, so semantic matches in it may be missing",
        ));
}

/// A C++ header (`.h`) fails as C; it is parsed as C++ instead, so C++ predicates find its
/// definitions and nothing is reported as degraded.
const CPP_HEADER: &str = "#pragma once\n#include <vector>\n\nnamespace audio {\n\
template <typename Sample>\nclass Mixer : public Processor\n{\npublic:\n\
    explicit Mixer (int channels) : channels_ (channels) {}\n\
    void process (std::vector<Sample>& buffer) override;\n\
    int channels() const noexcept { return channels_; }\n\
private:\n    int channels_ = 0;\n    std::vector<std::unique_ptr<Bus>> buses_;\n};\n\
} // namespace audio\n";

const C_HEADER: &str = "#ifndef MIX_H\n#define MIX_H\nstruct mixer { int channels; };\nstatic inline int mixer_process(struct mixer *m) { return m->channels; }\n#endif\n";

#[test]
fn cpp_header_with_h_extension_is_parsed_as_cpp() {
    let temp = tempdir().unwrap();
    fs::write(temp.path().join("mixer.h"), CPP_HEADER).unwrap();
    fs::write(temp.path().join("mix.h"), C_HEADER).unwrap();

    let report = SearchRuntime::real_fs()
        .search_with_stats("class:Mixer & func:channels", &options(temp.path()))
        .unwrap();
    let matched: Vec<_> = report
        .results
        .iter()
        .map(|result| result.path.display().to_string())
        .collect();
    assert!(
        matches!(matched.as_slice(), [only] if only.ends_with("mixer.h")),
        "{matched:?}"
    );
    assert_eq!(
        report.stats.semantic_degraded_parses, 0,
        "{:?}",
        report.diagnostics
    );

    // A real C header keeps the C grammar.
    let c_report = SearchRuntime::real_fs()
        .search_with_stats("struct:mixer & func:mixer_process", &options(temp.path()))
        .unwrap();
    let c_matched: Vec<_> = c_report
        .results
        .iter()
        .map(|result| result.path.display().to_string())
        .collect();
    assert!(
        matches!(c_matched.as_slice(), [only] if only.ends_with("mix.h")),
        "{c_matched:?}"
    );
    assert_eq!(c_report.stats.semantic_degraded_parses, 0);
}

/// CMake's `compiler_depend.ts` timestamp file is not TypeScript: it gets no semantic parse,
/// so it is neither matched nor reported, while a real `.ts` file beside it still is.
#[test]
fn cmake_compiler_depend_ts_is_not_parsed_as_typescript() {
    let temp = tempdir().unwrap();
    let build = temp.path().join("build/CMakeFiles/app.dir");
    fs::create_dir_all(&build).unwrap();
    fs::write(
        build.join("compiler_depend.ts"),
        "# CMAKE generated file: DO NOT EDIT!\n# Timestamp file for compiler generated dependencies management for app.\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("app.ts"),
        "export function start(): void {}\n",
    )
    .unwrap();

    let report = SearchRuntime::real_fs()
        .search_with_stats(
            "comment:CMAKE | func:start",
            &SearchOptions {
                no_ignore: true,
                ..options(temp.path())
            },
        )
        .unwrap();
    let matched: Vec<_> = report
        .results
        .iter()
        .map(|result| result.path.display().to_string())
        .collect();
    assert!(
        matches!(matched.as_slice(), [only] if only.ends_with("app.ts")),
        "{matched:?}"
    );
    assert_eq!(
        report.stats.semantic_degraded_parses, 0,
        "{:?}",
        report.diagnostics
    );
}
