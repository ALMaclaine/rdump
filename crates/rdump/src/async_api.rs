//! Async API for rdump search.
//!
//! Enabled with the `async` feature. Bridges the synchronous iterator to an
//! async stream using `tokio::task::spawn_blocking` and a bounded channel for
//! backpressure.
//!
//! Concurrency and lifecycle contract (Rust-OE ACTOR/ASYNC):
//! - **Admission:** at most [`SearchExecutionPolicy::max_concurrent_searches`] searches
//!   run at once; further calls wait (asynchronously) for a permit before starting.
//! - **Backpressure:** each search forwards results over a bounded channel of
//!   [`SearchExecutionPolicy::async_channel_capacity`] items; the blocking producer
//!   waits while the channel is full.
//! - **Cancellation:** dropping the returned stream cancels the search token. The
//!   blocking task observes it during discovery, before the next candidate file, during
//!   semantic parsing and querying, or on its next failed send, and stops; other per-file
//!   work (reading, content scans) finishes first, and the task keeps its concurrency
//!   permit until it returns.
//! - **Stalled consumers:** the permit is process-wide and is held while the producer
//!   waits on a full channel. A stream that is kept alive but never polled therefore
//!   holds a permit indefinitely, and enough of them block every other search in the
//!   process. Poll streams to completion or drop them; wrap consumption in a timeout if
//!   the consumer can stall.
//! - **Progress:** `discover` is reported once discovery finishes; `prefilter` and
//!   `evaluate` are reported with their final counts when the search ends, because
//!   evaluation is lazy and has not run when the stream is returned.
//!
//! [`SearchExecutionPolicy::max_concurrent_searches`]: crate::SearchExecutionPolicy::max_concurrent_searches
//! [`SearchExecutionPolicy::async_channel_capacity`]: crate::SearchExecutionPolicy::async_channel_capacity

use crate::backend::saturating_millis;
use crate::{
    CancelOnDrop, SearchCancellationToken, SearchOptions, SearchResult, SearchResultIterator,
    SearchRuntime, search_execution_policy,
};
use anyhow::{Context as _, Result};
use futures::Stream;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Instant;
use tokio::sync::Semaphore;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

static SEARCH_SEMAPHORE: LazyLock<Arc<Semaphore>> = LazyLock::new(|| {
    Arc::new(Semaphore::new(
        search_execution_policy().max_concurrent_searches,
    ))
});
static ASYNC_SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

/// The Tokio runtime the async API runs on, or an error when called outside one (instead
/// of the panic `tokio::task::spawn_blocking` would raise).
fn current_runtime() -> Result<tokio::runtime::Handle> {
    tokio::runtime::Handle::try_current()
        .context("rdump's async API must be called from within a Tokio 1.x runtime")
}

/// Stream of search results returned by the async API.
///
/// Dropping the stream cancels the underlying search (see the module docs).
#[derive(Debug)]
pub struct SearchAsyncStream {
    inner: ReceiverStream<Result<SearchResult>>,
    _cancel_on_drop: CancelOnDrop,
}

impl Stream for SearchAsyncStream {
    type Item = Result<SearchResult>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_next(cx)
    }
}

/// Run an rdump query and stream results asynchronously. Requires the `async`
/// feature.
///
/// The search runs on Tokio's blocking thread pool; results are forwarded over a
/// bounded channel (`SearchExecutionPolicy::async_channel_capacity`, default 100)
/// to provide backpressure. Dropping the returned stream signals the producer to
/// stop early.
///
/// # Arguments
/// - `query`: RQL query string (e.g., `ext:rs & func:main`)
/// - `options`: Search configuration
///
/// # Returns
/// A stream of `Result<SearchResult>` items.
///
/// # Errors
/// Returns `Err` only when called outside a Tokio 1.x runtime or if the process-wide
/// search limiter has been closed. Invalid query syntax, an unknown preset, or a missing
/// or inaccessible root are delivered as the stream's first (and only) item.
///
/// Every per-file error is delivered as an `Err` item, whatever
/// [`SearchOptions::error_mode`] says: like [`crate::search_iter`], the
/// stream leaves skipping to the consumer. [`search_all_async`] applies the error mode.
///
/// # Examples
/// ```rust
/// # use tempfile::tempdir;
/// use futures::StreamExt;
/// use rdump::{search_async, SearchOptions};
///
/// # #[tokio::main]
/// # async fn main() -> anyhow::Result<()> {
/// #   let dir = tempdir()?;
/// #   std::fs::write(dir.path().join("main.rs"), "fn main() {}")?;
/// #   let options = SearchOptions { root: dir.path().to_path_buf(), ..Default::default() };
/// let mut stream = search_async("func:main", options).await?;
/// while let Some(result) = stream.next().await {
///     let result = result?;
///     println!("{}", result.path.display());
/// }
/// #   Ok(())
/// # }
/// ```
pub async fn search_async(query: &str, options: SearchOptions) -> Result<SearchAsyncStream> {
    search_async_with_runtime(SearchRuntime::real_fs(), query, options).await
}

