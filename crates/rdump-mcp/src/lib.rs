//! MCP server exposing rdump search, query tooling, and reference docs.
//!
//! [`RdumpServer`] implements turbomcp's [`McpHandler`]; [`run_stdio`] serves it
//! over stdin/stdout using the bounded transport in [`stdio`].
//!
//! Trust boundary: MCP clients are trusted with the server process's own
//! filesystem authority. A client-supplied `root` may name any directory the
//! process can read unless `RDUMP_MCP_ALLOWED_ROOTS` restricts it (a canonical
//! path-prefix check, not race-free confinement; see [`search::check_root_allowed`]).
//! Run the server with an account (or sandbox) whose readable filesystem matches
//! what clients may search.

// Dev-dependencies used only by integration tests, visible to the lib test build
// (unused_crate_dependencies is forbidden).
#[cfg(test)]
use tempfile as _;
#[cfg(test)]
use turbomcp_client as _;
#[cfg(test)]
use turbomcp_protocol as _;
#[cfg(test)]
use turbomcp_transport as _;

pub mod docs;
// The modules below expose turbomcp types (`McpResult`, `ToolResult`, ...) in
// their signatures. They are public for this package's binary and integration
// tests only and are not part of the semver-covered API, so a turbomcp upgrade
// is not a breaking change of `rdump-mcp`.
#[doc(hidden)]
pub mod languages;
pub mod limits;
#[doc(hidden)]
pub mod pack;
#[doc(hidden)]
pub mod responses;
#[doc(hidden)]
pub mod search;
#[doc(hidden)]
pub mod stdio;
pub mod types;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{
    Notify, OwnedSemaphorePermit, Semaphore, mpsc::Sender, mpsc::error::TrySendError,
};
use turbomcp::JsonRpcNotification;
use turbomcp::prelude::*;

use crate::responses::{tool_error_result, tool_result};
use crate::search::{build_search_request, format_search_response_text};
use crate::types::{
    DescribeLanguageArgs, ExplainQueryArgs, PackArgs, SearchArgs, ValidateQueryArgs,
    ValidateQueryResponse,
};

static SEARCH_SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);
const SESSION_TOKEN_PREFIX: &str = "session";
const SESSION_TOKEN_VERSION: &str = "v1";

struct CachedSearchSession {
    pager: rdump::request::SearchRequestPager,
    /// Token the pager was built with. Cancelling it ends the session: a
    /// cancelled page is not resumable, so the session is not cached again.
    cancellation: rdump::SearchCancellationToken,
    created_at: Instant,
    last_accessed: Instant,
}

#[derive(Default)]
struct SessionCacheMetrics {
    created: AtomicU64,
    evicted_ttl: AtomicU64,
    evicted_capacity: AtomicU64,
    invalid_tokens: AtomicU64,
    /// Paged searches whose state alone exceeded the session byte budget, so
    /// no continuation session was kept.
    not_cached_oversize: AtomicU64,
    /// Progress notifications dropped because the bounded queue was full.
    progress_dropped: AtomicU64,
    /// Transport-produced replies (rejections, `ping`) dropped because the
    /// client stopped reading stdout (see the `stdio` module docs).
    replies_dropped: AtomicU64,
}

/// Cancellation state of one in-flight JSON-RPC request.
///
/// The stdio transport registers every request before dispatching it, so a
/// `notifications/cancelled` that arrives before the search starts is not
/// lost: tokens linked later are cancelled immediately, and a request waiting
/// for a search slot is woken through `signal`.
#[derive(Default)]
struct RequestCancellation {
    signal: Arc<CancelSignal>,
    tokens: Vec<rdump::SearchCancellationToken>,
}

impl RequestCancellation {
    fn cancel(&self) {
        self.signal.cancel();
        for token in &self.tokens {
            token.cancel();
        }
    }
}

/// An async-awaitable cancellation flag.
#[derive(Default)]
struct CancelSignal {
    cancelled: AtomicBool,
    notify: Notify,
}

impl CancelSignal {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Completes once [`Self::cancel`] has been called.
    async fn cancelled(&self) {
        let notified = self.notify.notified();
        tokio::pin!(notified);
        // Register before checking the flag, so a cancel between the check and
        // the await is not missed.
        let _registered = notified.as_mut().enable();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

#[derive(Clone)]
struct SearchProgressSink {
    /// The client's token, echoed unchanged (a string or an integer).
    progress_token: Value,
    notifications_tx: Sender<JsonRpcNotification>,
    /// Last `progress` value sent for this request; MCP requires each
    /// notification's value to be larger than the previous one.
    sequence: Arc<AtomicU64>,
}

#[derive(Clone)]
struct SearchProgressEmitter {
    progress_token: Value,
    notifications_tx: Sender<JsonRpcNotification>,
    sequence: Arc<AtomicU64>,
    metrics: Arc<SessionCacheMetrics>,
}

/// Cached continuation sessions keyed by session id.
type SessionMap = HashMap<String, CachedSearchSession>;
/// Shared, lock-protected session cache.
type SharedSessions = Arc<Mutex<SessionMap>>;
/// Progress sinks keyed by JSON-RPC request id.
type SharedProgressSinks = Arc<Mutex<HashMap<String, SearchProgressSink>>>;
/// Cancellation state keyed by JSON-RPC request id.
type SharedCancellations = Arc<Mutex<HashMap<String, RequestCancellation>>>;
/// Result of running the first page of a new search on the blocking pool. A failure
/// keeps rdump's typed classification (see [`rdump::request::classify_error`]).
type FirstPageOutcome = Result<
    (
        rdump::contracts::SearchResponse,
        Option<CachedSearchSession>,
    ),
    types::ContractError,
>;

/// The rdump MCP request handler.
///
/// Cloning is cheap and shares the search limiter, session cache, and progress
/// sinks. Concurrent searches are bounded by `RDUMP_MCP_MAX_CONCURRENT_SEARCHES`;
/// continuation sessions are bounded by `RDUMP_MCP_MAX_CACHED_SESSIONS` and by
/// `RDUMP_MCP_MAX_CACHED_SESSION_BYTES` of estimated pager state
/// (least-recently-used eviction), and expire after
/// `RDUMP_MCP_SESSION_TTL_SECONDS` of inactivity.
#[derive(Clone)]
pub struct RdumpServer {
    search_runtime: rdump::SearchRuntime,
    search_semaphore: Arc<Semaphore>,
    search_sessions: SharedSessions,
    progress_sinks: SharedProgressSinks,
    request_cancellations: SharedCancellations,
    session_metrics: Arc<SessionCacheMetrics>,
    session_ttl: Duration,
    max_cached_sessions: usize,
    max_cached_session_bytes: usize,
}

impl std::fmt::Debug for RdumpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RdumpServer")
            .field(
                "available_search_permits",
                &self.search_semaphore.available_permits(),
            )
            .field("session_ttl", &self.session_ttl)
            .field("max_cached_sessions", &self.max_cached_sessions)
            .field("max_cached_session_bytes", &self.max_cached_session_bytes)
            .finish_non_exhaustive()
    }
}

impl Default for RdumpServer {
    fn default() -> Self {
        Self::with_search_runtime(rdump::SearchRuntime::real_fs())
    }
}

impl RdumpServer {
    /// Constructs an MCP server bound to a caller-supplied search runtime.
    ///
    /// Use this when integrating `rdump` with a virtual workspace backend
    /// rather than the default host filesystem.
    pub fn with_search_runtime(search_runtime: rdump::SearchRuntime) -> Self {
        Self {
            search_runtime,
            search_semaphore: Arc::new(Semaphore::new(default_max_concurrent_searches())),
            search_sessions: Arc::new(Mutex::new(HashMap::new())),
            progress_sinks: Arc::new(Mutex::new(HashMap::new())),
            request_cancellations: Arc::new(Mutex::new(HashMap::new())),
            session_metrics: Arc::new(SessionCacheMetrics::default()),
            session_ttl: default_session_ttl(),
            max_cached_sessions: default_max_cached_sessions(),
            max_cached_session_bytes: default_max_cached_session_bytes(),
        }
    }
    async fn search_tool(
        &self,
        args: SearchArgs,
        request_id: Option<&str>,
    ) -> McpResult<ToolResult> {
        if let Some(token) = args.continuation_token.as_deref() {
            // Bound the token before parsing it: parse errors quote parts of it.
            let parsed = if token.len() > search::MAX_TOKEN_BYTES {
                Err(format!(
                    "continuation_token exceeds the maximum of {} bytes",
                    search::MAX_TOKEN_BYTES
                ))
            } else {
                parse_session_token(token)
            };
            match parsed {
                Ok((session_id, offset)) => {
                    return self
                        .search_session_page(&session_id, offset, request_id)
                        .await;
                },
                Err(message) => {
                    let _previous_invalid = self
                        .session_metrics
                        .invalid_tokens
                        .fetch_add(1, Ordering::Relaxed);
                    return continuation_error_result(message);
                },
            }
        }

        // Building the request may canonicalize `root` against the allow-list,
        // which is filesystem I/O, so it runs on the blocking pool.
        let built = tokio::task::spawn_blocking(move || build_search_request(args))
            .await
            .map_err(|err| {
                McpError::internal(format!("Search setup task {}", join_failure(&err)))
            })?;
        let request = match built {
            Ok(request) => request,
            Err(err) => {
                let error = rdump::request::contract_error(
                    types::ErrorCode::InvalidRequest,
                    err.to_string(),
                    None,
                    false,
                    Some("Provide a non-empty query or at least one preset.".to_string()),
                );
                return tool_error_result(
                    &error,
                    format!("Invalid search request: {}", error.message),
                );
            },
        };
        let queue_wait_started = Instant::now();
        self.prune_expired_sessions();
        // Cancellation contract: the search runs on Tokio's blocking pool, which
        // cannot abort a started closure. The token is linked to the JSON-RPC
        // request, so `notifications/cancelled`, transport shutdown, or a dropped
        // request future (`cancel_on_drop`) fire it and the search stops
        // cooperatively at its next cancellation check; the blocking thread and
        // its search permit are released only then. Completed searches disarm
        // the guard below.
        let cancellation = rdump::SearchCancellationToken::new();
        self.link_cancellation(request_id, &cancellation);
        let mut cancel_on_drop = rdump::CancelOnDrop::new(cancellation.clone());
        let Some(permit) = self.acquire_search_permit(request_id).await? else {
            cancel_on_drop.disarm();
            return search_cancelled_result();
        };
        // The wait for a search slot only: measured after the search, it included the
        // search's own run time, so every slow search reported `queue_overload`.
        let queue_wait_millis = elapsed_millis(queue_wait_started);
        if cancellation.is_cancelled() {
            cancel_on_drop.disarm();
            return search_cancelled_result();
        }
        let task_cancellation = cancellation.clone();
        let progress = request_id.and_then(|request_id| self.progress_emitter(request_id));
        let session_id = SEARCH_SESSION_COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .to_string();
        let pager_session_id = format!("mcp-search-{session_id}");
        let search_runtime = self.search_runtime.clone();

        let response = tokio::task::spawn_blocking(move || -> FirstPageOutcome {
            let _permit = permit;
            let mut pager = rdump::request::SearchRequestPager::with_runtime(
                search_runtime,
                &request,
                pager_session_id,
                Some(task_cancellation.clone()),
            )
            .map_err(|err| rdump::request::classify_error(&err))?;
            let response = pager
                .next_page(|event| {
                    if let Some(progress) = progress.as_ref() {
                        progress.emit(event);
                    }
                })
                .map_err(|err| rdump::request::classify_error(&err))?;
            let resumable = response.next_offset.is_some()
                && !pager.is_finished()
                && !task_cancellation.is_cancelled();
            let session = resumable.then(|| {
                let now = Instant::now();
                CachedSearchSession {
                    pager,
                    cancellation: task_cancellation,
                    created_at: now,
                    last_accessed: now,
                }
            });
            Ok((response, session))
        })
        .await
        .map_err(|err| search_join_error(&err));
        cancel_on_drop.disarm();

        match response {
            Ok(Ok((mut response, session))) => {
                response.stats.semaphore_wait_millis = queue_wait_millis;
                self.maybe_attach_queue_overload_diagnostic(&mut response);
                // Without a cached session (cancelled, or too large to keep),
                // `next_offset` still lets the client rerun from that offset.
                let cached =
                    session.is_some_and(|session| self.insert_session(session_id.clone(), session));
                response.continuation_token = if cached {
                    response
                        .next_offset
                        .map(|offset| format_session_token(&session_id, offset))
                } else {
                    None
                };
                let text = format_search_response_text(&response);
                tool_result(&response, text)
            },
            Ok(Err(error)) | Err(error) => {
                tool_error_result(&error, format!("Search failed: {}", error.message))
            },
        }
    }

    async fn search_session_page(
        &self,
        session_id: &str,
        offset: usize,
        request_id: Option<&str>,
    ) -> McpResult<ToolResult> {
        let queue_wait_started = Instant::now();
        self.prune_expired_sessions();
        // The session's pager was built with its own token; link it to this
        // request so cancelling the page (or dropping this future) stops it.
        // A cancelled page ends the session.
        let session_cancellation = lock_sessions(&self.search_sessions)
            .get(session_id)
            .map(|session| session.cancellation.clone());
        let mut cancel_on_drop = session_cancellation.map(|token| {
            self.link_cancellation(request_id, &token);
            rdump::CancelOnDrop::new(token)
        });
        let Some(permit) = self.acquire_search_permit(request_id).await? else {
            if let Some(guard) = cancel_on_drop.as_mut() {
                guard.disarm();
            }
            return search_cancelled_result();
        };
        let queue_wait_millis = elapsed_millis(queue_wait_started);
        let progress = request_id.and_then(|request_id| self.progress_emitter(request_id));

        let response = tokio::task::spawn_blocking({
            let cache = SessionCacheHandle {
                sessions: Arc::clone(&self.search_sessions),
                ttl: self.session_ttl,
                metrics: Arc::clone(&self.session_metrics),
            };
            let session_id = session_id.to_owned();
            move || -> Result<rdump::contracts::SearchResponse, types::ContractError> {
                let _permit = permit;
                next_session_page(&cache, &session_id, offset, progress.as_ref())
            }
        })
        .await
        .map_err(|err| search_join_error(&err));
        if let Some(guard) = cancel_on_drop.as_mut() {
            guard.disarm();
        }

        // Unknown, expired, or mismatched sessions are reported like every
        // other search failure: as an `isError` tool result, not a JSON-RPC
        // error.
        let mut response = match response {
            Ok(Ok(response)) => response,
            Ok(Err(error)) | Err(error) => {
                let text = if error.field.as_deref() == Some("continuation_token") {
                    format!("Invalid continuation: {}", error.message)
                } else {
                    format!("Search failed: {}", error.message)
                };
                return tool_error_result(&error, text);
            },
        };
        response.stats.semaphore_wait_millis = queue_wait_millis;
        self.maybe_attach_queue_overload_diagnostic(&mut response);
        let text = format_search_response_text(&response);
        tool_result(&response, text)
    }

