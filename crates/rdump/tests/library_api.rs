//! Integration tests for the public `rdump` library API (`search`, `search_iter`, options).
#![cfg(test)]

mod common;

use anyhow::Result;
use rdump::search_iter;
use rdump::{SearchOptions, search};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::{TempDir, tempdir};

// =============================================================================
// Test Fixtures
// =============================================================================

fn create_rust_fixtures() -> Result<TempDir> {
    let dir = tempdir()?;

    fs::write(
        dir.path().join("main.rs"),
        r#"fn main() {
    println!("Hello, world!");
}
"#,
    )?;

    fs::write(
        dir.path().join("lib.rs"),
        r#"pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

pub fn subtract(a: i32, b: i32) -> i32 {
    a - b
}
"#,
    )?;

    let subdir = dir.path().join("src");
    fs::create_dir_all(&subdir)?;
    fs::write(
        subdir.join("utils.rs"),
        r#"pub fn helper() -> String {
    "helper".to_string()
}
"#,
    )?;

    Ok(dir)
}

fn create_multi_lang_fixtures() -> Result<TempDir> {
    let dir = tempdir()?;

    fs::write(
        dir.path().join("script.py"),
        "def main():\n    print('hello')\n",
    )?;
    fs::write(
        dir.path().join("app.js"),
        "function main() {\n  console.log('hello');\n}\n",
    )?;
    fs::write(dir.path().join("lib.rs"), "fn only_rust() {}\n")?;

    Ok(dir)
}

fn write_nested_file(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn create_binary_file(dir: &Path, name: &str) {
    // NUL bytes make the file binary for rdump's content sniffing.
    let data = vec![0u8; 16];
    fs::write(dir.join(name), data).unwrap();
}

// =============================================================================
// Basic Search Tests
// =============================================================================

#[test]
fn test_basic_extension_search() {
    let dir = create_rust_fixtures().unwrap();

    let results = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 3, "expected three rust files");
    assert!(results.iter().all(|r| r.path.extension().unwrap() == "rs"));
}

#[test]
fn test_search_with_no_results() {
    let dir = create_rust_fixtures().unwrap();

    let results = search(
        "ext:py",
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
            root: PathBuf::from("/nonexistent/path/that/does/not/exist"),
            ..Default::default()
        },
    );

    assert!(result.is_err());
}

#[test]
fn test_invalid_query_syntax() {
    let dir = tempdir().unwrap();

    let result = search(
        "invalid((syntax",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    );

    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(err.contains("parse") || err.contains("syntax") || err.contains("unexpected"));
}

// =============================================================================
// Semantic Search Tests
// =============================================================================

