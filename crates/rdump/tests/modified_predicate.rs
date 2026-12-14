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

use filetime::FileTime;
use jiff::{civil, tz::TimeZone};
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
fn local_noon(year: i16, month: i8, day: i8) -> SystemTime {
    let noon = civil::Date::new(year, month, day)
        .expect("valid date")
        .at(12, 0, 0, 0);
    let zoned = TimeZone::system()
        .to_ambiguous_zoned(noon)
        .unambiguous()
        .expect("unambiguous local noon");
    SystemTime::from(zoned.timestamp())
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

/// The instant `seconds` after the Unix epoch.
fn unix(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

/// `rdump search` with `TZ` set for the child, so local time does not depend on the host.
fn search_in_zone(root: &Path, zone: &str, args: &[&str]) -> assert_cmd::assert::Assert {
    isolated::rdump()
        .current_dir(root)
        .env("TZ", zone)
        .arg("search")
        .args(args)
        .assert()
}

#[test]
fn a_dst_transition_day_resolves_in_the_named_zone() {
    let dir = tempdir().expect("create temp dir");
    // Noon EDT on 2024-03-10, the spring-forward day in New York, and noon EST the day before.
    touch(&dir.path().join("on_day.txt"), unix(1_710_086_400));
    touch(&dir.path().join("day_before.txt"), unix(1_710_003_600));
    let _on_day = search_in_zone(
        dir.path(),
        "America/New_York",
        &["--format", "paths", "modified:2024-03-10"],
    )
    .success()
    .stdout(predicate::str::contains("on_day.txt"))
    .stdout(predicate::str::contains("day_before.txt").not());
    // 02:30 never happened that day, so the value is not a valid local time.
    let _in_gap = search_in_zone(
        dir.path(),
        "America/New_York",
        &["--format", "paths", "modified:\"2024-03-10 02:30:00\""],
    )
    .code(2)
    .stderr(predicate::str::contains(
        "invalid date format: '2024-03-10 02:30:00'",
    ));
}

#[test]
fn invalid_calendar_dates_are_query_validation_errors() {
    let dir = setup_relative_fixture();
    for value in ["2024-02-30", "2023-02-29", "2024-13-01"] {
        let _assert = search(dir.path(), &format!("modified:{value}"))
            .code(2)
            .stderr(predicate::str::contains(format!(
                "invalid date format: '{value}'"
            )));
    }
}

#[test]
fn find_times_are_shown_in_the_named_zone() {
    let dir = tempdir().expect("create temp dir");
    // 2024-03-10T07:00:00Z, the first second of EDT in New York.
    touch(&dir.path().join("a.txt"), unix(1_710_054_000));
    for (format, expected) in [
        ("local", "Mar 10 03:00"),
        ("utc", "2024-03-10 07:00:00 UTC"),
        ("iso", "2024-03-10T03:00:00-04:00"),
        ("unix", "1710054000"),
    ] {
        let _assert = search_in_zone(
            dir.path(),
            "America/New_York",
            &["--format", "find", "--time-format", format, "ext:txt"],
        )
        .success()
        .stdout(predicate::str::contains(format!(" {expected} ")));
    }
}

#[test]
fn find_times_far_in_the_future_are_formatted() {
    let dir = tempdir().expect("create temp dir");
    // 2200-01-01T00:00:00Z: APFS (nanoseconds in an i64) stops at 2262, ext4 at 2446.
    touch(&dir.path().join("a.txt"), unix(7_258_118_400));
    let _assert = search_in_zone(
        dir.path(),
        "UTC",
        &["--format", "find", "--time-format", "utc", "ext:txt"],
    )
    .success()
    .stdout(predicate::str::contains(" 2200-01-01 00:00:00 UTC "));
}

#[test]
fn an_unknown_time_zone_falls_back_to_utc() {
    // Like the C library (`TZ=Nowhere/Fake date`), not the host's `/etc/localtime`.
    let dir = tempdir().expect("create temp dir");
    touch(&dir.path().join("a.txt"), unix(1_710_054_000));
    let _assert = search_in_zone(
        dir.path(),
        "Nowhere/Fake",
        &["--format", "find", "--time-format", "local", "ext:txt"],
    )
    .success()
    .stdout(predicate::str::contains(" Mar 10 07:00 "));
}