    /// Registers an in-flight JSON-RPC request so it can be cancelled by id.
    pub(crate) fn begin_request(&self, request_id: String) {
        drop(
            lock_recovering(&self.request_cancellations)
                .insert(request_id, RequestCancellation::default()),
        );
    }

    /// Forgets a finished request's cancellation state.
    pub(crate) fn end_request(&self, request_id: &str) {
        drop(lock_recovering(&self.request_cancellations).remove(request_id));
    }

    /// Cancels the work linked to an in-flight request, including a wait for
    /// a search slot, and drops any continuation session it created. Returns
    /// `false` when no such request is in flight.
    pub(crate) fn cancel_request(&self, request_id: &str) -> bool {
        let guard = lock_recovering(&self.request_cancellations);
        let Some(entry) = guard.get(request_id) else {
            return false;
        };
        entry.cancel();
        drop(guard);
        self.drop_cancelled_sessions();
        true
    }

    /// Cancels every in-flight request (transport shutdown or client gone).
    pub(crate) fn cancel_all_requests(&self) {
        let guard = lock_recovering(&self.request_cancellations);
        for entry in guard.values() {
            entry.cancel();
        }
        drop(guard);
        self.drop_cancelled_sessions();
    }

    /// Waits for a search slot. Returns `None` if `request_id` is cancelled
    /// while waiting, so a cancelled request does not keep its in-flight slot
    /// until unrelated searches finish.
    ///
    /// # Errors
    /// Returns `unavailable` if the search limiter is closed.
    async fn acquire_search_permit(
        &self,
        request_id: Option<&str>,
    ) -> McpResult<Option<OwnedSemaphorePermit>> {
        let signal = request_id.and_then(|request_id| {
            lock_recovering(&self.request_cancellations)
                .get(request_id)
                .map(|entry| Arc::clone(&entry.signal))
        });
        let acquire = Arc::clone(&self.search_semaphore).acquire_owned();
        let permit = match signal {
            None => acquire.await,
            Some(signal) => tokio::select! {
                permit = acquire => permit,
                () = signal.cancelled() => return Ok(None),
            },
        };
        permit
            .map(Some)
            .map_err(|err| McpError::unavailable(format!("Search limiter is closed: {err}")))
    }

    /// Removes cached sessions whose token was cancelled. A session created by
    /// a request whose response was suppressed would otherwise hold a cache
    /// slot until its TTL, with no token ever sent for it.
    fn drop_cancelled_sessions(&self) {
        let mut guard = lock_sessions(&self.search_sessions);
        let cancelled: Vec<String> = guard
            .iter()
            .filter(|(_, session)| session.cancellation.is_cancelled())
            .map(|(session_id, _)| session_id.clone())
            .collect();
        let removed: Vec<CachedSearchSession> = cancelled
            .iter()
            .filter_map(|session_id| guard.remove(session_id))
            .collect();
        drop(guard);
        drop(removed);
    }

    /// Ties `token` to `request_id`'s cancellation; cancels it at once if the
    /// request was already cancelled. A request the transport did not register
    /// (direct handler use) is left unlinked.
    fn link_cancellation(&self, request_id: Option<&str>, token: &rdump::SearchCancellationToken) {
        let Some(request_id) = request_id else {
            return;
        };
        let mut guard = lock_recovering(&self.request_cancellations);
        if let Some(entry) = guard.get_mut(request_id) {
            if entry.signal.is_cancelled() {
                token.cancel();
            }
            entry.tokens.push(token.clone());
        }
    }

    pub(crate) fn register_progress_sink(
        &self,
        request_id: String,
        progress_token: Value,
        notifications_tx: Sender<JsonRpcNotification>,
    ) {
        let _replaced = lock_recovering(&self.progress_sinks).insert(
            request_id,
            SearchProgressSink {
                progress_token,
                notifications_tx,
                sequence: Arc::new(AtomicU64::new(0)),
            },
        );
    }

    pub(crate) fn remove_progress_sink(&self, request_id: &str) {
        let _removed = lock_recovering(&self.progress_sinks).remove(request_id);
    }

    fn progress_emitter(&self, request_id: &str) -> Option<SearchProgressEmitter> {
        lock_recovering(&self.progress_sinks)
            .get(request_id)
            .cloned()
            .map(|sink| SearchProgressEmitter {
                progress_token: sink.progress_token,
                notifications_tx: sink.notifications_tx,
                sequence: sink.sequence,
                metrics: Arc::clone(&self.session_metrics),
            })
    }

    /// Caches a new continuation session, evicting least-recently-used
    /// sessions to stay within the count and byte budgets. Returns `false`
    /// (and drops the session) when it was cancelled or is larger than the
    /// whole byte budget.
    fn insert_session(&self, session_id: String, session: CachedSearchSession) -> bool {
        let new_bytes = session.pager.estimated_state_bytes();
        if new_bytes > self.max_cached_session_bytes {
            let _previous = self
                .session_metrics
                .not_cached_oversize
                .fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let mut guard = lock_sessions(&self.search_sessions);
        // Checked under the cache lock: cancellation cancels the token first
        // and then removes cancelled sessions under this lock, so a cancelled
        // session is never left cached.
        if session.cancellation.is_cancelled() {
            drop(guard);
            return false;
        }
        let mut removed = prune_expired_sessions_locked(
            &mut guard,
            self.session_ttl,
            Instant::now(),
            &self.session_metrics,
        );
        while guard.len() >= self.max_cached_sessions
            || cached_bytes(&guard).saturating_add(new_bytes) > self.max_cached_session_bytes
        {
            let Some(evicted_id) = least_recently_used_session_id(&guard) else {
                break;
            };
            removed.extend(guard.remove(&evicted_id));
            let _previous_evicted = self
                .session_metrics
                .evicted_capacity
                .fetch_add(1, Ordering::Relaxed);
        }
        drop(guard.insert(session_id, session));
        drop(guard);
        // Pagers can hold large result state; free them outside the lock.
        drop(removed);
        let _previous_created = self.session_metrics.created.fetch_add(1, Ordering::Relaxed);
        true
    }

    fn prune_expired_sessions(&self) {
        let mut guard = lock_sessions(&self.search_sessions);
        let removed = prune_expired_sessions_locked(
            &mut guard,
            self.session_ttl,
            Instant::now(),
            &self.session_metrics,
        );
        drop(guard);
        drop(removed);
    }

    fn maybe_attach_queue_overload_diagnostic(
        &self,
        response: &mut rdump::contracts::SearchResponse,
    ) {
        let threshold = queue_overload_threshold_millis();
        if response.stats.semaphore_wait_millis < threshold {
            return;
        }
        response.diagnostics.push(rdump::contracts::SearchDiagnostic {
            level: "warn".to_string(),
            kind: "queue_overload".to_string(),
            message: format!(
                "Search waited {}ms behind the MCP concurrency guard (threshold={}ms). Consider lowering load or raising RDUMP_MCP_MAX_CONCURRENT_SEARCHES.",
                response.stats.semaphore_wait_millis,
                threshold
            ),
            path: None,
        });
        response.stats.diagnostics = response.stats.diagnostics.saturating_add(1);
    }

    fn session_cache_text(&self) -> String {
        let guard = lock_sessions(&self.search_sessions);
        let active_sessions = guard.len();
        let retained_bytes = cached_bytes(&guard);
        let oldest_session_age_seconds = guard
            .values()
            .map(|session| session.created_at.elapsed().as_secs())
            .max()
            .unwrap_or(0);
        drop(guard);

        format!(
            "rdump MCP session cache\nactive_sessions={active_sessions}\nretained_bytes={retained_bytes}\noldest_session_age_seconds={oldest_session_age_seconds}\nsession_ttl_seconds={}\nmax_cached_sessions={}\nmax_cached_session_bytes={}\nsessions_created={}\nevicted_ttl={}\nevicted_capacity={}\nnot_cached_oversize={}\ninvalid_tokens={}\nprogress_dropped={}\nreplies_dropped={}",
            self.session_ttl.as_secs(),
            self.max_cached_sessions,
            self.max_cached_session_bytes,
            self.session_metrics.created.load(Ordering::Relaxed),
            self.session_metrics.evicted_ttl.load(Ordering::Relaxed),
            self.session_metrics
                .evicted_capacity
                .load(Ordering::Relaxed),
            self.session_metrics
                .not_cached_oversize
                .load(Ordering::Relaxed),
            self.session_metrics.invalid_tokens.load(Ordering::Relaxed),
            self.session_metrics
                .progress_dropped
                .load(Ordering::Relaxed),
            self.session_metrics.replies_dropped.load(Ordering::Relaxed),
        )
    }

    /// Counts transport-produced replies dropped for a client not reading stdout.
    pub(crate) fn record_replies_dropped(&self, count: u64) {
        let _previous = self
            .session_metrics
            .replies_dropped
            .fetch_add(count, Ordering::Relaxed);
    }

    fn list_languages_tool(&self) -> McpResult<ToolResult> {
        let response = languages::list_languages();
        let text = languages::format_language_list_text(&response);
        tool_result(&response, text)
    }

    fn describe_language_tool(&self, args: DescribeLanguageArgs) -> McpResult<ToolResult> {
        match languages::describe_language(&args.language) {
            Ok(response) => {
                let text = languages::format_language_text(&response);
                tool_result(&response, text)
            },
            Err(err) => {
                let error = rdump::request::contract_error(
                    types::ErrorCode::UnsupportedLanguage,
                    err.to_string(),
                    Some("language".to_string()),
                    false,
                    Some(
                        "Call list_languages to discover supported names and aliases.".to_string(),
                    ),
                );
                tool_error_result(&error, format!("Unknown language: {}", error.message))
            },
        }
    }

    fn rql_reference_tool(&self) -> McpResult<ToolResult> {
        let response = docs::build_rql_reference();
        let text = docs::format_rql_reference_text();
        tool_result(&response, text)
    }

    fn sdk_reference_tool(&self) -> McpResult<ToolResult> {
        let response = docs::build_sdk_reference();
        let text = docs::format_sdk_reference_text();
        tool_result(&response, text)
    }

    /// Runs `validate_query`: explaining a valid query loads configuration and walks the
    /// server's working directory (see [`Self::run_walking_tool`]).
    async fn validate_query_tool(
        &self,
        args: ValidateQueryArgs,
        request_id: Option<&str>,
    ) -> McpResult<ToolResult> {
        let runtime = self.search_runtime.clone();
        self.run_walking_tool("validate_query", request_id, move |bounds| {
            validate_query_blocking(&runtime, &args, bounds)
        })
        .await
    }

    /// Runs `explain_query` after bounding the preset list: expansion loads configuration
    /// and the preflight walks the server's working directory (see
    /// [`Self::run_walking_tool`]).
    async fn explain_query_tool(
        &self,
        args: ExplainQueryArgs,
        request_id: Option<&str>,
    ) -> McpResult<ToolResult> {
        if let Err(err) = search::check_preset_bounds(&args.presets) {
            return invalid_arguments(&err, "Request at most 64 presets with short names.");
        }
        let runtime = self.search_runtime.clone();
        self.run_walking_tool("explain_query", request_id, move |bounds| {
            explain_query_blocking(&runtime, args, bounds)
        })
        .await
    }

    /// Runs `pack`: builds the request on the blocking pool (allowed-root checks
    /// canonicalize), then searches and renders in a search slot, cancelled with its
    /// request. A pack is stateless: its continuation token names an offset, so no session
    /// is cached.
    async fn pack_tool(&self, args: PackArgs, request_id: Option<&str>) -> McpResult<ToolResult> {
        let built = tokio::task::spawn_blocking(move || pack::build_pack_request(args))
            .await
            .map_err(|err| McpError::internal(format!("Pack setup task {}", join_failure(&err))))?;
        let built = match built {
            Ok(built) => built,
            Err(err) => {
                let error = rdump::request::contract_error(
                    types::ErrorCode::InvalidRequest,
                    err.to_string(),
                    None,
                    false,
                    Some("Check the pack arguments against the tool schema.".to_string()),
                );
                return tool_error_result(
                    &error,
                    format!("Invalid pack request: {}", error.message),
                );
            },
        };
        let cancellation = rdump::SearchCancellationToken::new();
        self.link_cancellation(request_id, &cancellation);
        let mut cancel_on_drop = rdump::CancelOnDrop::new(cancellation.clone());
        let Some(permit) = self.acquire_search_permit(request_id).await? else {
            cancel_on_drop.disarm();
            return search_cancelled_result();
        };
        if cancellation.is_cancelled() {
            cancel_on_drop.disarm();
            return search_cancelled_result();
        }
        let runtime = self.search_runtime.clone();
        let task_cancellation = cancellation.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            rdump::pack::render_pack(&runtime, &built.request, Some(task_cancellation))
                .map(|output| {
                    let response =
                        pack::pack_response(&output, built.fingerprint, built.max_warnings);
                    (output.text, response)
                })
                .map_err(|err| rdump::request::classify_error(&err))
        })
        .await
        .map_err(|err| search_join_error(&err));
        cancel_on_drop.disarm();
        match outcome {
            Ok(Ok((text, response))) => tool_result(&response, text),
            Ok(Err(error)) | Err(error) => {
                tool_error_result(&error, format!("Pack failed: {}", error.message))
            },
        }
    }

    /// Runs a tool whose query explanation walks the repository (`validate_query`,
    /// `explain_query`) the way a search runs: on the blocking pool, in a search slot,
    /// under the server's default execution budget, and cancelled with its request.
    /// Unbounded, 64 concurrent calls ran 64 full walks at once, past the search
    /// concurrency limit, and kept running after `notifications/cancelled`.
    async fn run_walking_tool<F>(
        &self,
        tool: &'static str,
        request_id: Option<&str>,
        work: F,
    ) -> McpResult<ToolResult>
    where
        F: FnOnce(WalkBounds) -> McpResult<ToolResult> + Send + 'static,
    {
        let cancellation = rdump::SearchCancellationToken::new();
        self.link_cancellation(request_id, &cancellation);
        let mut cancel_on_drop = rdump::CancelOnDrop::new(cancellation.clone());
        let Some(permit) = self.acquire_search_permit(request_id).await? else {
            cancel_on_drop.disarm();
            return search_cancelled_result();
        };
        let bounds = WalkBounds {
            cancellation,
            execution_budget_ms: search::server_default_execution_budget_ms(),
        };
        let outcome = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work(bounds)
        })
        .await;
        cancel_on_drop.disarm();
        outcome.map_err(|err| McpError::internal(format!("{tool} task {}", join_failure(&err))))?
    }
}