#[test]
fn test_function_predicate() {
    let dir = create_rust_fixtures().unwrap();

    let results = search(
        "func:main",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(
        results
            .first()
            .expect("results has an element at index 0")
            .path
            .file_name()
            .unwrap(),
        "main.rs"
    );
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

    let m = results
        .first()
        .expect("results has an element at index 0")
        .matches
        .first()
        .expect("matches has an element at index 0");
    assert!(m.byte_range.end > m.byte_range.start);
}

#[test]
fn test_function_predicate_multiple_matches() {
    let dir = create_rust_fixtures().unwrap();

    let results = search(
        "func:add | func:subtract",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(
        results
            .first()
            .expect("results has an element at index 0")
            .path
            .file_name()
            .unwrap(),
        "lib.rs"
    );
    assert_eq!(
        results
            .first()
            .expect("results has an element at index 0")
            .matches
            .len(),
        2
    );
}

// =============================================================================
// Compound Query Tests
// =============================================================================

#[test]
fn test_and_query() {
    let dir = create_rust_fixtures().unwrap();

    let results = search(
        "ext:rs & func:main",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(
        results
            .first()
            .expect("results has an element at index 0")
            .path
            .file_name()
            .unwrap(),
        "main.rs"
    );
}

#[test]
fn test_or_query() {
    let dir = create_multi_lang_fixtures().unwrap();

    let results = search(
        "ext:py | ext:js",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 2);
    let extensions: Vec<_> = results
        .iter()
        .map(|r| r.path.extension().unwrap().to_str().unwrap().to_string())
        .collect();
    assert!(extensions.contains(&"py".to_string()));
    assert!(extensions.contains(&"js".to_string()));
}

#[test]
fn test_not_query() {
    let dir = create_multi_lang_fixtures().unwrap();

    let results = search(
        "!ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 2);
    for result in &results {
        assert_ne!(result.path.extension().unwrap(), "rs");
    }
}

#[test]
fn test_complex_compound_query() {
    let dir = create_rust_fixtures().unwrap();

    let results = search(
        "ext:rs & (contains:\"Hello\" | func:add)",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    let names: Vec<_> = results
        .iter()
        .map(|r| r.path.file_name().unwrap().to_str().unwrap())
        .collect();
    assert!(names.contains(&"main.rs"));
    assert!(names.contains(&"lib.rs"));
}

// =============================================================================
// Whole-File Match Tests
// =============================================================================

#[test]
fn test_whole_file_match() {
    let dir = create_rust_fixtures().unwrap();

    let results = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    for result in &results {
        assert!(result.is_whole_file_match());
        assert!(result.matches.is_empty());
        assert!(!result.content.is_empty());
    }
}

#[test]
fn test_whole_file_match_content_available() {
    let dir = tempdir().unwrap();
    let content = "fn specific_content() { 42 }";
    fs::write(dir.path().join("test.rs"), content).unwrap();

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
            .is_whole_file_match()
    );
    assert_eq!(
        results
            .first()
            .expect("results has an element at index 0")
            .content,
        content
    );
}

// =============================================================================
// Match Struct Tests
// =============================================================================

#[test]
fn test_match_line_numbers_are_one_indexed() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("test.rs"),
        "// line 1\n// line 2\nfn target() {}\n// line 4\n",
    )
    .unwrap();

    let results = search(
        "func:target",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 1);
    let m = results
        .first()
        .expect("results has an element at index 0")
        .matches
        .first()
        .expect("matches has an element at index 0");
    assert_eq!(m.start_line, 3);
    assert_eq!(m.end_line, 3);
}

#[test]
fn test_match_multiline() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("test.rs"),
        r#"fn multiline(
    arg1: i32,
    arg2: i32,
) -> i32 {
    arg1 + arg2
}"#,
    )
    .unwrap();

    let results = search(
        "func:multiline",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 1);
    let m = results
        .first()
        .expect("results has an element at index 0")
        .matches
        .first()
        .expect("matches has an element at index 0");
    assert_eq!(m.start_line, 1);
    assert!(m.end_line >= m.start_line);
    let line_count = m.line_count();
    assert!(line_count >= 1);
    assert!(
        results
            .first()
            .expect("results has an element at index 0")
            .content
            .contains("arg2")
    );
}

#[test]
fn test_match_byte_range() {
    let dir = tempdir().unwrap();
    let content = "fn foo() {}";
    fs::write(dir.path().join("test.rs"), content).unwrap();

    let results = search(
        "func:foo",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    let m = results
        .first()
        .expect("results has an element at index 0")
        .matches
        .first()
        .expect("matches has an element at index 0");
    assert_eq!(
        content.get(m.byte_range.clone()),
        Some(m.text.as_str()),
        "match byte range should select the matched text"
    );
}

// =============================================================================
// SearchResult Helper Method Tests
// =============================================================================

#[test]
fn test_matched_lines_helper() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("test.rs"),
        "fn a() {}\nfn b() {}\nfn c() {}\n",
    )
    .unwrap();

    let results = search(
        "func:a | func:b | func:c",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    let lines = results
        .first()
        .expect("results has an element at index 0")
        .matched_lines();
    assert_eq!(lines, vec![1, 2, 3]);
}

