//! Ignored performance smoke harnesses for metadata, semantic, mixed, and path workloads.
//!
//! Run with `cargo test -p rdump --test perf_smoke -- --ignored`; each workload
//! runs once untimed and then five times; the median is checked against the
//! `RDUMP_PERF_*_MAX_MS` budget when that variable is set (CI `perf-review` job).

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

/// Untimed warm-up runs before measurement (page cache, lazy grammar/regex init).
const WARMUP_RUNS: usize = 1;
/// Timed samples per workload; the median is checked against the budget.
const SAMPLES: usize = 5;

/// Run `workload` once untimed, then [`SAMPLES`] times, and check the median elapsed
/// milliseconds against the optional `env_key` budget. An absent variable means no budget
/// is enforced (local runs only print timings). Every sample must return `expected`
/// results, so a regression that matches nothing cannot look like a speed-up.
#[expect(
    clippy::expect_used,
    reason = "perf harness: an exceeded budget must fail the test with its message"
)]
fn measure(label: &str, env_key: &str, expected: usize, workload: impl Fn() -> usize) {
    for _ in 0..WARMUP_RUNS {
        assert_eq!(
            workload(),
            expected,
            "{label}: unexpected result count (warm-up)"
        );
    }
    let mut samples: Vec<u128> = (0..SAMPLES)
        .map(|_| {
            let started = Instant::now();
            let count = workload();
            let elapsed = started.elapsed().as_millis();
            assert_eq!(count, expected, "{label}: unexpected result count");
            elapsed
        })
        .collect();
    samples.sort_unstable();
    let median = samples.get(SAMPLES / 2).copied().unwrap_or_default();
    let min = samples.first().copied().unwrap_or_default();
    let max = samples.last().copied().unwrap_or_default();
    report_timing(label, expected, median, min, max);
    check_budget(label, env_key, median).expect("perf budget");
}

/// Compare a median against the optional `env_key` budget (milliseconds).
fn check_budget(label: &str, env_key: &str, median_ms: u128) -> Result<(), String> {
    let Ok(value) = std::env::var(env_key) else {
        return Ok(());
    };
    let threshold = value
        .parse::<u128>()
        .map_err(|err| format!("{env_key}={value:?} is not a millisecond count: {err}"))?;
    if median_ms <= threshold {
        Ok(())
    } else {
        // libtest names each test's thread after the test.
        let test = std::thread::current()
            .name()
            .unwrap_or("<test name>")
            .to_owned();
        Err(format!(
            "{env_key} exceeded: {label} median_ms={median_ms} threshold={threshold}; reproduce with \
             `{env_key}={threshold} cargo test --locked --release -p rdump --test perf_smoke -- \
             --ignored --test-threads=1 --exact {test}`"
        ))
    }
}

#[expect(
    clippy::print_stderr,
    reason = "perf harness publishes measured timings to the CI perf-review log"
)]
fn report_timing(label: &str, count: usize, median_ms: u128, min_ms: u128, max_ms: u128) {
    eprintln!(
        "{label}: results={count} samples={SAMPLES} median_ms={median_ms} min_ms={min_ms} max_ms={max_ms}"
    );
}

#[test]
#[ignore = "perf harness"]
fn perf_metadata_only_query() {
    let dir = build_fixture(250).expect("build perf fixture");
    measure("metadata_only", "RDUMP_PERF_METADATA_MAX_MS", 250, || {
        search(
            "ext:rs",
            SearchOptions {
                root: dir.path().to_path_buf(),
                ..Default::default()
            },
        )
        .expect("search")
        .len()
    });
}

#[test]
#[ignore = "perf harness"]
fn perf_semantic_only_query() {
    let dir = build_fixture(250).expect("build perf fixture");
    measure("semantic_only", "RDUMP_PERF_SEMANTIC_MAX_MS", 250, || {
        search(
            "func:new",
            SearchOptions {
                root: dir.path().to_path_buf(),
                ..Default::default()
            },
        )
        .expect("search")
        .len()
    });
}

#[test]
#[ignore = "perf harness"]
fn perf_mixed_query() {
    let dir = build_fixture(250).expect("build perf fixture");
    measure("mixed_query", "RDUMP_PERF_MIXED_MAX_MS", 250, || {
        search(
            "ext:rs & contains:println & func:new",
            SearchOptions {
                root: dir.path().to_path_buf(),
                ..Default::default()
            },
        )
        .expect("search")
        .len()
    });
}

#[test]
#[ignore = "perf harness"]
fn perf_path_only_query() {
    let dir = build_fixture(250).expect("build perf fixture");
    measure("path_only", "RDUMP_PERF_PATH_MAX_MS", 250, || {
        search_paths(
            "ext:rs",
            SearchOptions {
                root: dir.path().to_path_buf(),
                ..Default::default()
            },
        )
        .expect("search")
        .len()
    });
}

#[test]
#[ignore = "scale harness"]
fn synthetic_large_repo_summary() {
    let dir = build_large_fixture(2_000, 512).expect("build perf fixture");
    measure(
        "large_repo_summary",
        "RDUMP_PERF_LARGE_SUMMARY_MAX_MS",
        1,
        || {
            search(
                "ext:rs & func:item_1999",
                SearchOptions {
                    root: dir.path().to_path_buf(),
                    ..Default::default()
                },
            )
            .expect("search")
            .len()
        },
    );
}

#[test]
#[ignore = "scale harness"]
fn synthetic_large_repo_path_only() {
    let dir = build_large_fixture(5_000, 64).expect("build perf fixture");
    measure(
        "large_repo_path_only",
        "RDUMP_PERF_LARGE_PATH_MAX_MS",
        5000,
        || {
            search_paths(
                "ext:rs",
                SearchOptions {
                    root: dir.path().to_path_buf(),
                    ..Default::default()
                },
            )
            .expect("search")
            .len()
        },
    );
}