/// The budget and cancellation that bound a tool's repository walk.
struct WalkBounds {
    cancellation: rdump::SearchCancellationToken,
    execution_budget_ms: Option<u64>,
}

impl WalkBounds {
    fn options(&self, presets: Vec<String>) -> rdump::SearchOptions {
        rdump::SearchOptions {
            presets,
            execution_budget_ms: self.execution_budget_ms,
            ..Default::default()
        }
    }
}

fn validate_query_blocking(
    search_runtime: &rdump::SearchRuntime,
    args: &ValidateQueryArgs,
    bounds: WalkBounds,
) -> McpResult<ToolResult> {
    let response = match rdump::parser::parse_query(&args.query) {
        Ok(_) => {
            let explanation = match rdump::explain_query_with_runtime_and_cancellation(
                search_runtime,
                &args.query,
                &bounds.options(Vec::new()),
                Some(bounds.cancellation.clone()),
            ) {
                Ok(explanation) => Some(explanation),
                // A predicate a search would reject (unknown key, bad size/time/regex/glob
                // value) makes the query invalid; other failures (e.g. configuration) do not.
                Err(err)
                    if rdump::request::explicit_error_code(&err)
                        == Some(types::ErrorCode::QueryValidation) =>
                {
                    let error = rdump::request::classify_error(&err);
                    let text = format!("Query is invalid: {}", error.message);
                    return tool_error_result(&error, text);
                },
                Err(_) => None,
            };
            ValidateQueryResponse {
                schema_version: types::SCHEMA_VERSION.to_string(),
                valid: true,
                normalized_query: explanation
                    .as_ref()
                    .map(|explanation| explanation.effective_query.clone()),
                warnings: explanation
                    .map(|explanation| explanation.notes)
                    .unwrap_or_default(),
                errors: Vec::new(),
            }
        },
        Err(err) => ValidateQueryResponse {
            schema_version: types::SCHEMA_VERSION.to_string(),
            valid: false,
            normalized_query: None,
            warnings: Vec::new(),
            // Same code as `search` gives the same query (rdump classifies every parse
            // failure as query validation).
            errors: vec![rdump::request::contract_error(
                types::ErrorCode::QueryValidation,
                err.to_string(),
                Some("query".to_string()),
                false,
                Some("Use explain_query to inspect the normalized query and stages.".to_string()),
            )],
        },
    };

    let text = if response.valid {
        if response.warnings.is_empty() {
            "Query is valid.".to_string()
        } else {
            format!(
                "Query is valid with {} warning(s).",
                response.warnings.len()
            )
        }
    } else {
        format!(
            "Query is invalid: {}",
            response
                .errors
                .first()
                .map(|error| error.message.as_str())
                .unwrap_or("unknown error")
        )
    };

    match response.errors.first() {
        Some(error) if !response.valid => tool_error_result(error, text),
        Some(_) | None => tool_result(&response, text),
    }
}

fn explain_query_blocking(
    search_runtime: &rdump::SearchRuntime,
    args: ExplainQueryArgs,
    bounds: WalkBounds,
) -> McpResult<ToolResult> {
    let options = bounds.options(args.presets);
    match rdump::explain_query_with_runtime_and_cancellation(
        search_runtime,
        &args.query,
        &options,
        Some(bounds.cancellation),
    ) {
        Ok(response) => {
            let text = format!(
                "Effective query: {}\nEstimated cost: {}\nStages: {}",
                response.effective_query,
                response.estimated_cost,
                response
                    .stages
                    .iter()
                    .map(|stage| stage.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            tool_result(&response, text)
        },
        Err(err) => {
            let error = rdump::request::classify_error(&err);
            tool_error_result(&error, format!("Explain failed: {}", error.message))
        },
    }
}

/// A decoded continuation token: session id and the page offset it resumes at.
type SessionCursor = (String, usize);

fn parse_session_token(token: &str) -> Result<SessionCursor, String> {
    let mut parts = token.splitn(5, ':');
    let prefix = parts
        .next()
        .ok_or_else(|| "Continuation token is missing a prefix.".to_string())?;
    if prefix != SESSION_TOKEN_PREFIX {
        return Err(format!(
            "Unsupported continuation token prefix `{prefix}`; expected `{SESSION_TOKEN_PREFIX}`."
        ));
    }
    let version = parts
        .next()
        .ok_or_else(|| "Continuation token is missing a version.".to_string())?;
    if version != SESSION_TOKEN_VERSION {
        return Err(format!(
            "Continuation token version `{version}` is not supported by this server. Expected `{SESSION_TOKEN_VERSION}`."
        ));
    }
    let session_id = parts
        .next()
        .ok_or_else(|| "Continuation token is missing a session id.".to_string())?
        .to_string();
    let offset = parts
        .next()
        .ok_or_else(|| "Continuation token is missing an offset.".to_string())?
        .parse::<usize>()
        .map_err(|err| format!("Continuation token offset is not a valid integer: {err}."))?;
    let checksum = parts
        .next()
        .ok_or_else(|| "Continuation token is missing its staleness checksum.".to_string())?;
    let expected = session_token_checksum(&session_id, offset);
    let parsed = u64::from_str_radix(checksum, 16)
        .map_err(|err| format!("Continuation token checksum is malformed: {err}."))?;
    if parsed != expected {
        return Err(
            "Continuation token checksum does not match. It may be stale, mistyped, or from a different server version."
                .to_string(),
        );
    }
    Ok((session_id, offset))
}

fn format_session_token(session_id: &str, offset: usize) -> String {
    format!(
        "{SESSION_TOKEN_PREFIX}:{SESSION_TOKEN_VERSION}:{session_id}:{offset}:{:016x}",
        session_token_checksum(session_id, offset)
    )
}

/// Staleness check for continuation tokens, not tamper protection: the hash is
/// unkeyed and session ids are sequential, so a client can forge a matching
/// token. It only catches tokens from another schema/token version or a
/// mangled offset; a forged token still has to name a live session in this
/// process and match its cursor.
fn session_token_checksum(session_id: &str, offset: usize) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    rdump::contracts::SCHEMA_VERSION.hash(&mut hasher);
    SESSION_TOKEN_VERSION.hash(&mut hasher);
    session_id.hash(&mut hasher);
    offset.hash(&mut hasher);
    hasher.finish()
}

/// Removes sessions idle for longer than `session_ttl` as of `now` and returns
/// them, so the caller can drop the (possibly large) pagers after unlocking.
fn prune_expired_sessions_locked(
    sessions: &mut HashMap<String, CachedSearchSession>,
    session_ttl: Duration,
    now: Instant,
    metrics: &SessionCacheMetrics,
) -> Vec<CachedSearchSession> {
    let expired: Vec<_> = sessions
        .iter()
        .filter(|(_, session)| session_expired(session, session_ttl, now))
        .map(|(session_id, _)| session_id.clone())
        .collect();
    let mut removed = Vec::with_capacity(expired.len());
    for session_id in expired {
        removed.extend(sessions.remove(&session_id));
        let _previous_expired = metrics.evicted_ttl.fetch_add(1, Ordering::Relaxed);
    }
    removed
}

/// Whether `session` has been idle for longer than `session_ttl` as of `now`.
fn session_expired(session: &CachedSearchSession, session_ttl: Duration, now: Instant) -> bool {
    now.saturating_duration_since(session.last_accessed) > session_ttl
}

fn least_recently_used_session_id(
    sessions: &HashMap<String, CachedSearchSession>,
) -> Option<String> {
    sessions
        .iter()
        .min_by_key(|(_, session)| session.last_accessed)
        .map(|(session_id, _)| session_id.clone())
}

/// What a blocking continuation-page task needs from the session cache.
struct SessionCacheHandle {
    sessions: SharedSessions,
    ttl: Duration,
    metrics: Arc<SessionCacheMetrics>,
}

/// Serves the next page of a cached continuation session.
///
/// The session is taken out of the cache while its page runs, so the cache
/// lock is never held across a search (other requests are not serialized
/// behind it). A concurrent request for the same session sees it as unknown.
/// After the page, the session is reinserted unless it is finished or was
/// cancelled; it is also reinserted after a search error, matching the
/// previous behavior of keeping a session whose page failed.
fn next_session_page(
    cache: &SessionCacheHandle,
    session_id: &str,
    offset: usize,
    progress: Option<&SearchProgressEmitter>,
) -> Result<rdump::contracts::SearchResponse, types::ContractError> {
    let now = Instant::now();
    let mut cached = {
        let mut guard = lock_sessions(&cache.sessions);
        let expired = prune_expired_sessions_locked(&mut guard, cache.ttl, now, &cache.metrics);
        let Some(cached) = guard.remove(session_id) else {
            drop(guard);
            drop(expired);
            return Err(continuation_error(format!(
                "Unknown continuation session `{session_id}`"
            )));
        };
        drop(guard);
        drop(expired);
        if session_expired(&cached, cache.ttl, now) {
            let _previous_expired = cache.metrics.evicted_ttl.fetch_add(1, Ordering::Relaxed);
            return Err(continuation_error(format!(
                "Continuation session `{session_id}` expired after {}s of inactivity",
                cache.ttl.as_secs()
            )));
        }
        let cursor = cached.pager.current_offset();
        if offset != cursor {
            drop(lock_sessions(&cache.sessions).insert(session_id.to_owned(), cached));
            return Err(continuation_error(format!(
                "Continuation offset `{offset}` does not match the live session cursor `{cursor}`"
            )));
        }
        cached
    };

    cached.last_accessed = Instant::now();
    let page = cached.pager.next_page(|event| {
        if let Some(progress) = progress {
            progress.emit(event);
        }
    });
    let finished = cached.cancellation.is_cancelled()
        || match &page {
            Ok(response) => response.next_offset.is_none() || cached.pager.is_finished(),
            Err(_) => false,
        };
    if !finished {
        let mut guard = lock_sessions(&cache.sessions);
        // Rechecked under the lock: a cancel that lands after the check above
        // removes cancelled sessions only after taking this lock.
        if !cached.cancellation.is_cancelled() {
            drop(guard.insert(session_id.to_owned(), cached));
        }
        drop(guard);
    }
    // A page that fails keeps rdump's classification (a budget, I/O, or cancellation
    // failure is not an unusable continuation token).
    let mut response = page.map_err(|err| rdump::request::classify_error(&err))?;
    if !finished {
        response.continuation_token = response
            .next_offset
            .map(|next| format_session_token(session_id, next));
    }
    Ok(response)
}

/// Locks the session cache. If a previous holder panicked, the cached pagers
/// may be mid-update, so the cache is discarded (clients get "unknown session"
/// and rerun) and the poison flag is cleared.
fn lock_sessions(sessions: &Mutex<SessionMap>) -> MutexGuard<'_, SessionMap> {
    match sessions.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            guard.clear();
            sessions.clear_poison();
            guard
        },
    }
}

