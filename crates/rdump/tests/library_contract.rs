//! Library-API contract tests from the fifth Rust-OE audit (downstream-consumer findings):
//! errors stay informative through `{err}`, paging cannot loop on `max_results: 0`, the
//! async collector honors `error_mode` like the sync one, and discovery gaps are never
//! reported as a full success (API-8, CLI-2, INPUT-7).

#[path = "support/linked_deps.rs"]
mod linked_deps;

use rdump::contracts::{ErrorCode, LimitValue, Limits, SearchRequest, SearchStatus};
use rdump::request::{SearchRequestPager, classify_error, execute_search_request};
use rdump::{SearchOptions, SearchRuntime};
use std::path::Path;

fn request(root: &Path, query: &str) -> SearchRequest {
    SearchRequest {
        query: query.to_string(),
        root: Some(root.display().to_string()),
        ..Default::default()
    }
}

/// A missing root used to display as just "invalid request": `{err}` must carry the
/// actual problem, and the class must still be explicit.
#[test]
fn classified_errors_keep_their_message_in_display() {
    let missing = Path::new("/nonexistent/rdump-library-contract");
    let err = rdump::search(
        "ext:rs",
        SearchOptions {
            root: missing.to_path_buf(),
            ..Default::default()
        },
    )
    .expect_err("missing root");
    let shown = format!("{err}");
    assert!(
        shown.contains("rdump-library-contract"),
        "`{{err}}` must name the root: {shown}"
    );
    assert_ne!(shown, "invalid request");
    assert_eq!(
        rdump::request::explicit_error_code(&err),
        Some(ErrorCode::InvalidRequest)
    );
    assert!(
        err.chain().any(|cause| cause.is::<std::io::Error>()),
        "the io::Error cause stays reachable: {err:#}"
    );
    // Eighth-pass audit (API error messages): the context ended in a period, so the
    // chain read "… is not accessible.: No such file or directory".
    assert!(!format!("{err:#}").contains(".:"), "{err:#}");
}

/// `max_results: 0` returned empty pages with `next_offset: Some(0)` forever.
#[test]
fn zero_max_results_is_an_invalid_request() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("a.txt"), "x").expect("fixture");
    let mut zero = request(temp.path(), "ext:txt");
    zero.limits = Some(Limits {
        max_results: LimitValue::Value(0),
        ..Default::default()
    });
    let err = execute_search_request(&zero).expect_err("max_results 0 cannot make progress");
    assert_eq!(
        classify_error(&err).code,
        ErrorCode::InvalidRequest,
        "{err:#}"
    );
    assert!(SearchRequestPager::with_runtime(SearchRuntime::real_fs(), &zero, "s", None).is_err());
    // One is fine.
    zero.limits = Some(Limits {
        max_results: LimitValue::Value(1),
        ..Default::default()
    });
    let page = execute_search_request(&zero).expect("max_results 1");
    assert_eq!(page.results.len(), 1);
}

/// An unreadable directory used to drop its files while the response said
/// `full_success`; the library report said the same.
#[cfg(unix)]
#[test]
fn unreadable_directories_make_the_search_partial() {
    use std::os::unix::fs::PermissionsExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("a.txt"), "x").expect("fixture");
    let locked = temp.path().join("locked");
    std::fs::create_dir(&locked).expect("dir");
    std::fs::write(locked.join("b.txt"), "x").expect("fixture");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    // Root can read anything; the gap only exists for ordinary users.
    let readable_anyway = std::fs::read_dir(&locked).is_ok();

    let response = execute_search_request(&request(temp.path(), "ext:txt"));
    let report = rdump::search_with_stats(
        "ext:txt",
        SearchOptions {
            root: temp.path().to_path_buf(),
            ..Default::default()
        },
    );
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    if readable_anyway {
        return;
    }

    let response = response.expect("response");
    assert_eq!(
        response.status,
        SearchStatus::PartialSuccess,
        "{response:?}"
    );
    assert!(
        response
            .errors
            .iter()
            .any(|error| error.message.contains("could not be read")),
        "{:?}",
        response.errors
    );
    assert_eq!(
        report.expect("report").status(),
        SearchStatus::PartialSuccess
    );
}

/// A file below the default depth cap (100) was silently left out.
#[test]
fn files_below_the_default_depth_cap_make_the_search_partial() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("top.txt"), "needle").expect("fixture");
    let mut deep = temp.path().to_path_buf();
    for level in 0..101 {
        deep.push(format!("d{level}"));
    }
    std::fs::create_dir_all(&deep).expect("deep dirs");
    std::fs::write(deep.join("deep.txt"), "needle").expect("fixture");

    let response =
        execute_search_request(&request(temp.path(), "contains:needle")).expect("response");
    assert_eq!(
        response.status,
        SearchStatus::PartialSuccess,
        "{response:?}"
    );
    assert!(
        response
            .errors
            .iter()
            .any(|error| error.message.contains("default depth limit")),
        "{:?}",
        response.errors
    );

    // The library report agrees.
    let report = rdump::search_with_stats(
        "contains:needle",
        SearchOptions {
            root: temp.path().to_path_buf(),
            ..Default::default()
        },
    )
    .expect("report");
    assert_eq!(report.status(), SearchStatus::PartialSuccess);

    // An explicit depth limit is the caller's choice, not a gap.
    let mut limited = request(temp.path(), "contains:needle");
    limited.max_depth = Some(3);
    let limited_response = execute_search_request(&limited).expect("response");
    assert_eq!(
        limited_response.status,
        SearchStatus::FullSuccess,
        "{limited_response:?}"
    );
}

