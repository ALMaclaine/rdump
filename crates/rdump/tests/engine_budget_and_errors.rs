//! Error classification, execution-budget, and semantic-budget contracts of the engine
//! (Rust-OE CLI-1/CLI-2, standards §3/§6).
#![cfg(test)]

#[path = "support/linked_deps.rs"]
mod linked_deps;

use anyhow::Result;
use rdump::backend::{
    BackendMetadata, BackendPathIdentity, DiscoveryReport, DiscoveryRequest, RealFsSearchBackend,
    SearchBackend,
};
use rdump::contracts::{
    ErrorCode, ErrorMode, ExecutionProfile, LimitValue, Limits, OutputMode, SearchRequest,
};
use rdump::request::{SearchRequestPager, classify_error, search_options_from_request};
use rdump::{SearchCancellationToken, SearchOptions, SearchRuntime};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::tempdir;

/// Real-filesystem backend whose reads fail or are slowed down.
#[derive(Debug)]
struct WrappedBackend {
    fail_reads: bool,
    read_delay: Duration,
}

impl SearchBackend for WrappedBackend {
    fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
        RealFsSearchBackend.normalize_root(root)
    }

    fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport> {
        RealFsSearchBackend.discover(request)
    }

    fn normalize_path(
        &self,
        root: &Path,
        display_root: &Path,
        path: &Path,
    ) -> Result<BackendPathIdentity> {
        RealFsSearchBackend.normalize_path(root, display_root, path)
    }

    fn stat(&self, path: &Path) -> Result<BackendMetadata> {
        RealFsSearchBackend.stat(path)
    }

    fn read_bytes(&self, path: &Path) -> Result<Vec<u8>> {
        std::thread::sleep(self.read_delay);
        if self.fail_reads {
            return Err(std::io::Error::other("disk gone").into());
        }
        RealFsSearchBackend.read_bytes(path)
    }
}

fn runtime(fail_reads: bool, read_delay: Duration) -> SearchRuntime {
    SearchRuntime::with_backend(Arc::new(WrappedBackend {
        fail_reads,
        read_delay,
    }))
}

fn request(root: &Path, query: &str) -> SearchRequest {
    SearchRequest {
        query: query.to_string(),
        root: Some(root.display().to_string()),
        output: Some(OutputMode::Paths),
        ..SearchRequest::default()
    }
}

fn write_files(dir: &Path, count: usize) {
    fs::create_dir_all(dir).unwrap();
    for index in 0..count {
        fs::write(dir.join(format!("f{index:04}.rs")), "fn main() {}\n").unwrap();
    }
}

#[test]
fn io_failures_are_execution_errors_whatever_the_path_says() {
    for directory in ["query", "cancelled", "syntax"] {
        let temp = tempdir().unwrap();
        let dir = temp.path().join(directory);
        write_files(&dir, 1);

        let skipped = SearchRequestPager::with_runtime(
            runtime(true, Duration::ZERO),
            &request(&dir, "contains:main"),
            "s",
            None,
        )
        .unwrap()
        .next_page(|_| {})
        .unwrap();
        let error = skipped
            .errors
            .first()
            .expect("the read failure is reported");
        assert_eq!(
            error.code,
            ErrorCode::SearchExecution,
            "{directory}: {error:?}"
        );
        assert!(
            error.message.contains("disk gone"),
            "root cause kept: {error:?}"
        );

        let mut fail_fast = request(&dir, "contains:main");
        fail_fast.error_mode = Some(ErrorMode::FailFast);
        let err =
            SearchRequestPager::with_runtime(runtime(true, Duration::ZERO), &fail_fast, "s", None)
                .unwrap()
                .next_page(|_| {})
                .expect_err("fail-fast stops at the read failure");
        assert_eq!(classify_error(&err).code, ErrorCode::SearchExecution);
        assert!(format!("{err:#}").contains("disk gone"), "{err:#}");
        assert!(
            err.chain()
                .any(|cause| cause.downcast_ref::<std::io::Error>().is_some())
                || err
                    .downcast_ref::<rdump::request::ClassifiedError>()
                    .and_then(rdump::request::ClassifiedError::inner)
                    .is_some(),
            "the I/O cause stays reachable"
        );
    }
}