/// Locks a mutex whose data stays consistent even if a holder panicked
/// (single insert/remove/get operations on a map).
fn lock_recovering<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Milliseconds elapsed since `start`, saturating at `u64::MAX`.
fn elapsed_millis(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

impl SearchProgressEmitter {
    /// Sends one `notifications/progress` for `event`.
    ///
    /// `progress` is a per-request sequence number (1, 2, 3, ...), so it
    /// increases with every notification as MCP requires; the phase and its
    /// counts are in `message`, because the phases' own counts restart (for
    /// example `discover` 4000/4000 is followed by `materialize` 0).
    /// `total` is sent only with the final notification.
    fn emit(&self, event: &rdump::contracts::ProgressEvent) {
        let (message, finished) = match event {
            rdump::contracts::ProgressEvent::Started {
                root,
                queue_wait_millis,
                ..
            } => (
                format!("started search under `{root}` (queue_wait_ms={queue_wait_millis})"),
                false,
            ),
            rdump::contracts::ProgressEvent::Phase {
                name,
                completed_items,
                total_items,
                ..
            } => (
                match total_items {
                    Some(total) => format!("phase `{name}` {completed_items}/{total}"),
                    None => format!("phase `{name}` {completed_items}"),
                },
                false,
            ),
            rdump::contracts::ProgressEvent::Result {
                path,
                emitted_results,
                ..
            } => (
                format!("emitted result {emitted_results} for `{path}`"),
                false,
            ),
            rdump::contracts::ProgressEvent::Finished {
                returned_files,
                returned_matches,
                truncated,
                ..
            } => (
                format!(
                    "finished (files={returned_files}, matches={returned_matches}, truncated={truncated})"
                ),
                true,
            ),
            // `ProgressEvent` is non-exhaustive: events added later are not
            // forwarded until this server knows how to render them.
            rdump::contracts::ProgressEvent::Unknown | _ => return,
        };
        let progress = self
            .sequence
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let mut params = serde_json::json!({
            "progressToken": self.progress_token,
            "progress": progress,
            "message": message,
        });
        if finished && let Some(object) = params.as_object_mut() {
            drop(object.insert("total".to_owned(), Value::from(progress)));
        }
        let notification =
            JsonRpcNotification::new("notifications/progress".to_string(), Some(params));
        // Progress is advisory: when the bounded notification queue is full
        // (slow client) or closed (session ending), the update is dropped
        // rather than blocking the search thread. See `stdio` module docs.
        match self.notifications_tx.try_send(notification) {
            Ok(()) | Err(TrySendError::Closed(_)) => {},
            Err(TrySendError::Full(_)) => {
                let _previous = self
                    .metrics
                    .progress_dropped
                    .fetch_add(1, Ordering::Relaxed);
            },
        }
    }
}

impl McpHandler for RdumpServer {
    fn server_info(&self) -> ServerInfo {
        ServerInfo::new("rdump", env!("CARGO_PKG_VERSION"))
            .with_description("Search codebases using rdump and RQL. Structured outputs are versioned with schema_version=rdump.v2.")
    }

    fn list_tools(&self) -> Vec<Tool> {
        vec![
            Tool::new(
                "search",
                "Search codebases using rdump + RQL. Output modes: paths|matches|snippets|full|summary|outline. A null limit means the server maximum.",
            )
            .with_schema(tool_schema::<SearchArgs>())
            .read_only(),
            Tool::new(
                "pack",
                "Search and return one prompt-ready document (XML or Markdown): a summary, a tree of the packed files, one document per result (full text, snippets or outline; optional git diffs and comment removal) and optional instructions. Cut to limits.max_results / max_total_bytes / max_total_tokens; page with continuation_token.",
            )
            .with_schema(tool_schema::<PackArgs>())
            .read_only(),
            Tool::new(
                "list_languages",
                "List supported languages and extensions for rdump semantic predicates.",
            )
            .with_schema(ToolInputSchema::empty())
            .read_only(),
            Tool::new(
                "validate_query",
                "Validate an RQL query string without executing a search.",
            )
            .with_schema(tool_schema::<ValidateQueryArgs>())
            .read_only(),
            Tool::new(
                "explain_query",
                "Explain preset expansion, predicate classes, and evaluation stages for an RQL query.",
            )
            .with_schema(tool_schema::<ExplainQueryArgs>())
            .read_only(),
            Tool::new(
                "describe_language",
                "Describe predicates available for a specific language (name or extension).",
            )
            .with_schema(tool_schema::<DescribeLanguageArgs>())
            .read_only(),
            Tool::new(
                "rql_reference",
                "Reference for rdump Query Language (RQL), predicates, and syntax.",
            )
            .with_schema(ToolInputSchema::empty())
            .read_only(),
            Tool::new(
                "sdk_reference",
                "Reference for the rdump SDK: SearchOptions, functions, and result types.",
            )
            .with_schema(ToolInputSchema::empty())
            .read_only(),
            Tool::new(
                "capability_metadata",
                "Describe output modes, default limits, stability tiers, and schema version for rdump.",
            )
            .with_schema(ToolInputSchema::empty())
            .read_only(),
            Tool::new(
                "predicate_catalog",
                "Machine-readable predicate catalog including aliases and deprecated spellings.",
            )
            .with_schema(ToolInputSchema::empty())
            .read_only(),
            Tool::new(
                "language_matrix",
                "Machine-readable language capability matrix with support tiers and predicate coverage.",
            )
            .with_schema(ToolInputSchema::empty())
            .read_only(),
        ]
    }

    fn list_resources(&self) -> Vec<Resource> {
        vec![
            Resource::new("rdump://docs/rql", "rql_reference")
                .with_description("RQL reference documentation")
                .with_mime_type("text/plain"),
            Resource::new("rdump://docs/sdk", "sdk_reference")
                .with_description("rdump SDK reference documentation")
                .with_mime_type("text/plain"),
            Resource::new("rdump://docs/languages", "languages")
                .with_description("Supported languages and aliases")
                .with_mime_type("text/plain"),
            Resource::new("rdump://docs/examples", "examples")
                .with_description("Sample RQL queries")
                .with_mime_type("text/plain"),
            Resource::new("rdump://docs/runtime", "runtime")
                .with_description("Runtime troubleshooting and operator guide")
                .with_mime_type("text/plain"),
            Resource::new("rdump://docs/stdio", "stdio_guide")
                .with_description("MCP stdio deployment and integration guide")
                .with_mime_type("text/plain"),
            Resource::new("rdump://docs/session-cache", "session_cache")
                .with_description("Session-cache limits, TTL, and live eviction counters")
                .with_mime_type("text/plain"),
            Resource::new("rdump://docs/schema-examples", "schema_examples")
                .with_description("Sample MCP request and response payloads")
                .with_mime_type("text/plain"),
            Resource::new("rdump://docs/stability", "stability")
                .with_description("CLI, SDK, and MCP stability policy")
                .with_mime_type("text/plain"),
            Resource::new("rdump://docs/capabilities", "capabilities")
                .with_description("Structured capability metadata and stability tiers")
                .with_mime_type("application/json"),
            Resource::new("rdump://docs/predicates", "predicate_catalog")
                .with_description(
                    "Machine-readable predicate catalog with aliases and deprecated spellings",
                )
                .with_mime_type("application/json"),
            Resource::new("rdump://docs/language-matrix", "language_matrix")
                .with_description("Machine-readable language capability matrix with support tiers")
                .with_mime_type("application/json"),
            Resource::new("rdump://config/active", "active_config")
                .with_description("Merged rdump config visible from the current working directory")
                .with_mime_type("application/json"),
            Resource::new("rdump://config/presets", "presets")
                .with_description("Merged preset table from the active config")
                .with_mime_type("application/json"),
        ]
    }

    fn list_prompts(&self) -> Vec<Prompt> {
        vec![
            Prompt::new(
                "onboarding",
                "Orient an agent to rdump capabilities, safety defaults, and query workflow.",
            ),
            Prompt::new(
                "search_workflow",
                "Guide an agent through validate -> explain -> search with conservative defaults.",
            ),
        ]
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        args: Value,
        ctx: &'a RequestContext,
    ) -> impl Future<Output = McpResult<ToolResult>> + Send + 'a {
        let name = name.to_string();
        async move {
            match name.as_str() {
                "search" => match parse_args(args) {
                    Ok(args) => self.search_tool(args, Some(ctx.request_id.as_str())).await,
                    Err(err) => invalid_arguments(
                        &err,
                        "Check the tool schema for supported arguments and enums.",
                    ),
                },
                "pack" => match parse_args(args) {
                    Ok(args) => self.pack_tool(args, Some(ctx.request_id.as_str())).await,
                    Err(err) => invalid_arguments(
                        &err,
                        "Check the tool schema for supported arguments and enums.",
                    ),
                },
                "list_languages" => self.list_languages_tool(),
                "validate_query" => match parse_args(args) {
                    Ok(args) => {
                        self.validate_query_tool(args, Some(ctx.request_id.as_str()))
                            .await
                    },
                    Err(err) => {
                        invalid_arguments(&err, "Provide a JSON object with a `query` string.")
                    },
                },
                "explain_query" => match parse_args(args) {
                    Ok(args) => {
                        self.explain_query_tool(args, Some(ctx.request_id.as_str()))
                            .await
                    },
                    Err(err) => invalid_arguments(
                        &err,
                        "Provide a JSON object with `query` and optional `presets`.",
                    ),
                },
                "describe_language" => match parse_args(args) {
                    Ok(args) => self.describe_language_tool(args),
                    Err(err) => {
                        invalid_arguments(&err, "Provide a JSON object with a `language` string.")
                    },
                },
                "rql_reference" => self.rql_reference_tool(),
                "sdk_reference" => self.sdk_reference_tool(),
                "capability_metadata" => tool_result(
                    &rdump::request::capability_metadata(),
                    "rdump capability metadata".to_string(),
                ),
                "predicate_catalog" => tool_result(
                    &rdump::request::predicate_catalog(),
                    "rdump predicate catalog".to_string(),
                ),
                "language_matrix" => tool_result(
                    &rdump::request::language_capability_matrix(),
                    "rdump language capability matrix".to_string(),
                ),
                // MCP 2025-06-18 ("Error Handling" under Tools): an unknown tool is
                // `-32602` Invalid params; turbomcp's `tool_not_found` is `-32001`.
                _ => Err(McpError::invalid_params(format!("Unknown tool: {name}"))),
            }
        }
    }

    fn read_resource<'a>(
        &'a self,
        uri: &'a str,
        _ctx: &'a RequestContext,
    ) -> impl Future<Output = McpResult<ResourceResult>> + Send + 'a {
        let uri = uri.to_string();
        async move {
            match uri.as_str() {
                "rdump://docs/rql" => {
                    Ok(ResourceResult::text(uri, docs::format_rql_reference_text()))
                },
                "rdump://docs/sdk" => {
                    Ok(ResourceResult::text(uri, docs::format_sdk_reference_text()))
                },
                "rdump://docs/languages" => Ok(ResourceResult::text(
                    uri,
                    languages::format_language_list_text(&languages::list_languages()),
                )),
                "rdump://docs/examples" => Ok(ResourceResult::text(
                    uri,
                    docs::build_rql_reference().examples.join("\n"),
                )),
                "rdump://docs/runtime" => Ok(ResourceResult::text(
                    uri,
                    include_str!("../docs/runtime-guide.md").to_string(),
                )),
                "rdump://docs/stdio" => Ok(ResourceResult::text(
                    uri,
                    include_str!("../docs/mcp-stdio-guide.md").to_string(),
                )),
                "rdump://docs/session-cache" => {
                    Ok(ResourceResult::text(uri, self.session_cache_text()))
                },
                "rdump://docs/schema-examples" => Ok(ResourceResult::text(
                    uri,
                    docs::format_schema_examples_text(),
                )),
                "rdump://docs/stability" => Ok(ResourceResult::text(
                    uri,
                    include_str!("../docs/stability.md").to_string(),
                )),
                "rdump://docs/capabilities" => Ok(ResourceResult::text(
                    uri,
                    json_resource_text(&rdump::request::capability_metadata())?,
                )),
                "rdump://docs/predicates" => Ok(ResourceResult::text(
                    uri,
                    json_resource_text(&rdump::request::predicate_catalog())?,
                )),
                "rdump://docs/language-matrix" => Ok(ResourceResult::text(
                    uri,
                    json_resource_text(&rdump::request::language_capability_matrix())?,
                )),
                "rdump://config/active" => Ok(ResourceResult::text(
                    uri,
                    json_resource_text(&load_config_blocking().await?)?,
                )),
                "rdump://config/presets" => Ok(ResourceResult::text(
                    uri,
                    json_resource_text(&load_config_blocking().await?.presets)?,
                )),
                _ => Err(McpError::resource_not_found(&uri)),
            }
        }
    }

    fn get_prompt<'a>(
        &'a self,
        name: &'a str,
        _args: Option<Value>,
        _ctx: &'a RequestContext,
    ) -> impl Future<Output = McpResult<PromptResult>> + Send + 'a {
        let name = name.to_string();
        async move {
            match name.as_str() {
                "onboarding" => Ok(PromptResult::user(
                    "Start with `capability_metadata`, then `list_languages`, `validate_query`, and `explain_query` before a broad search. Prefer `output=summary` or `snippets`, keep default limits unless you need more, and inspect `schema_version` plus `error_mode` in responses.",
                )),
                "search_workflow" => Ok(PromptResult::user(
                    "1. Validate the query.\n2. Explain it to confirm preset expansion and cost.\n3. Search with `output=summary` first.\n4. Use `output=outline` for definition signatures without bodies, and escalate to `snippets` or `full` only when needed; set `limits.max_total_tokens` to fit your context window and page with `continuation_token`. When you need the files as one document for a prompt, call `pack` with the same query.\n5. Respect `schema_version`, diagnostics, and typed error codes in structured output.",
                )),
                // MCP 2025-06-18 (Prompts, "Error Handling"): an invalid prompt name is
                // `-32602` Invalid params; turbomcp's `prompt_not_found` is `-32003`.
                _ => Err(McpError::invalid_params(format!("Unknown prompt: {name}"))),
            }
        }
    }
}

/// Serves a default [`RdumpServer`] (host filesystem) over stdin/stdout until
/// stdin closes.
///
/// # Errors
/// Returns an error if the stdio transport fails; see [`stdio::run`].
pub async fn run_stdio() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    check_environment()?;
    stdio::run(RdumpServer::default()).await?;
    Ok(())
}

/// Numeric settings the server reads (the `RDUMP_MCP_*` set and the rdump fallback it uses)
/// and whether `0` is a meaningful value
/// (`0` disables the default budget and skips the shutdown drain).
const NUMERIC_ENV_VARS: &[(&str, bool)] = &[
    ("RDUMP_MCP_MAX_CONCURRENT_SEARCHES", false),
    // The fallback for the search-slot count when the variable above is unset (read by
    // `rdump::default_max_concurrent_searches`).
    ("RDUMP_MAX_CONCURRENT_SEARCHES", false),
    ("RDUMP_MCP_SESSION_TTL_SECONDS", false),
    ("RDUMP_MCP_MAX_CACHED_SESSIONS", false),
    (MAX_CACHED_SESSION_BYTES_ENV, false),
    ("RDUMP_MCP_QUEUE_OVERLOAD_MILLIS", false),
    (stdio::SHUTDOWN_DRAIN_ENV, true),
    (search::MAX_EXECUTION_BUDGET_ENV, false),
    (search::DEFAULT_EXECUTION_BUDGET_ENV, true),
];

/// Rejects a numeric `RDUMP_MCP_*` setting that does not parse, so a typo
/// such as `60s` fails at startup instead of silently using the default.
///
/// # Errors
/// Returns a message naming the first invalid variable.
fn check_environment() -> Result<(), String> {
    for &(name, allow_zero) in NUMERIC_ENV_VARS {
        check_numeric_setting(name, std::env::var_os(name).as_deref(), allow_zero)?;
    }
    Ok(())
}