/// The README "Search Options" example, verbatim apart from `main` and `?` (it did not
/// compile before: most fields were missing and it named a preset that does not exist).
#[test]
fn readme_search_options_example_runs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("main.rs"), "fn main() {}")?;

    let options = SearchOptions {
        root: dir.path().to_path_buf(),
        hidden: true,
        no_ignore: false,
        max_depth: Some(5),
        sql_dialect: None,
        // Every other field keeps its default; presets come from your config files.
        ..Default::default()
    };

    let results = rdump::search("func:main", options)?;
    anyhow::ensure!(
        results.len() == 1,
        "expected one result, got {}",
        results.len()
    );
    Ok(())
}

/// Eighth-pass audit (OBS): discovery walked the tree twice and both walks reported an
/// unreadable directory, so every one appeared twice in the diagnostics (with no `path`)
/// while `unreadable_entries` said 1.
#[cfg(unix)]
#[test]
fn an_unreadable_directory_is_reported_once_with_its_path() {
    use std::os::unix::fs::PermissionsExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("a.txt"), "x").expect("fixture");
    let locked = temp.path().join("locked");
    std::fs::create_dir_all(&locked).expect("dir");
    std::fs::write(locked.join("b.txt"), "x").expect("fixture");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let readable_anyway = std::fs::read_dir(&locked).is_ok();
    let report = rdump::search_with_stats(
        "ext:txt",
        SearchOptions {
            root: temp.path().to_path_buf(),
            ..Default::default()
        },
    );
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    if readable_anyway {
        return;
    }
    let report = report.expect("report");
    let warnings: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.message.starts_with("Could not access entry"))
        .collect();
    assert_eq!(report.stats.unreadable_entries, 1, "{warnings:?}");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let path = warnings
        .first()
        .and_then(|warning| warning.path.as_deref())
        .expect("the warning names the directory");
    assert!(path.ends_with("locked"), "{path:?}");
}

/// `search_all_async` failed the whole search on one unreadable file while the sync
/// `search` skipped it; both now follow `error_mode`.
#[cfg(all(unix, feature = "async"))]
#[tokio::test]
async fn search_all_async_honors_error_mode_like_search() {
    use std::os::unix::fs::PermissionsExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("a.txt"), "needle").expect("fixture");
    let locked = temp.path().join("b.txt");
    std::fs::write(&locked, "needle").expect("fixture");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let readable_anyway = std::fs::read(&locked).is_ok();

    let options = |mode| SearchOptions {
        root: temp.path().to_path_buf(),
        error_mode: mode,
        ..Default::default()
    };
    let skip = rdump::contracts::ErrorMode::SkipErrors;
    let fail = rdump::contracts::ErrorMode::FailFast;
    let sync_skip = rdump::search("contains:needle", options(skip)).map(|r| r.len());
    let async_skip = rdump::search_all_async("contains:needle", options(skip))
        .await
        .map(|r| r.len());
    let sync_fail = rdump::search("contains:needle", options(fail)).is_err();
    let async_fail = rdump::search_all_async("contains:needle", options(fail))
        .await
        .is_err();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    if readable_anyway {
        return;
    }

    assert_eq!(sync_skip.expect("sync skip"), 1);
    assert_eq!(async_skip.expect("async skip honors skip_errors"), 1);
    assert!(sync_fail && async_fail, "fail_fast fails both");
}

/// The async API panicked outside a Tokio runtime; it now returns an error.
#[cfg(feature = "async")]
#[test]
fn async_api_outside_tokio_is_an_error_not_a_panic() {
    let result =
        futures::executor::block_on(rdump::search_all_async("ext:rs", SearchOptions::default()));
    let err = result.err().map(|err| err.to_string()).unwrap_or_default();
    assert!(err.contains("Tokio"), "{err}");
}

/// A file that matches through another branch still reports why a semantic predicate was
/// skipped for it (eighth-pass mutation testing: dropping the reasons passed every test).
#[test]
fn matched_files_report_why_semantic_predicates_were_skipped() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("notes.txt"), "plain text\n").expect("write");
    let results = rdump::search(
        "ext:txt & !func:main",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .expect("search");
    assert_eq!(results.len(), 1);
    assert_eq!(
        results
            .first()
            .map(|result| result.semantic_skip_reasons().to_vec()),
        Some(vec![rdump::SemanticSkipReason::UnsupportedLanguage])
    );
}

/// `current_offset` counts results skipped by `offset` and returned by pages; hosts build
/// continuation tokens from it (eighth-pass mutation testing: a constant passed).
#[test]
fn the_pager_offset_counts_skipped_and_returned_results() {
    let temp = tempfile::tempdir().expect("tempdir");
    for name in ["a", "b", "c", "d", "e"] {
        std::fs::write(temp.path().join(format!("{name}.txt")), "x").expect("fixture");
    }
    let mut paged = request(temp.path(), "ext:txt");
    paged.offset = 2;
    paged.limits = Some(Limits {
        max_results: LimitValue::Value(2),
        ..Default::default()
    });
    let mut pager = SearchRequestPager::with_runtime(SearchRuntime::real_fs(), &paged, "s", None)
        .expect("pager");
    assert_eq!(pager.current_offset(), 2, "skipped by offset");
    // Hosts budget cached sessions with this estimate; it covers at least the retained
    // request text (the MCP session cache relies on it being nonzero).
    let root_len = temp.path().display().to_string().len();
    assert!(
        pager.estimated_state_bytes() >= "ext:txt".len() + root_len,
        "{}",
        pager.estimated_state_bytes()
    );
    let page = pager.next_page(|_| {}).expect("page");
    assert_eq!(page.results.len(), 2);
    assert_eq!(pager.current_offset(), 4);
    assert!(!pager.is_finished());
    let last = pager.next_page(|_| {}).expect("last page");
    assert_eq!(last.results.len(), 1);
    assert_eq!(pager.current_offset(), 5);
}