#[test]
fn skipped_file_errors_name_the_file_in_library_diagnostics() {
    let temp = tempdir().unwrap();
    write_files(temp.path(), 1);
    let options = SearchOptions {
        root: temp.path().to_path_buf(),
        ..SearchOptions::default()
    };
    let report = runtime(true, Duration::ZERO)
        .search_with_stats("contains:main", &options)
        .unwrap();
    assert!(report.results.is_empty());
    let diagnostic = report
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.message.contains("disk gone"))
        .expect("the per-file failure and its cause are reported");
    assert!(
        diagnostic
            .path
            .as_ref()
            .is_some_and(|path| path.ends_with("f0000.rs")),
        "{diagnostic:?}"
    );
}

#[test]
fn a_missing_root_is_an_invalid_request() {
    let err = runtime(false, Duration::ZERO)
        .search(
            "ext:rs",
            &SearchOptions {
                root: PathBuf::from("/definitely/missing/rdump-root"),
                ..SearchOptions::default()
            },
        )
        .expect_err("missing root");
    assert_eq!(classify_error(&err).code, ErrorCode::InvalidRequest);
}

#[test]
fn cancellation_during_discovery_is_classified_as_cancelled() {
    let temp = tempdir().unwrap();
    write_files(temp.path(), 3);
    let token = SearchCancellationToken::new();
    token.cancel();
    let err = SearchRequestPager::with_runtime(
        SearchRuntime::real_fs(),
        &request(temp.path(), "ext:rs"),
        "s",
        Some(token),
    )
    .expect_err("cancelled before discovery");
    assert_eq!(classify_error(&err).code, ErrorCode::SearchCancelled);
}

/// Fifth-pass audit: a budget that ran out during discovery was an `Err`, while one that
/// ran out a moment later was a truncated page, so the outcome depended on timing. Both
/// now end the search the same way.
#[test]
fn a_budget_exhausted_during_discovery_truncates_like_any_other_budget_cut() {
    let temp = tempdir().unwrap();
    write_files(temp.path(), 3_000);
    let mut tiny = request(temp.path(), "contains:item_2999");
    tiny.execution_budget_ms = Some(1);
    let mut pager = SearchRequestPager::with_runtime(SearchRuntime::real_fs(), &tiny, "s", None)
        .expect("a discovery budget cut is a truncated response, not an error");
    let page = pager.next_page(|_| {}).expect("page");
    assert!(page.truncated);
    assert_eq!(page.truncation_reason.as_deref(), Some("execution_budget"));
    assert_eq!(page.next_offset, None);
    let budget_errors: Vec<_> = page
        .errors
        .iter()
        .filter(|error| error.code == ErrorCode::SearchBudgetExceeded)
        .collect();
    assert_eq!(budget_errors.len(), 1, "{:?}", page.errors);
    assert!(
        budget_errors
            .iter()
            .all(|error| error.remediation.retryable)
    );
    assert!(pager.is_finished());
}

#[test]
fn an_exhausted_budget_ends_the_search_as_truncated_with_one_budget_error() {
    for mode in [ErrorMode::SkipErrors, ErrorMode::FailFast] {
        let temp = tempdir().unwrap();
        write_files(temp.path(), 100);
        let mut slow = request(temp.path(), "contains:main");
        // 100 reads of 10 ms each need about 1 s; discovery fits easily in 300 ms.
        slow.execution_budget_ms = Some(300);
        slow.error_mode = Some(mode);
        slow.limits = Some(Limits {
            max_results: LimitValue::Value(1_000),
            ..Limits::default()
        });
        let response = SearchRequestPager::with_runtime(
            runtime(false, Duration::from_millis(10)),
            &slow,
            "s",
            None,
        )
        .unwrap()
        .next_page(|_| {})
        .expect("a budget cut-off is a truncated page, not a failure");

        assert!(response.truncated, "{mode:?}");
        assert_eq!(
            response.truncation_reason.as_deref(),
            Some("execution_budget")
        );
        assert_eq!(response.next_offset, None, "the search is over");
        assert!(response.results.len() < 100, "not every file was evaluated");
        let budget_errors = response
            .errors
            .iter()
            .filter(|error| error.code == ErrorCode::SearchBudgetExceeded)
            .count();
        assert_eq!(budget_errors, 1, "{:?}", response.errors);
        assert_eq!(response.errors.len(), 1, "{:?}", response.errors);
    }
}

