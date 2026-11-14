//! Integration tests for the streaming `rdump::search_iter` API.
#![cfg(test)]

mod common;

use rdump::{SearchOptions, search_iter};
use std::fs;
use std::path::PathBuf;
use tempfile::tempdir;

#[test]
fn test_search_iter_basic() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("test.rs");
    fs::write(&file, "fn main() {}").unwrap();

    let results: Vec<_> = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap()
    .collect::<Result<Vec<_>, _>>()
    .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(
        results
            .first()
            .expect("results has an element at index 0")
            .path
            .file_name()
            .unwrap(),
        "test.rs"
    );
}

#[test]
fn test_search_iter_early_termination() {
    let dir = tempdir().unwrap();
    for i in 0..10 {
        fs::write(
            dir.path().join(format!("file{i}.rs")),
            format!("fn func{i}() {{}}"),
        )
        .unwrap();
    }

    let results: Vec<_> = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap()
    .take(3)
    .collect::<Result<Vec<_>, _>>()
    .unwrap();

    assert_eq!(results.len(), 3);
}

#[test]
fn test_search_iter_invalid_query() {
    let dir = tempdir().unwrap();

    let result = search_iter(
        "invalid::: query syntax",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    );

    assert!(result.is_err());
}

#[test]
fn test_search_iter_nonexistent_root() {
    let result = search_iter(
        "ext:rs",
        SearchOptions {
            root: PathBuf::from("/definitely/missing/path"),
            ..Default::default()
        },
    );

    assert!(result.is_err());
}

#[test]
fn test_search_iter_unknown_preset() {
    let dir = tempdir().unwrap();

    let result = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            presets: vec!["nonexistent_preset".to_string()],
            ..Default::default()
        },
    );

    assert!(result.is_err());
}

#[test]
fn test_search_iter_empty_query_uses_presets() {
    common::run_in_child_with_env(
        "test_search_iter_empty_query_uses_presets",
        || common::setup_preset_project("[presets]\nrust = \"ext:rs\"\n"),
        common::preset_config_env,
        |root| {
            let results: Vec<_> = search_iter(
                "",
                SearchOptions {
                    root: root.join("code"),
                    presets: vec!["rust".to_string()],
                    ..Default::default()
                },
            )
            .expect("start preset search iterator")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect preset search results");

            assert_eq!(results.len(), 1, "rust preset should match only main.rs");
            let first = results.first().expect("one result");
            assert_eq!(
                first.path.file_name().and_then(|name| name.to_str()),
                Some("main.rs"),
                "preset iterator should yield main.rs"
            );
        },
    );
}

#[test]
fn test_search_iter_skip_errors() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("test.rs");
    fs::write(&file, "fn main() {}").unwrap();

    let iter = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    fs::remove_file(&file).unwrap();

    let results: Vec<_> = iter.filter_map(Result::ok).collect();
    assert_eq!(results.len(), 0);
}

#[test]
fn test_search_iter_count_only() {
    let dir = tempdir().unwrap();
    for i in 0..5 {
        fs::write(
            dir.path().join(format!("file{i}.rs")),
            format!("fn func{i}() {{}}"),
        )
        .unwrap();
    }

    let count = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap()
    .filter_map(Result::ok)
    .count();

    assert_eq!(count, 5);
}