/// [`search_async`] using a caller-supplied [`SearchRuntime`] (e.g. a virtual backend).
///
/// # Errors
/// Same as [`search_async`].
pub async fn search_async_with_runtime(
    runtime: SearchRuntime,
    query: &str,
    options: SearchOptions,
) -> Result<SearchAsyncStream> {
    search_async_with_runtime_and_progress(runtime, query, options, |_| {}).await
}

/// [`search_async`] that also reports [`rdump_contracts::ProgressEvent`]s to `progress`.
///
/// `progress` runs on the blocking search thread; keep it cheap and non-blocking.
///
/// # Errors
/// Same as [`search_async`].
pub async fn search_async_with_progress<F>(
    query: &str,
    options: SearchOptions,
    progress: F,
) -> Result<SearchAsyncStream>
where
    F: FnMut(rdump_contracts::ProgressEvent) + Send + 'static,
{
    search_async_with_runtime_and_progress(SearchRuntime::real_fs(), query, options, progress).await
}

/// [`search_async`] with both a caller-supplied runtime and a progress callback.
///
/// Query/preset/root errors are delivered as the first stream item rather than as the
/// returned `Err`; see the module docs for progress-event timing.
///
/// # Errors
/// Same as [`search_async`].
pub async fn search_async_with_runtime_and_progress<F>(
    runtime: SearchRuntime,
    query: &str,
    options: SearchOptions,
    mut progress: F,
) -> Result<SearchAsyncStream>
where
    F: FnMut(rdump_contracts::ProgressEvent) + Send + 'static,
{
    let runtime_handle = current_runtime()?;
    let query = query.to_string();
    let policy = search_execution_policy();
    let (tx, rx) = mpsc::channel(policy.async_channel_capacity);
    let join_tx = tx.clone();
    let cancellation = SearchCancellationToken::new();
    let task_cancellation = cancellation.clone();
    let queue_wait_started = Instant::now();
    let permit = SEARCH_SEMAPHORE
        .clone()
        .acquire_owned()
        .await
        .context("search limiter is closed")?;
    let queue_wait_millis = saturating_millis(queue_wait_started.elapsed());
    let session_id = format!(
        "async-{}",
        ASYNC_SESSION_COUNTER.fetch_add(1, Ordering::Relaxed)
    );

    let root = options.root.display().to_string();
    let runtime = runtime.clone();
    let handle = runtime_handle.spawn_blocking(move || {
        // Query/preset errors are reported by `search_raw_iter` below; here the raw query
        // stands in for an effective query that cannot be resolved.
        let effective_query = crate::planner::resolve_effective_query(&query, &options)
            .unwrap_or_else(|_| query.clone());
        progress(rdump_contracts::ProgressEvent::Started {
            session_id: session_id.clone(),
            query: query.clone(),
            effective_query,
            root,
            queue_wait_millis,
        });
        let _permit = permit;
        let mut iter =
            match runtime.search_raw_iter(&query, &options, Some(task_cancellation.clone())) {
                Ok(iter) => SearchResultIterator::from_raw_iter(iter),
                Err(e) => {
                    // A failed send means the receiver was dropped: the caller cancelled.
                    drop(tx.blocking_send(Err(e)));
                    return;
                },
            };
        let candidate_files = iter.stats().candidate_files;
        progress(rdump_contracts::ProgressEvent::Phase {
            session_id: session_id.clone(),
            name: "discover".to_string(),
            completed_items: candidate_files,
            total_items: Some(candidate_files),
        });
        progress(rdump_contracts::ProgressEvent::Phase {
            session_id: session_id.clone(),
            name: "materialize".to_string(),
            completed_items: 0,
            total_items: Some(iter.remaining()),
        });

        let mut returned_files = 0usize;
        let mut returned_matches = 0usize;
        while let Some(result) = iter.next() {
            if let Ok(result_ref) = result.as_ref() {
                returned_matches += result_ref.match_count();
            }
            // Waiting on a slow consumer is not search work; keep it off the budget.
            iter.pause_clock();
            let sent = tx.blocking_send(result);
            iter.resume_clock();
            if sent.is_err() {
                task_cancellation.cancel();
                break;
            }
            returned_files += 1;
            progress(rdump_contracts::ProgressEvent::Phase {
                session_id: session_id.clone(),
                name: "materialize".to_string(),
                completed_items: returned_files,
                total_items: None,
            });
        }
        // Evaluation is lazy, so its counts are only meaningful once iteration ends.
        let stats = iter.stats().clone();
        progress(rdump_contracts::ProgressEvent::Phase {
            session_id: session_id.clone(),
            name: "prefilter".to_string(),
            completed_items: stats.prefiltered_files,
            total_items: Some(stats.candidate_files),
        });
        progress(rdump_contracts::ProgressEvent::Phase {
            session_id: session_id.clone(),
            name: "evaluate".to_string(),
            completed_items: stats.evaluated_files,
            total_items: Some(stats.prefiltered_files.max(stats.evaluated_files)),
        });
        progress(rdump_contracts::ProgressEvent::Finished {
            session_id,
            returned_files,
            returned_matches,
            truncated: task_cancellation.is_cancelled() || iter.was_cancelled(),
        });
    });

    // Detached watcher: surfaces a panicked/cancelled blocking task as a stream error.
    let _join_watcher = runtime_handle.spawn(async move {
        if let Err(err) = handle.await {
            // A failed send means the receiver was dropped: the caller cancelled.
            drop(
                join_tx
                    .send(Err(crate::request::classify_as(
                        rdump_contracts::ErrorCode::AsyncJoin,
                        anyhow::anyhow!("search task failed to join: {err}"),
                    )))
                    .await,
            );
        }
    });

    Ok(SearchAsyncStream {
        inner: ReceiverStream::new(rx),
        _cancel_on_drop: CancelOnDrop::new(cancellation),
    })
}