#[test]
fn idle_time_between_pages_is_not_charged_to_the_budget() {
    let temp = tempdir().unwrap();
    write_files(temp.path(), 20);
    let mut paged = request(temp.path(), "contains:main");
    paged.execution_budget_ms = Some(1_000);
    paged.limits = Some(Limits {
        max_results: LimitValue::Value(2),
        ..Limits::default()
    });
    let mut pager = SearchRequestPager::with_runtime(
        runtime(false, Duration::from_millis(5)),
        &paged,
        "s",
        None,
    )
    .unwrap();
    let first = pager.next_page(|_| {}).unwrap();
    assert_eq!(first.results.len(), 2);

    std::thread::sleep(Duration::from_millis(1_200));

    let second = pager.next_page(|_| {}).unwrap();
    assert_eq!(second.results.len(), 2, "{:?}", second.errors);
    assert!(second.errors.is_empty(), "{:?}", second.errors);
    assert_eq!(second.truncation_reason.as_deref(), Some("max_results"));
}

#[test]
fn semantic_budget_bounds_tree_sitter_parsing_and_querying() {
    let temp = tempdir().unwrap();
    let mut source = String::from("fn f() {\n");
    source.push_str(&"(".repeat(400_000));
    fs::write(temp.path().join("a.rs"), source).unwrap();
    let options = SearchOptions {
        root: temp.path().to_path_buf(),
        semantic_budget_ms: Some(100),
        ..SearchOptions::default()
    };

    let started = Instant::now();
    let report = SearchRuntime::real_fs()
        .search_with_stats("name:a.rs & func:zzz", &options)
        .unwrap();
    let elapsed = started.elapsed();

    assert!(report.results.is_empty());
    assert!(
        elapsed < Duration::from_secs(5),
        "semantic work stopped near its budget: {elapsed:?}"
    );
    assert!(
        report.stats.semantic_budget_exhaustions >= 1,
        "{:?}",
        report.stats
    );
}

/// A semantic budget that stops evaluation of a file must not be reported as a complete
/// search: the response is `partial_success`, not `full_success` (and not `truncated`,
/// because the search itself ran to completion).
#[test]
fn semantic_budget_exhaustion_is_reported_as_partial_success() {
    let temp = tempdir().unwrap();
    let mut source = String::from("fn f() {\n");
    source.push_str(&"(".repeat(400_000));
    fs::write(temp.path().join("a.rs"), source).unwrap();
    let mut semantic = request(temp.path(), "name:a.rs & func:zzz");
    semantic.semantic_budget_ms = Some(100);

    let response = rdump::request::execute_search_request(&semantic).unwrap();
    assert!(
        response.stats.semantic_budget_exhaustions >= 1,
        "{:?}",
        response.stats
    );
    assert_eq!(
        response.status,
        rdump::contracts::SearchStatus::PartialSuccess
    );
    assert!(!response.truncated);
}

#[test]
fn batch_profile_fills_only_an_unset_error_mode() {
    let temp = tempdir().unwrap();
    let mut batch = request(temp.path(), "ext:rs");
    batch.execution_profile = Some(ExecutionProfile::Batch);
    assert_eq!(batch.error_mode, None);
    assert_eq!(
        search_options_from_request(&batch).error_mode,
        ErrorMode::FailFast,
        "unset under batch"
    );
    batch.error_mode = Some(ErrorMode::SkipErrors);
    assert_eq!(
        search_options_from_request(&batch).error_mode,
        ErrorMode::SkipErrors,
        "explicit skip_errors under batch"
    );

    let plain = request(temp.path(), "ext:rs");
    assert_eq!(
        search_options_from_request(&plain).error_mode,
        ErrorMode::SkipErrors,
        "unset with no profile"
    );
}

#[test]
fn batch_profile_error_mode_reaches_the_paged_response() {
    let temp = tempdir().unwrap();
    let mut batch = request(temp.path(), "ext:rs");
    batch.execution_profile = Some(ExecutionProfile::Batch);
    let response = rdump::request::execute_search_request(&batch).unwrap();
    assert_eq!(response.error_mode, ErrorMode::FailFast);
}

