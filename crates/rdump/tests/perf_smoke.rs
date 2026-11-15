//! Ignored performance smoke harnesses for metadata, semantic, mixed, and path workloads.
//!
//! Run with `cargo test -p rdump --test perf_smoke -- --ignored`; budgets come from the
//! `RDUMP_PERF_*_MAX_MS` environment variables (CI `perf-review` job).

#[path = "support/linked_deps.rs"]
mod linked_deps;

use rdump::{SearchOptions, search, search_paths};
use std::fs;
use std::time::Instant;
use tempfile::tempdir;

fn build_fixture(file_count: usize) -> std::io::Result<tempfile::TempDir> {
    let dir = tempdir()?;

    for index in 0..file_count {
        let path = dir.path().join(format!("file{index}.rs"));
        fs::write(
            path,
            format!(
                r#"
pub struct User{index} {{
    id: usize,
}}

impl User{index} {{
    pub fn new() -> Self {{
        println!("user {index}");
        Self {{ id: {index} }}
    }}
}}
"#
            ),
        )?;
    }

    Ok(dir)
}

fn build_large_fixture(
    file_count: usize,
    bytes_per_file: usize,
) -> std::io::Result<tempfile::TempDir> {
    let dir = tempdir()?;
    let payload = "x".repeat(bytes_per_file.max(1));

    for index in 0..file_count {
        let path = dir.path().join(format!("large{index}.rs"));
        fs::write(
            path,
            format!("pub fn item_{index}() -> &'static str {{ \"{payload}\" }}\n"),
        )?;
    }

    Ok(dir)
}

/// Report a measured workload to the CI log and check it against the optional
/// `env_key` budget (milliseconds). An absent variable means no budget is enforced.
fn report_and_check_budget(
    label: &str,
    count: usize,
    env_key: &str,
    elapsed_ms: u128,
) -> Result<(), String> {
    report_timing(label, count, elapsed_ms);
    let Ok(value) = std::env::var(env_key) else {
        return Ok(());
    };
    let threshold = value
        .parse::<u128>()
        .map_err(|err| format!("{env_key}={value:?} is not a millisecond count: {err}"))?;
    if elapsed_ms <= threshold {
        Ok(())
    } else {
        Err(format!(
            "{env_key} exceeded: {label} elapsed={elapsed_ms} threshold={threshold}"
        ))
    }
}

#[expect(
    clippy::print_stderr,
    reason = "perf harness publishes measured timings to the CI perf-review log"
)]
fn report_timing(label: &str, count: usize, elapsed_ms: u128) {
    eprintln!("{label}: files={count} elapsed_ms={elapsed_ms}");
}

#[test]
#[ignore = "perf harness"]
fn perf_metadata_only_query() {
    let dir = build_fixture(250).expect("build perf fixture");
    let started = Instant::now();
    let results = search(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    // A regression that matches nothing would otherwise look like a speed-up.
    assert_eq!(results.len(), 250, "unexpected result count");
    report_and_check_budget(
        "metadata_only",
        results.len(),
        "RDUMP_PERF_METADATA_MAX_MS",
        started.elapsed().as_millis(),
    )
    .expect("perf budget");
}

#[test]
#[ignore = "perf harness"]
fn perf_semantic_only_query() {
    let dir = build_fixture(250).expect("build perf fixture");
    let started = Instant::now();
    let results = search(
        "func:new",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    // A regression that matches nothing would otherwise look like a speed-up.
    assert_eq!(results.len(), 250, "unexpected result count");
    report_and_check_budget(
        "semantic_only",
        results.len(),
        "RDUMP_PERF_SEMANTIC_MAX_MS",
        started.elapsed().as_millis(),
    )
    .expect("perf budget");
}

#[test]
#[ignore = "perf harness"]
fn perf_mixed_query() {
    let dir = build_fixture(250).expect("build perf fixture");
    let started = Instant::now();
    let results = search(
        "ext:rs & contains:println & func:new",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    // A regression that matches nothing would otherwise look like a speed-up.
    assert_eq!(results.len(), 250, "unexpected result count");
    report_and_check_budget(
        "mixed_query",
        results.len(),
        "RDUMP_PERF_MIXED_MAX_MS",
        started.elapsed().as_millis(),
    )
    .expect("perf budget");
}

#[test]
#[ignore = "perf harness"]
fn perf_path_only_query() {
    let dir = build_fixture(250).expect("build perf fixture");
    let started = Instant::now();
    let paths = search_paths(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    // A regression that matches nothing would otherwise look like a speed-up.
    assert_eq!(paths.len(), 250, "unexpected result count");
    report_and_check_budget(
        "path_only",
        paths.len(),
        "RDUMP_PERF_PATH_MAX_MS",
        started.elapsed().as_millis(),
    )
    .expect("perf budget");
}

#[test]
#[ignore = "scale harness"]
fn synthetic_large_repo_summary() {
    let dir = build_large_fixture(2_000, 512).expect("build large perf fixture");
    let started = Instant::now();
    let results = search(
        "ext:rs & func:item_1999",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    // A regression that matches nothing would otherwise look like a speed-up.
    assert_eq!(results.len(), 1, "unexpected result count");
    report_and_check_budget(
        "large_repo_summary",
        results.len(),
        "RDUMP_PERF_LARGE_SUMMARY_MAX_MS",
        started.elapsed().as_millis(),
    )
    .expect("perf budget");
}

#[test]
#[ignore = "scale harness"]
fn synthetic_large_repo_path_only() {
    let dir = build_large_fixture(5_000, 64).expect("build large perf fixture");
    let started = Instant::now();
    let paths = search_paths(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .unwrap();

    // A regression that matches nothing would otherwise look like a speed-up.
    assert_eq!(paths.len(), 5000, "unexpected result count");
    report_and_check_budget(
        "large_repo_path_only",
        paths.len(),
        "RDUMP_PERF_LARGE_PATH_MAX_MS",
        started.elapsed().as_millis(),
    )
    .expect("perf budget");
}
