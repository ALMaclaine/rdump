//! Integration tests for the `rdump` convenience search functions (`search`, `search_paths`, `search_with_stats`).
#![cfg(test)]

mod common;

use rdump::{SearchOptions, search, search_path_iter, search_paths, search_with_stats};
use std::fs;
use std::path::PathBuf;
use tempfile::tempdir;

#[test]
fn test_search_basic_extension() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("test.rs");
    fs::write(&file, "fn main() {}").unwrap();

    let results = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 1);
    assert!(
        results
            .first()
            .expect("results has an element at index 0")
            .path
            .to_string_lossy()
            .ends_with(".rs")
    );
}

#[test]
fn test_search_no_results() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("test.txt");
    fs::write(&file, "some text").unwrap();

    let results = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(results.is_empty());
}

#[test]
fn test_search_nonexistent_root() {
    let result = search(
        "ext:rs",
        SearchOptions {
            root: PathBuf::from("/nonexistent/path"),
            ..Default::default()
        },
    );

    assert!(result.is_err());
}

#[test]
fn test_search_invalid_query() {
    let dir = tempdir().unwrap();

    let result = search(
        "invalid::: syntax",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    );

    assert!(result.is_err());
}

#[test]
fn test_search_multiple_files() {
    let dir = tempdir().unwrap();

    for i in 0..5 {
        let file = dir.path().join(format!("file{i}.rs"));
        fs::write(&file, format!("fn func{i}() {{}}")).unwrap();
    }

    let results = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 5);
}

#[test]
fn test_search_empty_result_vec() {
    let dir = tempdir().unwrap();

    let results = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(results.is_empty());
}

#[test]
fn test_search_first_error_short_circuits() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("test.rs");
    fs::write(&file, "fn main() {}").unwrap();

    let options = SearchOptions {
        root: dir.path().to_path_buf(),
        ..Default::default()
    };

    // Create iterator via search_iter, then collect via search
    let iter = rdump::search_iter("ext:rs", options.clone()).unwrap();
    fs::remove_file(&file).unwrap();
    let result: Result<Vec<_>, _> = iter.collect();
    assert!(result.is_err());
}

#[test]
fn test_search_whole_file_match() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("test.rs");
    fs::write(&file, "fn main() {}").unwrap();

    let results = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(
        results
            .first()
            .expect("results has an element at index 0")
            .is_whole_file_match()
    );
}

#[test]
fn test_search_with_matches() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("test.rs");
    fs::write(&file, "fn main() {}").unwrap();

    let results = search(
        "func:main",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(
        !results
            .first()
            .expect("results has an element at index 0")
            .is_whole_file_match()
    );
    assert!(
        !results
            .first()
            .expect("results has an element at index 0")
            .matches
            .is_empty()
    );
}

#[test]
fn test_search_empty_query_with_preset() {
    common::run_in_child_with_env(
        "test_search_empty_query_with_preset",
        || common::setup_preset_project("[presets]\nrust = \"ext:rs\"\n"),
        common::preset_config_env,
        |root| {
            let results = search(
                "",
                SearchOptions {
                    root: root.join("code"),
                    presets: vec!["rust".to_string()],
                    ..Default::default()
                },
            )
            .expect("search with rust preset");

            assert_eq!(results.len(), 1, "rust preset should match only main.rs");
            let first = results.first().expect("one result");
            assert_eq!(
                first.path.file_name().and_then(|name| name.to_str()),
                Some("main.rs"),
                "preset search should match main.rs"
            );
        },
    );
}

#[test]
fn test_search_with_stats_reports_engine_counts() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.rs"), "fn main() {}").unwrap();
    fs::write(dir.path().join("lib.rs"), "fn helper() {}").unwrap();

    let report = search_with_stats(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(report.results.len(), 2);
    assert_eq!(report.stats.matched_files, 2);
    assert!(report.stats.candidate_files >= 2);
}

#[test]
fn test_search_paths_skips_content_materialization() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("main.rs"), "fn main() {}").unwrap();

    let paths = search_paths(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(paths.len(), 1);
    assert!(
        paths
            .first()
            .expect("paths has an element at index 0")
            .ends_with("main.rs")
    );

    let mut iter = search_path_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(iter.remaining(), 1);
    assert_eq!(iter.stats().matched_files, 0);
    assert!(iter.next().unwrap().unwrap().ends_with("main.rs"));
    assert_eq!(iter.stats().matched_files, 1);
}