#[test]
fn an_explicit_error_mode_survives_the_agent_profile() {
    let temp = tempdir().unwrap();
    let mut agent = request(temp.path(), "ext:rs");
    agent.execution_profile = Some(ExecutionProfile::Agent);
    agent.error_mode = Some(ErrorMode::FailFast);
    let options = search_options_from_request(&agent);
    assert_eq!(options.error_mode, ErrorMode::FailFast);
    assert_eq!(options.execution_budget_ms, Some(15_000));

    agent.execution_budget_ms = Some(7);
    assert_eq!(
        search_options_from_request(&agent).execution_budget_ms,
        Some(7),
        "an explicit budget is kept"
    );
}

#[test]
fn huge_context_lines_do_not_overflow() {
    let temp = tempdir().unwrap();
    fs::write(temp.path().join("a.rs"), "fn main() {\n    let x = 1;\n}\n").unwrap();
    let mut snippets = request(temp.path(), "func:main");
    snippets.output = Some(OutputMode::Snippets);
    snippets.context_lines = Some(usize::MAX);
    let response = rdump::execute_search_request(&snippets).unwrap();
    assert_eq!(response.results.len(), 1, "{:?}", response.errors);
}

#[test]
fn evaluation_progress_reports_work_actually_done() {
    let temp = tempdir().unwrap();
    write_files(temp.path(), 3);
    let mut events = Vec::new();
    let _page = SearchRequestPager::with_runtime(
        SearchRuntime::real_fs(),
        &request(temp.path(), "contains:main"),
        "s",
        None,
    )
    .unwrap()
    .next_page(|event| events.push(event.clone()))
    .unwrap();
    let evaluated = events.iter().find_map(|event| {
        if let rdump::contracts::ProgressEvent::Phase {
            name,
            completed_items,
            ..
        } = event
            && name == "evaluate"
        {
            Some(*completed_items)
        } else {
            None
        }
    });
    assert_eq!(evaluated, Some(3), "{events:?}");
}

/// Real-filesystem backend counting the walks made without an interrupt.
#[derive(Debug, Default)]
struct CountingBackend {
    unbounded_discoveries: std::sync::atomic::AtomicUsize,
}

impl SearchBackend for CountingBackend {
    fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
        RealFsSearchBackend.normalize_root(root)
    }

    fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport> {
        let _previous = self
            .unbounded_discoveries
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        RealFsSearchBackend.discover(request)
    }

    fn discover_with_interrupt(
        &self,
        request: &DiscoveryRequest,
        interrupt: &rdump::backend::DiscoveryInterrupt,
    ) -> Result<DiscoveryReport> {
        RealFsSearchBackend.discover_with_interrupt(request, interrupt)
    }

    fn normalize_path(
        &self,
        root: &Path,
        display_root: &Path,
        path: &Path,
    ) -> Result<BackendPathIdentity> {
        RealFsSearchBackend.normalize_path(root, display_root, path)
    }

    fn stat(&self, path: &Path) -> Result<BackendMetadata> {
        RealFsSearchBackend.stat(path)
    }

    fn read_bytes(&self, path: &Path) -> Result<Vec<u8>> {
        RealFsSearchBackend.read_bytes(path)
    }
}

/// Rust-OE §3/CLI-2: the pager behind CLI `paths`/`json` output and every MCP search walked
/// the root a second time for the planner's repository preflight, outside the execution
/// budget and cancellation (a 500 ms budget ran 4.9 s over 100k files). Every walk a search
/// makes must go through `discover_with_interrupt`.
#[test]
fn paged_searches_walk_the_root_only_under_their_budget() {
    let temp = tempdir().unwrap();
    write_files(temp.path(), 3);
    let backend = Arc::new(CountingBackend::default());
    let runtime = SearchRuntime::with_backend(Arc::<CountingBackend>::clone(&backend));
    let mut search = request(temp.path(), "ext:rs");
    search.execution_budget_ms = Some(10_000);
    let mut pager = SearchRequestPager::with_runtime(runtime, &search, "s", None).unwrap();
    let page = pager.next_page(|_| {}).unwrap();
    assert_eq!(page.results.len(), 3);
    assert_eq!(
        backend
            .unbounded_discoveries
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a walk ran outside the budget and cancellation"
    );
}
