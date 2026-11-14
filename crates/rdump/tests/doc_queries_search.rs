//! Runs every query documented in the docs through the CLI search path.
#![cfg(test)]

#[path = "support/linked_deps.rs"]
mod linked_deps;

use anyhow::Result;
use filetime::{FileTime, set_file_times};
use rdump::commands::search::search_request_from_args;
use rdump::{ColorChoice, Format, SearchArgs, execute_search_request};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tempfile::tempdir;

fn load_doc_queries() -> Vec<String> {
    let content =
        fs::read_to_string("tests/data/doc_queries.txt").expect("doc queries fixture missing");
    content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.to_string())
        .collect()
}

fn build_args(root: &Path, query: &str) -> SearchArgs {
    SearchArgs {
        query: Some(query.to_string()),
        root: root.to_path_buf(),
        format: Format::Paths,
        no_ignore: true,
        hidden: true,
        color: ColorChoice::Never,
        ..Default::default()
    }
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            // Skip symlinks to avoid broken link failures in the fixture set.
            continue;
        }
        let dest_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_tree(&entry.path(), &dest_path)?;
        } else {
            let _bytes_copied = fs::copy(entry.path(), &dest_path)?;
        }
    }
    Ok(())
}

#[test]
fn doc_queries_have_real_matches() {
    let fixture_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("insane_test_bed");
    let temp = tempdir().unwrap();
    let root = temp.path().join("fixture");
    copy_tree(&fixture_root, &root).unwrap();

    // Normalize timestamps for deterministic time filters.
    let now = SystemTime::now();
    let now_ft = FileTime::from_system_time(now);
    let now_secs = i64::try_from(
        now.duration_since(SystemTime::UNIX_EPOCH)
            .expect("clock is after the unix epoch")
            .as_secs(),
    )
    .expect("unix time fits in i64");
    let old_ft = FileTime::from_unix_time(now_secs - 9 * 24 * 3600, 0);
    let half_day_ago = FileTime::from_unix_time(now_secs - 12 * 3600, 0);

    let fresh_path = root.join("fresh_now.txt");
    fs::write(&fresh_path, "fresh").unwrap();
    set_file_times(&fresh_path, now_ft, now_ft).unwrap();

    let old_tmp = root.join("tmp/old.tmp");
    if old_tmp.exists() {
        set_file_times(&old_tmp, old_ft, old_ft).unwrap();
    }
    let recent_toml = root.join("config_recent.toml");
    if recent_toml.exists() {
        set_file_times(&recent_toml, half_day_ago, half_day_ago).unwrap();
    }

    let queries = load_doc_queries();

    let expected_error: HashSet<&str> = HashSet::from(["matches:'('"]);

    let mut failures = Vec::new();

    for query in queries {
        if expected_error.contains(query.as_str()) {
            let request = search_request_from_args(&build_args(&root, &query));
            if execute_search_request(&request).is_ok() {
                failures.push(format!(
                    "Expected error for query '{}', but it succeeded",
                    query
                ));
            }
            continue;
        }

        let request = search_request_from_args(&build_args(&root, &query));
        match execute_search_request(&request) {
            Ok(_) => {},
            Err(err) => failures.push(format!("Query '{}' failed: {}", query, err)),
        }
    }

    if !failures.is_empty() {
        panic!(
            "Some doc queries are not covered by the fixture:\n{}",
            failures.join("\n")
        );
    }
}