/// Checks one setting's value; unset is always valid.
///
/// # Errors
/// Returns a message naming `name` when the value is not a non-negative
/// integer (a positive one when `allow_zero` is false).
fn check_numeric_setting(
    name: &str,
    value: Option<&std::ffi::OsStr>,
    allow_zero: bool,
) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    let expected = if allow_zero {
        "a non-negative integer"
    } else {
        "a positive integer"
    };
    let parsed = value
        .to_str()
        .and_then(|text| text.trim().parse::<u64>().ok());
    match parsed {
        Some(0) if !allow_zero => Err(format!("{name} must be {expected}, got `0`")),
        Some(_) => Ok(()),
        None => Err(format!(
            "{name} must be {expected}, got `{}`",
            value.to_string_lossy()
        )),
    }
}

/// Loads the merged rdump configuration on the blocking pool (file I/O); a
/// missing or unreadable config yields the default, as before.
async fn load_config_blocking() -> McpResult<rdump::config::Config> {
    tokio::task::spawn_blocking(|| rdump::config::load_config().unwrap_or_default())
        .await
        .map_err(|err| McpError::internal(format!("config load task {}", join_failure(&err))))
}

/// How a blocking task ended without a result, for an error message.
///
/// A panic's payload is not included: it can carry internal details (a slicing panic quotes
/// the string it sliced), and the transport withholds handler panic payloads for the same
/// reason.
fn join_failure(err: &tokio::task::JoinError) -> &'static str {
    if err.is_panic() {
        "panicked"
    } else {
        "was cancelled before it finished"
    }
}

/// The contract error for a search task that did not return.
fn search_join_error(err: &tokio::task::JoinError) -> types::ContractError {
    rdump::request::contract_error(
        types::ErrorCode::AsyncJoin,
        format!("Search task {}", join_failure(err)),
        None,
        true,
        Some("Retry the request or lower concurrent search load.".to_string()),
    )
}

/// The tool result for a continuation token or session that cannot be used.
fn continuation_error_result(message: String) -> McpResult<ToolResult> {
    let error = continuation_error(message);
    tool_error_result(&error, format!("Invalid continuation: {}", error.message))
}

/// The `invalid_request` error for an unusable `continuation_token`.
fn continuation_error(message: String) -> types::ContractError {
    rdump::request::contract_error(
        types::ErrorCode::InvalidRequest,
        message,
        Some("continuation_token".to_string()),
        false,
        Some("Rerun the search without `continuation_token` (use `offset` to resume).".to_string()),
    )
}

/// The tool result for a search cancelled before it started executing.
fn search_cancelled_result() -> McpResult<ToolResult> {
    let error = rdump::request::contract_error(
        types::ErrorCode::SearchCancelled,
        "Search was cancelled before it started".to_string(),
        None,
        true,
        None,
    );
    tool_error_result(&error, format!("Search cancelled: {}", error.message))
}

/// A positive numeric `RDUMP_MCP_*` setting, parsed as [`check_environment`]
/// validates it (surrounding whitespace is ignored); `None` when unset, zero,
/// or invalid.
fn positive_env_setting<T: std::str::FromStr + PartialOrd + Default>(name: &str) -> Option<T> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<T>().ok())
        .filter(|value| *value > T::default())
}

/// Largest `RDUMP_MCP_MAX_CONCURRENT_SEARCHES` used; larger values are lowered
/// to it. The value sizes a Tokio semaphore, which panics past its own maximum
/// (`usize::MAX >> 3`), so `usize::MAX` crashed the server at startup. The
/// same bound as `rdump`'s `RDUMP_MAX_CONCURRENT_SEARCHES`.
const MAX_CONCURRENT_SEARCHES_SETTING: usize = 1 << 20;

fn default_max_concurrent_searches() -> usize {
    positive_env_setting("RDUMP_MCP_MAX_CONCURRENT_SEARCHES")
        .map(|value: usize| value.min(MAX_CONCURRENT_SEARCHES_SETTING))
        .unwrap_or_else(rdump::default_max_concurrent_searches)
}

fn default_session_ttl() -> Duration {
    positive_env_setting("RDUMP_MCP_SESSION_TTL_SECONDS")
        .map_or_else(|| Duration::from_secs(15 * 60), Duration::from_secs)
}

fn default_max_cached_sessions() -> usize {
    positive_env_setting("RDUMP_MCP_MAX_CACHED_SESSIONS").unwrap_or(16)
}

/// Environment variable bounding the estimated pager state of all cached
/// continuation sessions, in bytes.
const MAX_CACHED_SESSION_BYTES_ENV: &str = "RDUMP_MCP_MAX_CACHED_SESSION_BYTES";

/// Default for [`MAX_CACHED_SESSION_BYTES_ENV`]: 256 MiB.
const DEFAULT_MAX_CACHED_SESSION_BYTES: usize = 256 * 1024 * 1024;

fn default_max_cached_session_bytes() -> usize {
    cached_session_bytes_from(std::env::var(MAX_CACHED_SESSION_BYTES_ENV).ok().as_deref())
}

/// The session byte budget for an [`MAX_CACHED_SESSION_BYTES_ENV`] value:
/// a positive integer, or the default when unset, empty, zero, or invalid.
fn cached_session_bytes_from(value: Option<&str>) -> usize {
    value
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_MAX_CACHED_SESSION_BYTES)
}

/// Total estimated pager state of the cached sessions.
fn cached_bytes(sessions: &SessionMap) -> usize {
    sessions
        .values()
        .map(|session| session.pager.estimated_state_bytes())
        .fold(0, usize::saturating_add)
}

fn queue_overload_threshold_millis() -> u64 {
    positive_env_setting("RDUMP_MCP_QUEUE_OVERLOAD_MILLIS").unwrap_or(200)
}

fn tool_schema<T: schemars::JsonSchema>() -> ToolInputSchema {
    ToolInputSchema::from_value(Value::from(schemars::schema_for!(T)))
}

/// Pretty-prints a resource payload as JSON text.
fn json_resource_text<T: Serialize>(value: &T) -> McpResult<String> {
    serde_json::to_string_pretty(value)
        .map_err(|err| McpError::serialization(format!("Failed to render resource: {err}")))
}

/// The `InvalidRequest` tool error for arguments that do not match a tool's schema.
fn invalid_arguments(err: &McpError, hint: &str) -> McpResult<ToolResult> {
    let error = rdump::request::contract_error(
        types::ErrorCode::InvalidRequest,
        err.to_string(),
        None,
        false,
        Some(hint.to_string()),
    );
    tool_error_result(&error, format!("Invalid arguments: {}", error.message))
}