/// Search for files matching a query (async, convenience). Requires the `async`
/// feature.
///
/// Collects all results into a `Vec`. For large result sets, prefer
/// [`search_async`] and stream results to avoid loading all content into
/// memory at once.
///
/// # Arguments
/// - `query`: RQL query string (e.g., `ext:rs & func:main`)
/// - `options`: Search configuration
///
/// # Returns
/// A vector of all matching files with their content loaded.
///
/// Per-file errors follow [`SearchOptions::error_mode`] exactly as in the synchronous
/// [`crate::search`]: under `skip_errors` (the default) a failing file is
/// skipped; under `fail_fast` the first one is returned as the error. An exhausted
/// execution budget or a cancellation is always an error.
///
/// # Errors
/// - Called outside a Tokio 1.x runtime
/// - Invalid query syntax
/// - Unknown preset name
/// - Root directory missing or inaccessible
/// - An exhausted execution budget
/// - The first per-file error, under `fail_fast`
///
/// # Examples
/// ```rust
/// # use tempfile::tempdir;
/// use rdump::{search_all_async, SearchOptions};
///
/// # #[tokio::main]
/// # async fn main() -> anyhow::Result<()> {
/// #   let dir = tempdir()?;
/// #   std::fs::write(dir.path().join("main.rs"), "fn main() {}")?;
/// #   let options = SearchOptions { root: dir.path().to_path_buf(), ..Default::default() };
/// let results = search_all_async("func:main", options).await?;
/// assert!(!results.is_empty());
/// #   Ok(())
/// # }
/// ```
///
/// # Performance Note
/// This collects everything into memory. For large repositories, use
/// [`search_async`] and stream incrementally.
pub async fn search_all_async(query: &str, options: SearchOptions) -> Result<Vec<SearchResult>> {
    search_all_async_with_runtime(SearchRuntime::real_fs(), query, options).await
}

/// [`search_all_async`] using a caller-supplied [`SearchRuntime`].
///
/// # Errors
/// Same as [`search_all_async`].
pub async fn search_all_async_with_runtime(
    runtime: SearchRuntime,
    query: &str,
    options: SearchOptions,
) -> Result<Vec<SearchResult>> {
    let runtime_handle = current_runtime()?;
    let permit = SEARCH_SEMAPHORE
        .clone()
        .acquire_owned()
        .await
        .context("search limiter is closed")?;
    let cancellation = SearchCancellationToken::new();
    // Dropping this future cancels the search, as dropping a stream does.
    let _cancel_on_drop = CancelOnDrop::new(cancellation.clone());
    let query = query.to_string();
    let task = runtime_handle.spawn_blocking(move || {
        let _permit = permit;
        let error_mode = options.error_mode;
        // The same collector as the synchronous `search`, so both honor `error_mode`.
        crate::backend::collect_search_report(
            &runtime,
            &query,
            &options,
            error_mode,
            Some(cancellation),
        )
        .map(|report| report.results)
    });
    task.await.map_err(|err| {
        crate::request::classify_as(
            rdump_contracts::ErrorCode::AsyncJoin,
            anyhow::anyhow!("search task failed to join: {err}"),
        )
    })?
}
