//! Public-API contract tests found by the sixth Rust-OE audit (API-5, API-8, ASYNC):
//! iterator size hints, the error class of a failed async search task, and environment
//! tuning values that the async API's Tokio primitives cannot accept.
#![cfg(test)]

mod common;

use anyhow::Result;
use rdump::backend::{
    BackendMetadata, BackendPathIdentity, DiscoveryInterrupt, DiscoveryReport, DiscoveryRequest,
    RealFsSearchBackend, SearchBackend,
};
use rdump::{SearchOptions, SearchRuntime};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Real-filesystem backend whose discovery always overruns the execution budget: it
/// waits, then honours the interrupt, so the budget error is raised during discovery.
#[derive(Debug)]
struct SlowDiscoveryBackend;

impl SearchBackend for SlowDiscoveryBackend {
    fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
        RealFsSearchBackend.normalize_root(root)
    }

    fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport> {
        RealFsSearchBackend.discover(request)
    }

    fn discover_with_interrupt(
        &self,
        request: &DiscoveryRequest,
        interrupt: &DiscoveryInterrupt,
    ) -> Result<DiscoveryReport> {
        std::thread::sleep(Duration::from_millis(30));
        interrupt.check()?;
        self.discover(request)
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

fn budget_cut_during_discovery() -> (tempfile::TempDir, SearchRuntime, SearchOptions) {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.rs"), "fn a() {}\n").expect("write");
    let options = SearchOptions {
        root: dir.path().to_path_buf(),
        execution_budget_ms: Some(1),
        ..SearchOptions::default()
    };
    (
        dir,
        SearchRuntime::with_backend(Arc::new(SlowDiscoveryBackend)),
        options,
    )
}

/// Audit finding: when the budget ran out during discovery, `size_hint` and `remaining`
/// reported an upper bound of 0, yet the iterator then yielded the budget error, so a
/// caller sizing work from the hint (or `remaining() == 0` meaning "done") lost it.
#[test]
fn size_hint_upper_bound_counts_a_budget_error_from_discovery() {
    let (_dir, runtime, options) = budget_cut_during_discovery();

    let results = runtime.search_iter("ext:rs", &options).expect("iterator");
    let (_, upper) = results.size_hint();
    let remaining = results.remaining();
    let items: Vec<_> = results.collect();
    assert_eq!(items.len(), 1, "the budget error is the only item");
    assert!(items.iter().all(Result::is_err));
    assert!(
        upper.is_some_and(|upper| items.len() <= upper),
        "size_hint upper {upper:?} < {} items yielded",
        items.len()
    );
    assert!(remaining >= items.len(), "remaining() {remaining} < items");

    let paths = runtime
        .search_path_iter("ext:rs", &options)
        .expect("iterator");
    let (_, path_upper) = paths.size_hint();
    let path_remaining = paths.remaining();
    let count = paths.count();
    assert_eq!(count, 1);
    assert!(
        path_upper.is_some_and(|bound| count <= bound),
        "{path_upper:?}"
    );
    assert!(path_remaining >= count);
}

/// Audit finding: `search_paths` ignored `error_mode` — one unreadable file failed the
/// whole call under the default `skip_errors`, while `search` (and `search_all_async`)
/// skipped it.
#[cfg(unix)]
#[test]
fn path_collection_honours_error_mode_like_search() {
    use rdump::contracts::ErrorMode;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let bad = dir.path().join("bad.rs");
    std::fs::write(&bad, "fn needle() {}\n").expect("write");
    std::fs::write(dir.path().join("good.rs"), "fn needle() {}\n").expect("write");
    std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    if std::fs::read(&bad).is_ok() {
        return; // Running as root: nothing is unreadable.
    }
    let mut options = SearchOptions {
        root: dir.path().to_path_buf(),
        ..SearchOptions::default()
    };

    let results =
        rdump::search("contains:needle", options.clone()).expect("skip_errors skips bad.rs");
    assert_eq!(results.len(), 1);
    let paths =
        rdump::search_paths("contains:needle", options.clone()).expect("search_paths skips it too");
    assert_eq!(paths.len(), 1, "{paths:?}");
    assert!(
        paths.iter().all(|path| path.ends_with("good.rs")),
        "{paths:?}"
    );

    options.error_mode = ErrorMode::FailFast;
    assert!(rdump::search("contains:needle", options.clone()).is_err());
    assert!(rdump::search_paths("contains:needle", options).is_err());
    std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o600)).expect("chmod back");
}