#[test]
fn test_match_count_helper() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("test.rs"),
        "fn a() {}\nfn b() {}\nfn c() {}\n",
    )
    .unwrap();

    let results = search(
        "func:a | func:b",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(
        results
            .first()
            .expect("results has an element at index 0")
            .match_count(),
        2
    );
}

// =============================================================================
// Empty Query Tests
// =============================================================================

#[test]
fn test_empty_query_with_preset() {
    common::run_in_child_with_env(
        "test_empty_query_with_preset",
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
                first.path.extension().and_then(|ext| ext.to_str()),
                Some("rs"),
                "preset result should be a Rust file"
            );
        },
    );
}

// =============================================================================
// Streaming Iterator Tests
// =============================================================================

#[test]
fn test_search_iter_basic() {
    let dir = create_rust_fixtures().unwrap();

    let iter = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    let results: Vec<_> = iter.collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(results.len(), 3);
}

#[test]
fn test_search_iter_early_termination() {
    let dir = tempdir().unwrap();
    for i in 0..50 {
        fs::write(dir.path().join(format!("file{i}.rs")), "fn main() {}").unwrap();
    }

    let iter = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    let first_five: Vec<_> = iter.take(5).collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(first_five.len(), 5);
}

#[test]
fn test_search_iter_size_hint() {
    let dir = create_rust_fixtures().unwrap();
    let iter = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    let (lower, upper) = iter.size_hint();
    assert_eq!(lower, 0);
    assert_eq!(upper, Some(3));
}

#[test]
fn test_search_iter_remaining() {
    let dir = create_rust_fixtures().unwrap();
    let mut iter = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(iter.remaining(), 3);
    let _first = iter.next();
    assert_eq!(iter.remaining(), 2);
    let _second = iter.next();
    assert_eq!(iter.remaining(), 1);
    let _third = iter.next();
    assert_eq!(iter.remaining(), 0);
}

#[test]
fn test_search_iter_skip_errors() {
    let dir = tempdir().unwrap();
    let ok = dir.path().join("good.rs");
    let stale = dir.path().join("stale.rs");
    fs::write(&ok, "fn main() {}").unwrap();
    fs::write(&stale, "fn stale() {}").unwrap();

    let iter = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    fs::remove_file(stale).unwrap();
    let results: Vec<_> = iter.filter_map(Result::ok).collect();
    assert_eq!(results.len(), 1);
    assert_eq!(
        results
            .first()
            .expect("results has an element at index 0")
            .path,
        ok
    );
}

// =============================================================================
// SearchOptions Field Tests
// =============================================================================

#[test]
fn test_max_depth_option() {
    let dir = tempdir().unwrap();
    write_nested_file(dir.path(), "level1.rs", "fn l1() {}");
    write_nested_file(dir.path(), "sub/level2.rs", "fn l2() {}");
    write_nested_file(dir.path(), "sub/sub/level3.rs", "fn l3() {}");

    let results = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            max_depth: Some(1),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(
        results
            .first()
            .expect("results has an element at index 0")
            .path
            .file_name()
            .unwrap(),
        "level1.rs"
    );
}

#[test]
fn test_hidden_files_option() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("visible.rs"), "fn main() {}").unwrap();
    fs::write(dir.path().join(".hidden.rs"), "fn hidden() {}").unwrap();

    let visible_only = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(visible_only.len(), 1);

    let include_hidden = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            hidden: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(include_hidden.len(), 2);
}

#[test]
fn test_no_ignore_option() {
    let dir = tempdir().unwrap();
    let _git_init = Command::new("git")
        .arg("init")
        .current_dir(dir.path())
        .output()
        .unwrap();
    fs::write(dir.path().join(".gitignore"), "*.rs\n").unwrap();
    fs::write(dir.path().join("ignored.rs"), "fn ignored() {}").unwrap();

    let default_res = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(default_res.is_empty());

    let no_ignore_res = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            no_ignore: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(no_ignore_res.len(), 1);
}