fn parse_args<T: DeserializeOwned>(args: Value) -> McpResult<T> {
    let args = match args {
        Value::Null => Value::Object(serde_json::Map::default()),
        other @ (Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_)) => other,
    };

    serde_json::from_value(args)
        .map_err(|err| McpError::invalid_params(format!("Invalid arguments: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Result, anyhow};
    use rdump::backend::{
        BackendFileType, BackendMetadata, BackendPathIdentity, DiscoveryReport, DiscoveryRequest,
        SearchBackend,
    };
    use rdump::contracts::{LimitValue, Limits, OutputMode, SearchItem, SearchResponse};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    /// Virtual file bytes and metadata keyed by root-relative path.
    type FakeFiles = BTreeMap<PathBuf, (Vec<u8>, BackendMetadata)>;

    /// Virtual identities are `/`-joined on every platform; `Path::join` would insert `\` on Windows.
    fn virtual_path(root: &Path, relative: &Path) -> PathBuf {
        PathBuf::from(format!("{}/{}", root.display(), relative.display()))
    }

    #[derive(Debug)]
    struct FakeBackend {
        root: PathBuf,
        files: FakeFiles,
    }

    impl FakeBackend {
        fn new(root: PathBuf, files: impl IntoIterator<Item = (PathBuf, Vec<u8>)>) -> Self {
            let files = files
                .into_iter()
                .map(|(relative, bytes)| {
                    let metadata = BackendMetadata {
                        size_bytes: u64::try_from(bytes.len()).expect("fixture size fits u64"),
                        modified_unix_millis: Some(1_700_000_000_000),
                        readonly: false,
                        permissions_display: "-rw-r--r--".to_string(),
                        file_type: BackendFileType::File,
                        stable_token: Some(format!("token:{}", relative.display())),
                        device_id: None,
                        inode: None,
                    };
                    (relative, (bytes, metadata))
                })
                .collect();
            Self { root, files }
        }

        fn relative_key(&self, path: &Path) -> Result<PathBuf> {
            if let Ok(relative) = path.strip_prefix(&self.root) {
                return Ok(relative.to_path_buf());
            }
            if self.files.contains_key(path) {
                return Ok(path.to_path_buf());
            }
            Err(anyhow!("unknown virtual path {}", path.display()))
        }
    }

    impl SearchBackend for FakeBackend {
        fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
            if root == self.root {
                Ok(self.root.clone())
            } else {
                Err(anyhow!("unexpected root {}", root.display()))
            }
        }

        fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport> {
            if request.root != self.root {
                return Err(anyhow!("unexpected root {}", request.root.display()));
            }

            let candidates = self
                .files
                .keys()
                .cloned()
                .map(|relative| BackendPathIdentity {
                    display_path: relative.clone(),
                    resolved_path: virtual_path(&self.root, &relative),
                    root_relative_path: Some(relative),
                    resolution: rdump::PathResolution::Canonical,
                })
                .collect();

            Ok(DiscoveryReport {
                candidates,
                ..Default::default()
            })
        }

        fn normalize_path(
            &self,
            root: &Path,
            _display_root: &Path,
            path: &Path,
        ) -> Result<BackendPathIdentity> {
            if root != self.root {
                return Err(anyhow!("unexpected root {}", root.display()));
            }
            let relative = self.relative_key(path)?;
            Ok(BackendPathIdentity {
                display_path: relative.clone(),
                resolved_path: virtual_path(&self.root, &relative),
                root_relative_path: Some(relative),
                resolution: rdump::PathResolution::Canonical,
            })
        }

        fn stat(&self, path: &Path) -> Result<BackendMetadata> {
            let relative = self.relative_key(path)?;
            self.files
                .get(&relative)
                .map(|(_, metadata)| metadata.clone())
                .ok_or_else(|| anyhow!("missing metadata for {}", path.display()))
        }

        fn read_bytes(&self, path: &Path) -> Result<Vec<u8>> {
            let relative = self.relative_key(path)?;
            self.files
                .get(&relative)
                .map(|(bytes, _)| bytes.clone())
                .ok_or_else(|| anyhow!("missing content for {}", path.display()))
        }
    }

    fn decode_response(result: ToolResult) -> SearchResponse {
        serde_json::from_value(
            result
                .structured_content
                .expect("search tool should emit structured content"),
        )
        .expect("structured content should decode as SearchResponse")
    }

    /// A runtime over a virtual tree of `count` files that each match `contains:hello`.
    fn hello_runtime(count: usize) -> (rdump::SearchRuntime, PathBuf) {
        let root = PathBuf::from("/virtual");
        let files = (0..count).map(|index| {
            (
                PathBuf::from(format!("f{index}.txt")),
                format!("hello {index}\n").into_bytes(),
            )
        });
        let runtime =
            rdump::SearchRuntime::with_backend(Arc::new(FakeBackend::new(root.clone(), files)));
        (runtime, root)
    }

    /// Search arguments returning one path per page, so every search over more
    /// than one file leaves a cached continuation session.
    fn one_per_page(root: &Path) -> SearchArgs {
        SearchArgs {
            query: Some("contains:hello".to_string()),
            root: Some(root.display().to_string()),
            output: Some(OutputMode::Paths),
            limits: Some(
                serde_json::from_value(serde_json::json!({ "max_results": 1 }))
                    .expect("limits literal"),
            ),
            ..SearchArgs::default()
        }
    }

    #[tokio::test]
    async fn idle_sessions_expire_only_after_the_ttl() {
        let (runtime, root) = hello_runtime(3);
        let server = RdumpServer::with_search_runtime(runtime);
        let first = decode_response(
            server
                .search_tool(one_per_page(&root), None)
                .await
                .expect("first page"),
        );
        assert!(first.continuation_token.is_some(), "search should be paged");

        let ttl = Duration::from_secs(60);
        let mut guard = lock_sessions(&server.search_sessions);
        let accessed = guard
            .values()
            .map(|session| session.last_accessed)
            .max()
            .expect("one cached session");
        let kept = prune_expired_sessions_locked(
            &mut guard,
            ttl,
            accessed + Duration::from_secs(59),
            &server.session_metrics,
        );
        assert!(
            kept.is_empty(),
            "a session idle for less than the TTL is kept"
        );
        assert_eq!(guard.len(), 1);
        let expired = prune_expired_sessions_locked(
            &mut guard,
            ttl,
            accessed + Duration::from_secs(61),
            &server.session_metrics,
        );
        drop(guard);
        assert_eq!(expired.len(), 1, "a session idle past the TTL is removed");
        assert_eq!(
            server.session_metrics.evicted_ttl.load(Ordering::Relaxed),
            1,
            "TTL evictions are counted"
        );
    }

    #[tokio::test]
    async fn the_least_recently_used_session_is_evicted_at_capacity() {
        let (runtime, root) = hello_runtime(3);
        let mut server = RdumpServer::with_search_runtime(runtime);
        server.max_cached_sessions = 1;

        let first = decode_response(
            server
                .search_tool(one_per_page(&root), None)
                .await
                .expect("first search"),
        );
        let second = decode_response(
            server
                .search_tool(one_per_page(&root), None)
                .await
                .expect("second search"),
        );
        assert_eq!(lock_sessions(&server.search_sessions).len(), 1);
        assert_eq!(
            server
                .session_metrics
                .evicted_capacity
                .load(Ordering::Relaxed),
            1,
            "the older session is evicted to make room"
        );

        let resume = |token: Option<String>| SearchArgs {
            continuation_token: token,
            ..SearchArgs::default()
        };
        let evicted = server
            .search_tool(resume(first.continuation_token), None)
            .await
            .expect("an unusable token is a tool error, not a protocol error");
        assert_eq!(
            evicted.is_error,
            Some(true),
            "the evicted session can no longer be resumed"
        );
        let live = decode_response(
            server
                .search_tool(resume(second.continuation_token), None)
                .await
                .expect("the newer session resumes"),
        );
        assert_eq!(live.results.len(), 1);
    }

    #[test]
    fn a_cancellation_received_before_the_search_starts_still_applies() {
        let server = RdumpServer::default();
        server.begin_request("7".to_string());
        assert!(
            server.cancel_request("7"),
            "a registered request can be cancelled"
        );
        let token = rdump::SearchCancellationToken::new();
        server.link_cancellation(Some("7"), &token);
        assert!(
            token.is_cancelled(),
            "a token linked after cancellation is cancelled"
        );

        server.end_request("7");
        assert!(
            !server.cancel_request("7"),
            "a finished request is no longer cancellable"
        );
        assert!(!server.cancel_request("unknown"));
    }

    #[test]
    fn cancel_all_requests_cancels_every_linked_token() {
        let server = RdumpServer::default();
        let tokens: Vec<_> = (0..3)
            .map(|index| {
                let id = index.to_string();
                server.begin_request(id.clone());
                let token = rdump::SearchCancellationToken::new();
                server.link_cancellation(Some(&id), &token);
                token
            })
            .collect();
        server.cancel_all_requests();
        assert!(
            tokens
                .iter()
                .all(rdump::SearchCancellationToken::is_cancelled)
        );
    }

    #[tokio::test]
    async fn cancelling_a_request_drops_the_session_it_cached() {
        let (runtime, root) = hello_runtime(3);
        let server = RdumpServer::with_search_runtime(runtime);
        server.begin_request("5".to_string());
        let first = decode_response(
            server
                .search_tool(one_per_page(&root), Some("5"))
                .await
                .expect("first page"),
        );
        assert!(first.continuation_token.is_some(), "search should be paged");
        assert_eq!(lock_sessions(&server.search_sessions).len(), 1);

        // The cancel lands after the page was cached but before the transport
        // finished the request: its response is suppressed, so nobody holds
        // the token and the session must not linger until its TTL.
        assert!(server.cancel_request("5"));
        assert!(
            lock_sessions(&server.search_sessions).is_empty(),
            "the cancelled request's session is dropped"
        );
    }

    #[tokio::test]
    async fn a_session_larger_than_the_byte_budget_is_not_cached() {
        let (runtime, root) = hello_runtime(3);
        let mut server = RdumpServer::with_search_runtime(runtime);
        server.max_cached_session_bytes = 1;
        let first = decode_response(
            server
                .search_tool(one_per_page(&root), None)
                .await
                .expect("first page"),
        );
        assert!(first.next_offset.is_some(), "the search is still paged");
        assert!(
            first.continuation_token.is_none(),
            "no token is issued for a session that was not kept"
        );
        assert!(lock_sessions(&server.search_sessions).is_empty());
        assert_eq!(
            server
                .session_metrics
                .not_cached_oversize
                .load(Ordering::Relaxed),
            1
        );
    }

    #[tokio::test]
    async fn the_byte_budget_evicts_the_least_recently_used_session() {
        let (runtime, root) = hello_runtime(3);
        let mut server = RdumpServer::with_search_runtime(runtime);
        let _first = server
            .search_tool(one_per_page(&root), None)
            .await
            .expect("first page");
        let one_session = cached_bytes(&lock_sessions(&server.search_sessions));
        assert!(one_session > 0, "a paged session retains state");

        // Room for exactly one session's state, far below the count limit. The slack covers
        // a longer session id: ids come from a process-wide counter shared with concurrent
        // tests, and when it crossed a power of ten (`mcp-search-9` then `mcp-search-10`)
        // the second session was one byte over an exact budget and was not cached at all,
        // so nothing was evicted (a flake seen once in 20 runs). Each session carries at
        // least 256 bytes of fixed overhead, so two never fit in the slack.
        server.max_cached_session_bytes = one_session + 32;
        let _second = server
            .search_tool(one_per_page(&root), None)
            .await
            .expect("second page");
        assert_eq!(lock_sessions(&server.search_sessions).len(), 1);
        assert_eq!(
            server
                .session_metrics
                .evicted_capacity
                .load(Ordering::Relaxed),
            1,
            "the older session is evicted to stay within the byte budget"
        );
    }

    #[tokio::test]
    async fn a_cancelled_search_is_not_cached_as_a_session() {
        let (runtime, root) = hello_runtime(3);
        let server = RdumpServer::with_search_runtime(runtime);
        server.begin_request("9".to_string());
        assert!(server.cancel_request("9"));
        let result = server
            .search_tool(one_per_page(&root), Some("9"))
            .await
            .expect("tool result");
        assert_eq!(
            result.is_error,
            Some(true),
            "a pre-cancelled search reports an error"
        );
        assert!(
            lock_sessions(&server.search_sessions).is_empty(),
            "a cancelled search leaves no session"
        );
    }

    #[test]
    fn dropped_progress_notifications_are_counted() {
        let metrics = Arc::new(SessionCacheMetrics::default());
        let (notifications_tx, _notifications_rx) = tokio::sync::mpsc::channel(1);
        let emitter = SearchProgressEmitter {
            progress_token: Value::from("p"),
            notifications_tx,
            sequence: Arc::new(AtomicU64::new(0)),
            metrics: Arc::clone(&metrics),
        };
        let event = phase_event("evaluate", 1, None);
        emitter.emit(&event);
        emitter.emit(&event);
        emitter.emit(&event);
        assert_eq!(
            metrics.progress_dropped.load(Ordering::Relaxed),
            2,
            "events beyond the queue capacity are dropped and counted"
        );
    }

    fn phase_event(
        name: &str,
        completed: usize,
        total: Option<usize>,
    ) -> rdump::contracts::ProgressEvent {
        serde_json::from_value(serde_json::json!({
            "kind": "phase",
            "session_id": "s",
            "name": name,
            "completed_items": completed,
            "total_items": total,
        }))
        .expect("phase event literal")
    }

    /// Audit (a5): an unusable continuation token was a JSON-RPC `-32600`
    /// error while every other search failure is an `isError` tool result.
    #[tokio::test]
    async fn a_malformed_continuation_token_is_a_tool_error() {
        let server = RdumpServer::default();
        let result = server
            .search_tool(
                SearchArgs {
                    continuation_token: Some("not-a-token".to_string()),
                    ..SearchArgs::default()
                },
                None,
            )
            .await
            .expect("a tool result, not a protocol error");
        assert_eq!(result.is_error, Some(true));
        assert_eq!(
            server
                .session_metrics
                .invalid_tokens
                .load(Ordering::Relaxed),
            1
        );
    }

    /// The error code a failed tool result reports, if any.
    fn tool_error_code(result: &ToolResult) -> Option<String> {
        let value = serde_json::to_value(result).expect("serialize the result");
        value
            .pointer("/structuredContent/error/code")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    /// Rust-OE CLI-2 / INPUT-7: `validate_query` called a query "valid" when a search
    /// rejects it (an invalid size, time, regex, or glob value, or an unknown predicate),
    /// and `search`/`explain_query` reported such values as `search_execution` failures
    /// because they classified by message text instead of the error's explicit class.
    #[tokio::test]
    async fn queries_a_search_rejects_are_invalid_for_every_tool() {
        let server = RdumpServer::default();
        for query in [
            "size:abc",
            "modified:E",
            "changed:--output=x",
            "matches:\"(\"",
            "name:\"[[\"",
            "bogus:x",
        ] {
            let validated = server
                .validate_query_tool(
                    ValidateQueryArgs {
                        query: query.to_string(),
                    },
                    None,
                )
                .await
                .expect("a tool result");
            assert_eq!(validated.is_error, Some(true), "validate_query {query}");
            assert_eq!(
                tool_error_code(&validated).as_deref(),
                Some("query_validation"),
                "validate_query {query}"
            );

            let explained = server
                .explain_query_tool(
                    ExplainQueryArgs {
                        query: query.to_string(),
                        presets: Vec::new(),
                    },
                    None,
                )
                .await
                .expect("a tool result");
            assert_eq!(
                tool_error_code(&explained).as_deref(),
                Some("query_validation"),
                "explain_query {query}"
            );

            let searched = server
                .search_tool(
                    SearchArgs {
                        query: Some(query.to_string()),
                        root: Some(env!("CARGO_MANIFEST_DIR").to_string()),
                        ..SearchArgs::default()
                    },
                    None,
                )
                .await
                .expect("a tool result");
            assert_eq!(
                tool_error_code(&searched).as_deref(),
                Some("query_validation"),
                "search {query}"
            );
        }
    }

    /// A query that does not parse gets the same error code from every tool (eighth-pass
    /// audit: `validate_query` said `query_syntax` while `search` said `query_validation`).
    #[tokio::test]
    async fn a_query_that_does_not_parse_has_one_error_code_for_every_tool() {
        let server = RdumpServer::default();
        for query in ["(ext:rs", "ext:rs &", "&& name:x"] {
            let validated = server
                .validate_query_tool(
                    ValidateQueryArgs {
                        query: query.to_string(),
                    },
                    None,
                )
                .await
                .expect("a tool result");
            let searched = server
                .search_tool(
                    SearchArgs {
                        query: Some(query.to_string()),
                        root: Some(env!("CARGO_MANIFEST_DIR").to_string()),
                        ..SearchArgs::default()
                    },
                    None,
                )
                .await
                .expect("a tool result");
            assert_eq!(validated.is_error, Some(true), "validate_query {query}");
            assert_eq!(searched.is_error, Some(true), "search {query}");
            assert_eq!(
                tool_error_code(&validated).as_deref(),
                Some("query_validation"),
                "validate_query {query}"
            );
            assert_eq!(
                tool_error_code(&validated),
                tool_error_code(&searched),
                "{query}"
            );
        }
    }

    /// Rust-OE INPUT-1/INPUT-6: the continuation token was parsed, and its prefix echoed
    /// into the error, before the field bound ran, so a 100 KB token came back in the
    /// reply. Over-long tokens are rejected by the bound without being parsed or echoed.
    #[tokio::test]
    async fn an_over_long_continuation_token_is_rejected_by_its_bound() {
        let server = RdumpServer::default();
        let result = server
            .search_tool(
                SearchArgs {
                    continuation_token: Some("A".repeat(search::MAX_TOKEN_BYTES + 1)),
                    ..SearchArgs::default()
                },
                None,
            )
            .await
            .expect("a tool result, not a protocol error");
        assert_eq!(result.is_error, Some(true));
        let text = serde_json::to_string(&result).expect("serialize the result");
        assert!(
            text.contains("continuation_token exceeds the maximum of 512 bytes"),
            "{text}"
        );
        assert!(
            !text.contains(&"A".repeat(64)),
            "the token is not echoed: {}",
            text.len()
        );
    }

    /// A numeric setting that does not parse fails startup and names the
    /// variable (it used to fall back to the default silently).
    #[test]
    fn invalid_numeric_settings_are_rejected_by_name() {
        let os = |text: &str| std::ffi::OsString::from(text);
        assert!(check_numeric_setting("V", None, false).is_ok());
        assert!(check_numeric_setting("V", Some(&os("60000")), false).is_ok());
        assert!(check_numeric_setting("V", Some(&os(" 5 ")), false).is_ok());
        assert!(check_numeric_setting("V", Some(&os("0")), true).is_ok());
        for bad in ["60s", "", "-1", "1.5", "ten"] {
            let err = check_numeric_setting("RDUMP_MCP_X", Some(&os(bad)), true)
                .expect_err("unparsable values are rejected");
            assert!(
                err.contains("RDUMP_MCP_X") && err.contains(bad),
                "the message names the variable and value: {err}"
            );
        }
        assert!(
            check_numeric_setting("V", Some(&os("0")), false).is_err(),
            "zero is rejected where it has no meaning"
        );
        assert!(
            NUMERIC_ENV_VARS
                .iter()
                .any(|(name, _)| *name == search::MAX_EXECUTION_BUDGET_ENV),
            "the budget ceiling is checked at startup"
        );
    }

    #[test]
    fn the_session_byte_budget_override_is_parsed_and_validated() {
        assert_eq!(cached_session_bytes_from(Some("4096")), 4096);
        for ignored in [None, Some("0"), Some("x")] {
            assert_eq!(
                cached_session_bytes_from(ignored),
                DEFAULT_MAX_CACHED_SESSION_BYTES,
                "{ignored:?} keeps the default"
            );
        }
    }

    /// The session-cache resource reports the live cache and its settings.
    #[tokio::test]
    async fn the_session_cache_resource_reports_live_counts() {
        let (runtime, root) = hello_runtime(3);
        let mut server = RdumpServer::with_search_runtime(runtime);
        server.max_cached_session_bytes = 123_456_789;
        let before = server.session_cache_text();
        assert!(before.contains("active_sessions=0"), "{before}");
        drop(
            server
                .search_tool(one_per_page(&root), None)
                .await
                .expect("search"),
        );
        let text = server.session_cache_text();
        for expected in [
            "active_sessions=1",
            "sessions_created=1",
            "max_cached_session_bytes=123456789",
            "progress_dropped=0",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
        assert!(
            !text.contains("retained_bytes=0\n"),
            "a cached pager retains state: {text}"
        );
    }

    /// Expired sessions are pruned when the server prunes, not only lazily on
    /// the next insert.
    #[tokio::test]
    async fn prune_expired_sessions_removes_idle_sessions() {
        let (runtime, root) = hello_runtime(3);
        let mut server = RdumpServer::with_search_runtime(runtime);
        server.session_ttl = Duration::from_millis(1);
        drop(
            server
                .search_tool(one_per_page(&root), None)
                .await
                .expect("search"),
        );
        assert_eq!(lock_sessions(&server.search_sessions).len(), 1);
        std::thread::sleep(Duration::from_millis(20));
        server.prune_expired_sessions();
        assert!(
            lock_sessions(&server.search_sessions).is_empty(),
            "the idle session is pruned"
        );
        assert_eq!(
            server.session_metrics.evicted_ttl.load(Ordering::Relaxed),
            1
        );
    }

    /// `explain_query` expands the requested presets (an unknown one fails).
    #[tokio::test]
    async fn explain_query_expands_the_requested_presets() {
        let server = RdumpServer::default();
        let result = server
            .explain_query_tool(
                ExplainQueryArgs {
                    query: "ext:rs".to_string(),
                    presets: vec!["rdump-test-preset-that-does-not-exist".to_string()],
                },
                None,
            )
            .await
            .expect("tool result");
        assert_eq!(
            result.is_error,
            Some(true),
            "an unknown preset is reported, so presets are not ignored"
        );
    }

    /// MCP: the progress token is echoed unchanged (an integer stays an
    /// integer) and `progress` increases with every notification, even though
    /// phase counts restart (`discover` 4000/4000, then `materialize` 0).
    #[test]
    fn progress_echoes_the_token_and_only_increases() {
        let (notifications_tx, mut notifications_rx) = tokio::sync::mpsc::channel(16);
        let emitter = SearchProgressEmitter {
            progress_token: serde_json::json!(42),
            notifications_tx,
            sequence: Arc::new(AtomicU64::new(0)),
            metrics: Arc::new(SessionCacheMetrics::default()),
        };
        emitter.emit(&phase_event("discover", 4000, Some(4000)));
        emitter.emit(&phase_event("materialize", 0, None));
        emitter.emit(&phase_event("evaluate", 3, Some(4000)));
        let finished: rdump::contracts::ProgressEvent = serde_json::from_value(serde_json::json!({
            "kind": "finished",
            "session_id": "s",
            "returned_files": 0,
            "returned_matches": 0,
            "truncated": false,
        }))
        .expect("finished event literal");
        emitter.emit(&finished);

        let mut params = Vec::new();
        while let Ok(notification) = notifications_rx.try_recv() {
            params.push(notification.params.expect("progress params"));
        }
        let tokens: Vec<_> = params
            .iter()
            .map(|p| p.get("progressToken").cloned())
            .collect();
        assert!(
            tokens
                .iter()
                .all(|token| token == &Some(serde_json::json!(42))),
            "the integer token is echoed as an integer: {tokens:?}"
        );
        let progress: Vec<u64> = params
            .iter()
            .filter_map(|p| p.get("progress").and_then(Value::as_u64))
            .collect();
        assert_eq!(
            progress,
            vec![1, 2, 3, 4],
            "strictly increasing: {params:?}"
        );
        assert_eq!(
            params
                .last()
                .and_then(|p| p.get("total"))
                .and_then(Value::as_u64),
            Some(4),
            "the final notification completes the total: {params:?}"
        );
        assert!(
            params.first().and_then(|p| p.get("total")).is_none(),
            "no total before the end: {params:?}"
        );
    }

    #[tokio::test]
    async fn explain_query_rejects_more_presets_than_search_accepts() {
        let server = RdumpServer::default();
        let presets = (0..=search::MAX_PRESETS)
            .map(|index| format!("p{index}"))
            .collect();
        let result = server
            .explain_query_tool(
                ExplainQueryArgs {
                    query: "ext:rs".to_string(),
                    presets,
                },
                None,
            )
            .await
            .expect("tool result");
        assert_eq!(result.is_error, Some(true), "65 presets must be rejected");
    }

    #[tokio::test]
    async fn search_tool_uses_supplied_runtime_across_continuation_pages() {
        let root = PathBuf::from("/virtual");
        let runtime = rdump::SearchRuntime::with_backend(Arc::new(FakeBackend::new(
            root.clone(),
            [
                (PathBuf::from("a.txt"), b"hello from a\n".to_vec()),
                (PathBuf::from("b.txt"), b"hello from b\n".to_vec()),
            ],
        )));
        let server = RdumpServer::with_search_runtime(runtime);

        let first = decode_response(
            server
                .search_tool(
                    SearchArgs {
                        query: Some("contains:hello".to_string()),
                        root: Some(root.display().to_string()),
                        presets: None,
                        no_ignore: None,
                        hidden: None,
                        max_depth: None,
                        sql_dialect: None,
                        sql_strict: None,
                        output: Some(OutputMode::Paths),
                        limits: Some(Limits {
                            max_results: LimitValue::Value(1),
                            max_matches_per_file: LimitValue::Unlimited,
                            max_bytes_per_file: LimitValue::Unlimited,
                            max_total_bytes: LimitValue::Unlimited,
                            max_total_tokens: LimitValue::Unset,
                            max_match_bytes: LimitValue::Unlimited,
                            max_snippet_bytes: LimitValue::Unlimited,
                            max_errors: LimitValue::Unlimited,
                        }),
                        context_lines: None,
                        error_mode: None,
                        skip_errors: None,
                        execution_budget_ms: None,
                        semantic_budget_ms: None,
                        max_semantic_matches_per_file: None,
                        language_override: None,
                        semantic_match_mode: None,
                        snippet_mode: None,
                        semantic_strict: None,
                        strict_path_resolution: None,
                        snapshot_drift_detection: None,
                        ignore_debug: None,
                        language_debug: None,
                        sql_trace: None,
                        execution_profile: None,
                        offset: None,
                        continuation_token: None,
                        path_display: None,
                        line_endings: None,
                        include_match_text: None,
                        outline_all: None,
                        token_estimator: None,
                    },
                    None,
                )
                .await
                .expect("first page should succeed"),
        );

        assert_eq!(first.results.len(), 1);
        let SearchItem::Path {
            path,
            fingerprint,
            file,
            ..
        } = first.results.first().expect("first page has a result")
        else {
            panic!("expected path item");
        };
        assert_eq!(path, "a.txt");
        assert_eq!(fingerprint, "token:a.txt");
        assert_eq!(file.resolved_path, "/virtual/a.txt");
        let continuation = first
            .continuation_token
            .clone()
            .expect("first page should produce continuation token");

        let second = decode_response(
            server
                .search_tool(
                    SearchArgs {
                        query: None,
                        root: None,
                        presets: None,
                        no_ignore: None,
                        hidden: None,
                        max_depth: None,
                        sql_dialect: None,
                        sql_strict: None,
                        output: None,
                        limits: None,
                        context_lines: None,
                        error_mode: None,
                        skip_errors: None,
                        execution_budget_ms: None,
                        semantic_budget_ms: None,
                        max_semantic_matches_per_file: None,
                        language_override: None,
                        semantic_match_mode: None,
                        snippet_mode: None,
                        semantic_strict: None,
                        strict_path_resolution: None,
                        snapshot_drift_detection: None,
                        ignore_debug: None,
                        language_debug: None,
                        sql_trace: None,
                        execution_profile: None,
                        offset: None,
                        continuation_token: Some(continuation),
                        path_display: None,
                        line_endings: None,
                        include_match_text: None,
                        outline_all: None,
                        token_estimator: None,
                    },
                    None,
                )
                .await
                .expect("continuation page should succeed"),
        );

        assert_eq!(second.results.len(), 1);
        let SearchItem::Path {
            path: second_path,
            fingerprint: second_fingerprint,
            ..
        } = second.results.first().expect("second page has a result")
        else {
            panic!("expected path item");
        };
        assert_eq!(second_path, "b.txt");
        assert_eq!(second_fingerprint, "token:b.txt");
        let final_token = second
            .continuation_token
            .clone()
            .expect("second page should retain a terminal continuation probe");

        let terminal = decode_response(
            server
                .search_tool(
                    SearchArgs {
                        query: None,
                        root: None,
                        presets: None,
                        no_ignore: None,
                        hidden: None,
                        max_depth: None,
                        sql_dialect: None,
                        sql_strict: None,
                        output: None,
                        limits: None,
                        context_lines: None,
                        error_mode: None,
                        skip_errors: None,
                        execution_budget_ms: None,
                        semantic_budget_ms: None,
                        max_semantic_matches_per_file: None,
                        language_override: None,
                        semantic_match_mode: None,
                        snippet_mode: None,
                        semantic_strict: None,
                        strict_path_resolution: None,
                        snapshot_drift_detection: None,
                        ignore_debug: None,
                        language_debug: None,
                        sql_trace: None,
                        execution_profile: None,
                        offset: None,
                        continuation_token: Some(final_token),
                        path_display: None,
                        line_endings: None,
                        include_match_text: None,
                        outline_all: None,
                        token_estimator: None,
                    },
                    None,
                )
                .await
                .expect("terminal continuation page should succeed"),
        );

        assert!(terminal.results.is_empty());
        assert!(terminal.continuation_token.is_none());
    }

    /// Tools with fixed output and the tools whose arguments are schema-checked.
    const STATIC_TOOLS: [&str; 6] = [
        "list_languages",
        "rql_reference",
        "sdk_reference",
        "capability_metadata",
        "predicate_catalog",
        "language_matrix",
    ];
    const ARGUMENT_TOOLS: [&str; 4] = [
        "search",
        "validate_query",
        "explain_query",
        "describe_language",
    ];

    #[tokio::test]
    async fn call_tool_dispatches_every_static_tool() {
        let server = RdumpServer::default();
        let ctx = RequestContext::stdio();
        for name in STATIC_TOOLS {
            let result = server
                .call_tool(name, Value::Null, &ctx)
                .await
                .unwrap_or_else(|err| panic!("{name} failed: {err}"));
            assert_ne!(result.is_error, Some(true), "{name} succeeds");
            assert!(
                result.structured_content.is_some(),
                "{name} returns structured content"
            );
        }
    }

    #[tokio::test]
    async fn call_tool_reports_schema_mismatches_as_invalid_arguments() {
        let server = RdumpServer::default();
        let ctx = RequestContext::stdio();
        for name in ARGUMENT_TOOLS {
            let result = server
                .call_tool(name, serde_json::json!({ "query": 5, "language": 5 }), &ctx)
                .await
                .unwrap_or_else(|err| panic!("{name} failed: {err}"));
            assert_eq!(
                result.is_error,
                Some(true),
                "{name} rejects a non-string field"
            );
            let text = serde_json::to_string(&result.content).expect("serialize content");
            assert!(
                text.contains("Invalid arguments"),
                "{name} explains the rejection: {text}"
            );
        }
    }

    #[tokio::test]
    async fn call_tool_rejects_an_unknown_tool() {
        let server = RdumpServer::default();
        let result = server
            .call_tool("no_such_tool", Value::Null, &RequestContext::stdio())
            .await;
        let err = result.expect_err("unknown tools are a protocol error");
        // Eighth-pass audit: this was turbomcp's `-32001`, not the spec's `-32602`.
        assert_eq!(err.jsonrpc_code(), -32602, "{err}");
        assert!(err.to_string().contains("no_such_tool"), "{err}");

        let prompt = server
            .get_prompt("no_such_prompt", None, &RequestContext::stdio())
            .await
            .expect_err("unknown prompts are a protocol error");
        assert_eq!(prompt.jsonrpc_code(), -32602, "{prompt}");
    }

    #[tokio::test]
    async fn read_resource_serves_every_listed_uri_and_rejects_others() {
        let server = RdumpServer::default();
        let ctx = RequestContext::stdio();
        for uri in [
            "rdump://docs/rql",
            "rdump://docs/sdk",
            "rdump://docs/languages",
            "rdump://docs/examples",
            "rdump://docs/runtime",
            "rdump://docs/stdio",
            "rdump://docs/session-cache",
            "rdump://docs/schema-examples",
            "rdump://docs/stability",
            "rdump://docs/capabilities",
            "rdump://docs/predicates",
            "rdump://docs/language-matrix",
            "rdump://config/active",
            "rdump://config/presets",
        ] {
            let resource = server
                .read_resource(uri, &ctx)
                .await
                .unwrap_or_else(|err| panic!("{uri} failed: {err}"));
            let text = serde_json::to_string(&resource).expect("serialize resource");
            assert!(text.len() > uri.len(), "{uri} returns content: {text}");
        }
        assert!(
            server
                .read_resource("rdump://docs/missing", &ctx)
                .await
                .is_err(),
            "unknown resources are rejected"
        );
    }

    /// The structured error of an `isError` tool result.
    fn tool_error(result: &ToolResult) -> types::ContractError {
        assert_eq!(result.is_error, Some(true), "expected a tool error");
        let content = result
            .structured_content
            .clone()
            .expect("tool errors carry structured content");
        serde_json::from_value(content.get("error").cloned().expect("an error field"))
            .expect("an error envelope")
    }

    /// Eighth-pass audit (OBS): a failed search was flattened into a
    /// `tool_execution_failed` string and re-classified by keyword, so an undefined
    /// preset (`invalid_request` in rdump, CLI exit 2) came back as `search_execution`,
    /// a broken config file as `search_execution` instead of `config`, a missing root
    /// whose path contains "query" as `query_validation`, and every message carried
    /// turbomcp's `Tool 'search' failed: … (operation: tool_execution)` wrapper.
    #[tokio::test]
    async fn a_failed_search_keeps_rdumps_error_class() {
        let server = RdumpServer::default();
        let root = tempfile::tempdir().expect("tempdir");
        let preset = server
            .search_tool(
                SearchArgs {
                    query: Some("ext:rs".to_string()),
                    root: Some(root.path().display().to_string()),
                    presets: Some(vec!["no-such-preset".to_string()]),
                    ..SearchArgs::default()
                },
                None,
            )
            .await
            .expect("a tool result");
        let preset = tool_error(&preset);
        assert_eq!(preset.code, types::ErrorCode::InvalidRequest, "{preset:?}");
        assert!(
            !preset.message.contains("Tool 'search' failed")
                && !preset.message.contains("operation: tool_execution"),
            "no transport wrapper in the contract message: {}",
            preset.message
        );

        let missing_root = root.path().join("query_results");
        let missing = server
            .search_tool(
                SearchArgs {
                    query: Some("ext:rs".to_string()),
                    root: Some(missing_root.display().to_string()),
                    ..SearchArgs::default()
                },
                None,
            )
            .await
            .expect("a tool result");
        let missing = tool_error(&missing);
        assert_ne!(
            missing.code,
            types::ErrorCode::QueryValidation,
            "a path containing `query` is not a query problem: {missing:?}"
        );
        assert!(
            missing.message.contains("os error"),
            "the io cause is kept: {}",
            missing.message
        );

        // The public `search::run_search*` helpers kept only the top-level message.
        let request = build_search_request(SearchArgs {
            query: Some("ext:rs".to_string()),
            root: Some(missing_root.display().to_string()),
            ..SearchArgs::default()
        })
        .expect("a well-formed request");
        let helper = search::run_search(request).expect_err("the root is missing");
        assert!(helper.to_string().contains("os error"), "{helper}");

        let explain = server
            .explain_query_tool(
                ExplainQueryArgs {
                    query: "ext:rs".to_string(),
                    presets: vec!["no-such-preset".to_string()],
                },
                None,
            )
            .await
            .expect("a tool result");
        let explain = tool_error(&explain);
        assert_eq!(
            explain.code,
            types::ErrorCode::InvalidRequest,
            "{explain:?}"
        );
    }

    /// A backend whose reads of one file fail, for a page that fails mid-session.
    #[derive(Debug)]
    struct FailingRead {
        inner: FakeBackend,
        failing: PathBuf,
    }

    impl SearchBackend for FailingRead {
        fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
            self.inner.normalize_root(root)
        }
        fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport> {
            self.inner.discover(request)
        }
        fn normalize_path(
            &self,
            root: &Path,
            display_root: &Path,
            path: &Path,
        ) -> Result<BackendPathIdentity> {
            self.inner.normalize_path(root, display_root, path)
        }
        fn stat(&self, path: &Path) -> Result<BackendMetadata> {
            self.inner.stat(path)
        }
        fn read_bytes(&self, path: &Path) -> Result<Vec<u8>> {
            if path.ends_with(&self.failing) {
                return Err(anyhow::Error::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "denied",
                ))
                .context(format!("failed to read {}", path.display())));
            }
            self.inner.read_bytes(path)
        }
    }

    /// Eighth-pass audit (OBS): a continuation page that failed in the search itself
    /// (here an I/O error under `fail_fast`) was reported as an unusable
    /// `continuation_token` (`invalid_request`, "rerun without the token").
    #[tokio::test]
    async fn a_failing_continuation_page_is_not_an_invalid_token() {
        let root = PathBuf::from("/virtual");
        let backend = FailingRead {
            inner: FakeBackend::new(
                root.clone(),
                [
                    (PathBuf::from("a.txt"), b"hello a\n".to_vec()),
                    (PathBuf::from("b.txt"), b"hello b\n".to_vec()),
                ],
            ),
            failing: PathBuf::from("b.txt"),
        };
        let server =
            RdumpServer::with_search_runtime(rdump::SearchRuntime::with_backend(Arc::new(backend)));
        let first = decode_response(
            server
                .search_tool(
                    SearchArgs {
                        error_mode: Some(types::ErrorMode::FailFast),
                        ..one_per_page(&root)
                    },
                    None,
                )
                .await
                .expect("first page"),
        );
        let token = first.continuation_token.expect("the search is paged");
        let second = server
            .search_tool(
                SearchArgs {
                    continuation_token: Some(token),
                    ..SearchArgs::default()
                },
                None,
            )
            .await
            .expect("a tool result");
        let error = tool_error(&second);
        assert_eq!(error.code, types::ErrorCode::SearchExecution, "{error:?}");
        assert_ne!(error.field.as_deref(), Some("continuation_token"));
        assert!(error.message.contains("denied"), "{}", error.message);
    }

    /// A backend whose reads take `delay`, for a search that runs longer than the
    /// queue-overload threshold.
    #[derive(Debug)]
    struct SlowRead {
        inner: FakeBackend,
        delay: Duration,
    }

    impl SearchBackend for SlowRead {
        fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
            self.inner.normalize_root(root)
        }
        fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport> {
            self.inner.discover(request)
        }
        fn normalize_path(
            &self,
            root: &Path,
            display_root: &Path,
            path: &Path,
        ) -> Result<BackendPathIdentity> {
            self.inner.normalize_path(root, display_root, path)
        }
        fn stat(&self, path: &Path) -> Result<BackendMetadata> {
            self.inner.stat(path)
        }
        fn read_bytes(&self, path: &Path) -> Result<Vec<u8>> {
            std::thread::sleep(self.delay);
            self.inner.read_bytes(path)
        }
    }

    /// Eighth-pass audit (OBS): `semaphore_wait_millis` was measured after the search
    /// finished, so it was the whole request time, and a lone search that ran longer than
    /// the 200 ms threshold carried a `queue_overload` diagnostic although it never
    /// waited; the added diagnostic was also missing from `stats.diagnostics`.
    #[tokio::test]
    async fn a_slow_search_that_never_queued_reports_no_queue_wait() {
        let root = PathBuf::from("/virtual");
        let backend = SlowRead {
            inner: FakeBackend::new(
                root.clone(),
                [(PathBuf::from("a.txt"), b"hello\n".to_vec())],
            ),
            delay: Duration::from_millis(400),
        };
        let server =
            RdumpServer::with_search_runtime(rdump::SearchRuntime::with_backend(Arc::new(backend)));
        let response = decode_response(
            server
                .search_tool(one_per_page(&root), None)
                .await
                .expect("a search result"),
        );
        assert!(
            response.stats.semaphore_wait_millis < 200,
            "{}",
            response.stats.semaphore_wait_millis
        );
        assert!(
            response
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.kind != "queue_overload"),
            "{:?}",
            response.diagnostics
        );
        assert_eq!(response.stats.diagnostics, response.diagnostics.len());

        let mut overloaded = response;
        overloaded.stats.semaphore_wait_millis = u64::MAX;
        server.maybe_attach_queue_overload_diagnostic(&mut overloaded);
        assert_eq!(overloaded.stats.diagnostics, overloaded.diagnostics.len());
    }

    /// Reads succeed, fail, or panic, as the test sets [`FaultyBackend::mode`].
    #[derive(Debug)]
    struct FaultyBackend {
        inner: FakeBackend,
        mode: std::sync::atomic::AtomicU8,
    }

    const READ_OK: u8 = 0;
    const READ_FAILS: u8 = 1;
    const READ_PANICS: u8 = 2;

    impl SearchBackend for FaultyBackend {
        fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
            self.inner.normalize_root(root)
        }

        fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport> {
            self.inner.discover(request)
        }

        fn normalize_path(
            &self,
            root: &Path,
            display_root: &Path,
            path: &Path,
        ) -> Result<BackendPathIdentity> {
            self.inner.normalize_path(root, display_root, path)
        }

        fn stat(&self, path: &Path) -> Result<BackendMetadata> {
            self.inner.stat(path)
        }

        #[expect(clippy::panic_in_result_fn, reason = "simulates a bug in a backend")]
        fn read_bytes(&self, path: &Path) -> Result<Vec<u8>> {
            match self.mode.load(Ordering::SeqCst) {
                READ_FAILS => Err(anyhow!("disk error reading {}", path.display())),
                READ_PANICS => panic!("secret-internal-detail"),
                _ => self.inner.read_bytes(path),
            }
        }
    }

    fn faulty_server(files: usize) -> (RdumpServer, Arc<FaultyBackend>, PathBuf) {
        let root = PathBuf::from("/virtual");
        let contents = (0..files).map(|index| {
            (
                PathBuf::from(format!("f{index}.txt")),
                format!("hello {index}\n").into_bytes(),
            )
        });
        let backend = Arc::new(FaultyBackend {
            inner: FakeBackend::new(root.clone(), contents),
            mode: std::sync::atomic::AtomicU8::new(READ_OK),
        });
        let shared: Arc<dyn SearchBackend> = Arc::<FaultyBackend>::clone(&backend);
        let mut server =
            RdumpServer::with_search_runtime(rdump::SearchRuntime::with_backend(shared));
        server.search_semaphore = Arc::new(Semaphore::new(1));
        (server, backend, root)
    }

    fn error_of(result: &ToolResult) -> types::ContractError {
        assert_eq!(result.is_error, Some(true), "an error result: {result:?}");
        let value = result.structured_content.clone().expect("structured error");
        serde_json::from_value(value.get("error").cloned().unwrap_or(value))
            .expect("a contract error")
    }

    /// Eighth-pass audit: a panic in a search task sent its payload to the client
    /// ("task 2 panicked with message ..."), although the transport withholds handler panic
    /// payloads because they can carry internal details. The slot is still released.
    #[tokio::test]
    async fn a_panicking_search_reports_no_payload_and_frees_its_slot() {
        let (server, backend, root) = faulty_server(3);
        backend.mode.store(READ_PANICS, Ordering::SeqCst);
        for _ in 0..2 {
            let result = server
                .search_tool(one_per_page(&root), None)
                .await
                .expect("tool result");
            let text = serde_json::to_string(&result).expect("serialize");
            assert!(!text.contains("secret-internal-detail"), "{text}");
            assert_eq!(error_of(&result).code, types::ErrorCode::AsyncJoin);
        }
        assert_eq!(server.search_semaphore.available_permits(), 1);
    }

    /// Eighth-pass audit: a continuation page that ran and failed (a read error under
    /// `fail_fast`, or a panic) was reported as an invalid continuation token, telling the
    /// client its request was wrong, and a panic's payload was sent.
    #[tokio::test]
    async fn a_failed_continuation_page_is_a_search_failure_not_a_bad_token() {
        let (server, backend, root) = faulty_server(4);
        let args = SearchArgs {
            error_mode: Some(types::ErrorMode::FailFast),
            ..one_per_page(&root)
        };
        for (mode, code) in [
            (READ_FAILS, types::ErrorCode::SearchExecution),
            (READ_PANICS, types::ErrorCode::AsyncJoin),
        ] {
            backend.mode.store(READ_OK, Ordering::SeqCst);
            let first = decode_response(
                server
                    .search_tool(args.clone(), None)
                    .await
                    .expect("first page"),
            );
            backend.mode.store(mode, Ordering::SeqCst);
            let resume = SearchArgs {
                continuation_token: first.continuation_token,
                ..SearchArgs::default()
            };
            let result = server.search_tool(resume, None).await.expect("tool result");
            let text = serde_json::to_string(&result).expect("serialize");
            assert!(!text.contains("secret-internal-detail"), "{text}");
            let error = error_of(&result);
            assert_eq!(error.code, code, "{text}");
            assert_ne!(error.field.as_deref(), Some("continuation_token"), "{text}");
        }
        assert_eq!(server.search_semaphore.available_permits(), 1);
    }

    /// A backend whose discovery takes `walk` unless its interrupt fires first.
    #[derive(Debug)]
    struct SlowWalkBackend {
        walk: Duration,
    }

    impl SearchBackend for SlowWalkBackend {
        fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
            Ok(root.to_path_buf())
        }

        fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport> {
            self.discover_with_interrupt(request, &rdump::backend::DiscoveryInterrupt::default())
        }

        fn discover_with_interrupt(
            &self,
            _request: &DiscoveryRequest,
            interrupt: &rdump::backend::DiscoveryInterrupt,
        ) -> Result<DiscoveryReport> {
            let started = Instant::now();
            while started.elapsed() < self.walk {
                interrupt.check()?;
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(DiscoveryReport::default())
        }

        fn normalize_path(
            &self,
            _root: &Path,
            _display_root: &Path,
            path: &Path,
        ) -> Result<BackendPathIdentity> {
            Err(anyhow!("no files: {}", path.display()))
        }

        fn stat(&self, path: &Path) -> Result<BackendMetadata> {
            Err(anyhow!("no files: {}", path.display()))
        }

        fn read_bytes(&self, path: &Path) -> Result<Vec<u8>> {
            Err(anyhow!("no files: {}", path.display()))
        }
    }

    /// Calls `validate_query` or `explain_query` as request `request_id`.
    async fn call_walking_tool(
        server: Arc<RdumpServer>,
        tool: &str,
        request_id: String,
    ) -> McpResult<ToolResult> {
        let args = serde_json::json!({ "query": "func:main" });
        if tool == "validate_query" {
            server
                .validate_query_tool(parse_args(args)?, Some(&request_id))
                .await
        } else {
            server
                .explain_query_tool(parse_args(args)?, Some(&request_id))
                .await
        }
    }

    /// Eighth-pass audit: `validate_query` and `explain_query` walk the working directory
    /// for their preflight outside any search slot, with no budget, and ignoring
    /// cancellation: 64 concurrent calls over a 50,000-file tree kept 64 threads busy for
    /// over 20 s after every one of them was cancelled. They now take a search slot and stop
    /// when cancelled.
    #[tokio::test]
    async fn query_explanation_walks_take_a_search_slot_and_stop_when_cancelled() {
        let backend = Arc::new(SlowWalkBackend {
            walk: Duration::from_secs(5),
        });
        let mut server =
            RdumpServer::with_search_runtime(rdump::SearchRuntime::with_backend(backend));
        server.search_semaphore = Arc::new(Semaphore::new(1));
        let server = Arc::new(server);

        for (index, tool) in ["validate_query", "explain_query"].into_iter().enumerate() {
            let request_id = format!("walk-{index}");
            server.begin_request(request_id.clone());
            let started = Instant::now();
            let call = tokio::spawn(call_walking_tool(
                Arc::clone(&server),
                tool,
                request_id.clone(),
            ));
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(
                server.search_semaphore.available_permits(),
                0,
                "{tool} runs its walk in a search slot"
            );
            assert!(server.cancel_request(&request_id));
            let _result = tokio::time::timeout(Duration::from_secs(10), call)
                .await
                .expect("the tool returns")
                .expect("join")
                .expect("tool result");
            assert!(
                started.elapsed() < Duration::from_secs(3),
                "{tool} stopped its walk when cancelled ({:?})",
                started.elapsed()
            );
            server.end_request(&request_id);
            assert_eq!(server.search_semaphore.available_permits(), 1);
        }
    }
}