/// Audit finding: an execution budget of `0` is documented as "no budget from the
/// caller", the same as omitting it, and a profile fills budgets the caller left unset;
/// yet `0` with the `agent` or `batch` profile ran with no budget at all.
#[test]
fn a_zero_execution_budget_takes_the_profile_budget() {
    use rdump::contracts::{ExecutionProfile, SearchRequest};
    for (profile, filled) in [
        (ExecutionProfile::Agent, Some(15_000)),
        (ExecutionProfile::Batch, Some(60_000)),
    ] {
        for budget in [None, Some(0)] {
            let request = SearchRequest {
                query: "ext:rs".to_string(),
                execution_budget_ms: budget,
                execution_profile: Some(profile),
                ..SearchRequest::default()
            };
            assert_eq!(
                rdump::search_options_from_request(&request).execution_budget_ms,
                filled,
                "{profile:?} with execution_budget_ms {budget:?}"
            );
        }
    }
    let explicit = SearchRequest {
        query: "ext:rs".to_string(),
        execution_budget_ms: Some(5),
        execution_profile: Some(ExecutionProfile::Agent),
        ..SearchRequest::default()
    };
    assert_eq!(
        rdump::search_options_from_request(&explicit).execution_budget_ms,
        Some(5),
        "an explicit budget wins"
    );
}

#[cfg(feature = "async")]
mod async_contract {
    use super::common;
    use futures::StreamExt;
    use rdump::contracts::ErrorCode;
    use rdump::request::classify_error;
    use rdump::{SearchOptions, SearchRuntime};
    use std::path::{Path, PathBuf};

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.rs"), "fn a() {}\n").expect("write");
        dir
    }

    fn options(root: &Path) -> SearchOptions {
        SearchOptions {
            root: root.to_path_buf(),
            ..SearchOptions::default()
        }
    }

    /// Audit finding: a panicking search task surfaced on the stream as an unclassified
    /// error, so `classify_error` guessed from the panic text (`QueryValidation` here)
    /// instead of reporting `AsyncJoin`, which `search_all_async` already did.
    #[tokio::test]
    async fn a_panicked_stream_task_is_classified_as_async_join() {
        let dir = fixture();
        let mut stream = rdump::search_async_with_runtime_and_progress(
            SearchRuntime::real_fs(),
            "ext:rs",
            options(dir.path()),
            |_| panic!("progress callback rejected the query"),
        )
        .await
        .expect("stream");
        let mut errors = Vec::new();
        while let Some(item) = stream.next().await {
            if let Err(err) = item {
                errors.push(err);
            }
        }
        let err = errors.pop().expect("the join failure is reported");
        assert_eq!(classify_error(&err).code, ErrorCode::AsyncJoin, "{err:#}");
    }

    fn run_search_in_child(test_name: &str, env: Vec<(&'static str, PathBuf)>) {
        common::run_in_child_with_env(
            test_name,
            fixture,
            |_| env,
            |root| {
                let runtime = tokio::runtime::Runtime::new().expect("runtime");
                runtime.block_on(async {
                    let mut stream = rdump::search_async("ext:rs", options(root))
                        .await
                        .expect("stream");
                    let mut found = 0usize;
                    while let Some(item) = stream.next().await {
                        let _result = item.expect("result");
                        found += 1;
                    }
                    assert_eq!(found, 1);
                    let all = rdump::search_all_async("ext:rs", options(root))
                        .await
                        .expect("collect");
                    assert_eq!(all.len(), 1);
                });
            },
        );
    }

    /// Audit finding: `RDUMP_MAX_CONCURRENT_SEARCHES` above Tokio's semaphore maximum
    /// (any value it accepts as a "positive integer") made the first async search panic.
    #[test]
    fn a_huge_concurrency_setting_does_not_panic_the_async_api() {
        run_search_in_child(
            "async_contract::a_huge_concurrency_setting_does_not_panic_the_async_api",
            vec![(
                "RDUMP_MAX_CONCURRENT_SEARCHES",
                PathBuf::from(usize::MAX.to_string()),
            )],
        );
    }

    /// Audit finding: `RDUMP_SEARCH_CHANNEL_CAPACITY` above Tokio's channel maximum made
    /// every `search_async` call panic.
    #[test]
    fn a_huge_channel_capacity_does_not_panic_the_async_api() {
        run_search_in_child(
            "async_contract::a_huge_channel_capacity_does_not_panic_the_async_api",
            vec![(
                "RDUMP_SEARCH_CHANNEL_CAPACITY",
                PathBuf::from(usize::MAX.to_string()),
            )],
        );
    }
}