#[test]
fn test_presets_option() {
    common::run_in_child_with_env(
        "test_presets_option",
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
            .expect("search with presets option");

            assert_eq!(results.len(), 1, "rust preset should match only main.rs");
        },
    );
}

#[test]
fn test_multiple_presets() {
    common::run_in_child_with_env(
        "test_multiple_presets",
        || {
            common::setup_preset_project(
                "[presets]\nrust = \"ext:rs\"\nhas_main = \"contains:main\"\n",
            )
        },
        common::preset_config_env,
        |root| {
            let results = search(
                "",
                SearchOptions {
                    root: root.join("code"),
                    presets: vec!["rust".to_string(), "has_main".to_string()],
                    ..Default::default()
                },
            )
            .expect("search with two presets");

            assert_eq!(results.len(), 1, "both presets should match only main.rs");
            let first = results.first().expect("one result");
            assert_eq!(
                first.path.file_name().and_then(|name| name.to_str()),
                Some("main.rs"),
                "combined presets should match main.rs"
            );
        },
    );
}

#[test]
fn test_custom_root() {
    let dir = tempdir().unwrap();
    let nested = dir.path().join("nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("inner.rs"), "fn inner() {}").unwrap();
    fs::write(dir.path().join("outer.rs"), "fn outer() {}").unwrap();

    let results = search(
        "ext:rs",
        SearchOptions {
            root: nested.clone(),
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
            .ends_with("inner.rs")
    );
}

// =============================================================================
// Edge Case Tests
// =============================================================================

#[test]
fn test_unicode_in_file_content() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("emoji.rs"),
        "fn smile() { println!(\"😄\"); }",
    )
    .unwrap();

    let results = search(
        r#"contains:"😄""#,
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 1);
}

#[test]
fn test_unicode_in_file_path() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("unicodé.rs");
    fs::write(&file, "fn unicode_name() {}").unwrap();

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
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("unicod")
    );
}

#[test]
fn test_empty_file() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("empty.rs"), "").unwrap();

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
            .content
            .is_empty()
    );
}

#[test]
fn test_very_long_lines() {
    let dir = tempdir().unwrap();
    let long_line = "a".repeat(50_000);
    fs::write(
        dir.path().join("long.rs"),
        format!("fn long() {{ {long_line} }}"),
    )
    .unwrap();

    let results = search(
        "contains:aaaa",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(results.len(), 1);
}

#[test]
fn test_symlinks_not_followed_by_default() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let root = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let outside_file = outside.path().join("external.txt");
        fs::write(&outside_file, "external").unwrap();
        let inside_file = root.path().join("inside.txt");
        fs::write(&inside_file, "inside").unwrap();

        let link_path = root.path().join("link.txt");
        symlink(&outside_file, &link_path).unwrap();

        let results = search(
            "ext:txt",
            SearchOptions {
                root: root.path().to_path_buf(),
                ..Default::default()
            },
        )
        .unwrap();

        let names: Vec<_> = results
            .iter()
            .map(|r| r.path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(results.len(), 1);
        assert!(names.contains(&"inside.txt".to_string()));
    }
}

#[test]
fn test_binary_file_detection() {
    let dir = tempdir().unwrap();
    create_binary_file(dir.path(), "data.bin");

    let mut iter = search_iter(
        "ext:bin",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    let first = iter.next().expect("expected an item");
    let result = first.unwrap();
    assert_eq!(
        result.content_state,
        rdump::ContentState::Skipped {
            reason: rdump::ContentSkipReason::Binary
        }
    );
    assert!(result.content.is_empty());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|diag| diag.message.to_lowercase().contains("binary"))
    );
}

#[test]
fn test_results_can_be_accessed_after_tempdir_dropped() {
    let dir = tempdir().unwrap();
    let file_path = dir.path().join("keep.rs");
    fs::write(&file_path, "fn keep() {}").unwrap();

    let results = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    drop(dir);
    assert!(!file_path.exists());
    assert!(
        !results
            .first()
            .expect("results has an element at index 0")
            .content
            .is_empty()
    );
}
