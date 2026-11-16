//! CLI integration tests for the `modified:` time predicate.
//!
//! Fixtures get explicit modification times far from every threshold (hours and days, not
//! seconds), so the tests neither sleep nor depend on scheduler latency, local midnight, or
//! the host timezone.

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

use chrono::{Local, NaiveDate, TimeZone};
use filetime::FileTime;
use predicates::prelude::*;
use std::fs::File;
use std::path::Path;
use std::time::{Duration, SystemTime};
use tempfile::tempdir;

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[expect(
    clippy::expect_used,
    reason = "test fixture helper; a setup failure should abort the test"
)]
fn touch(path: &Path, modified: SystemTime) {
    drop(File::create(path).expect("create fixture"));
    filetime::set_file_mtime(path, FileTime::from_system_time(modified)).expect("set mtime");
}

/// `old.txt` was modified ten days ago and `recent.txt` one hour ago.
#[expect(
    clippy::expect_used,
    reason = "test fixture helper; a setup failure should abort the test"
)]
fn setup_relative_fixture() -> tempfile::TempDir {
    let dir = tempdir().expect("create temp dir");
    let now = SystemTime::now();
    touch(&dir.path().join("old.txt"), now - 10 * DAY);
    touch(&dir.path().join("recent.txt"), now - HOUR);
    dir
}

/// Noon local time on `date`, far from any day boundary in every timezone offset.
#[expect(
    clippy::expect_used,
    reason = "test fixture helper; a setup failure should abort the test"
)]
fn local_noon(year: i32, month: u32, day: u32) -> SystemTime {
    let noon = NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|date| date.and_hms_opt(12, 0, 0))
        .expect("valid date");
    Local
        .from_local_datetime(&noon)
        .single()
        .expect("unambiguous local noon")
        .into()
}

fn search(root: &Path, query: &str) -> assert_cmd::assert::Assert {
    isolated::rdump()
        .current_dir(root)
        .args(["search", "--format", "paths", query])
        .assert()
}

#[test]
fn test_modified_after() {
    let dir = setup_relative_fixture();
    let _assert = search(dir.path(), "modified:>1d")
        .success()
        .stdout(predicate::str::contains("recent.txt"))
        .stdout(predicate::str::contains("old.txt").not());
}

#[test]
fn test_modified_before() {
    let dir = setup_relative_fixture();
    let _assert = search(dir.path(), "modified:<1d")
        .success()
        .stdout(predicate::str::contains("old.txt"))
        .stdout(predicate::str::contains("recent.txt").not());
}

#[test]
fn test_modified_exact_date() {
    let dir = tempdir().expect("create temp dir");
    touch(&dir.path().join("on_day.txt"), local_noon(2024, 3, 15));
    touch(&dir.path().join("other_day.txt"), local_noon(2024, 3, 10));
    let _assert = search(dir.path(), "modified:2024-03-15")
        .success()
        .stdout(predicate::str::contains("on_day.txt"))
        .stdout(predicate::str::contains("other_day.txt").not());
}

#[test]
fn test_invalid_date_format() {
    let dir = setup_relative_fixture();
    let _assert = search(dir.path(), "modified:invalid-date")
        .failure()
        .stderr(predicate::str::contains("invalid date format"));
}
