//! MCP server exposing rdump search, query tooling, and reference docs.
//!
//! [`RdumpServer`] implements turbomcp's [`McpHandler`]; [`run_stdio`] serves it
//! over stdin/stdout using the bounded transport in [`stdio`].
//!
//! Trust boundary: MCP clients are trusted with the server process's own
//! filesystem authority. A client-supplied `root` may name any directory the
//! process can read; there is no allow-list or confinement beyond rdump's own
//! root-boundary checks during the walk. Run the server with an account (or
//! sandbox) whose readable filesystem matches what clients may search.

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
pub mod languages;
pub mod limits;
pub mod responses;
pub mod search;
pub mod stdio;
pub mod types;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{Semaphore, mpsc::Sender, mpsc::error::TrySendError};
use turbomcp::JsonRpcNotification;
use turbomcp::prelude::*;

use crate::responses::{tool_error_result, tool_result};
use crate::search::{build_search_request, format_search_response_text};
use crate::types::{
    DescribeLanguageArgs, ExplainQueryArgs, SearchArgs, ValidateQueryArgs, ValidateQueryResponse,
};

static SEARCH_SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);
const SESSION_TOKEN_PREFIX: &str = "session";
const SESSION_TOKEN_VERSION: &str = "v1";

struct CachedSearchSession {
    pager: rdump::request::SearchRequestPager,
    created_at: Instant,
    last_accessed: Instant,
}

#[derive(Default)]
struct SessionCacheMetrics {
    created: AtomicU64,
    evicted_ttl: AtomicU64,
    evicted_capacity: AtomicU64,
    invalid_tokens: AtomicU64,
}

#[derive(Clone)]
struct SearchProgressSink {
    progress_token: String,
    notifications_tx: Sender<JsonRpcNotification>,
}

#[derive(Clone)]
struct SearchProgressEmitter {
    progress_token: String,
    notifications_tx: Sender<JsonRpcNotification>,
}

/// Cached continuation sessions keyed by session id.
type SessionMap = HashMap<String, CachedSearchSession>;
/// Shared, lock-protected session cache.
type SharedSessions = Arc<Mutex<SessionMap>>;
/// Progress sinks keyed by JSON-RPC request id.
type SharedProgressSinks = Arc<Mutex<HashMap<String, SearchProgressSink>>>;
/// Result of running the first page of a new search on the blocking pool.
type FirstPageOutcome = McpResult<(
    rdump::contracts::SearchResponse,
    Option<CachedSearchSession>,
)>;

/// The rdump MCP request handler.
///
/// Cloning is cheap and shares the search limiter, session cache, and progress
/// sinks. Concurrent searches are bounded by `RDUMP_MCP_MAX_CONCURRENT_SEARCHES`;
/// continuation sessions are bounded by `RDUMP_MCP_MAX_CACHED_SESSIONS`
/// (least-recently-used eviction) and expire after
/// `RDUMP_MCP_SESSION_TTL_SECONDS` of inactivity.
#[derive(Clone)]
pub struct RdumpServer {
    search_runtime: rdump::SearchRuntime,
    search_semaphore: Arc<Semaphore>,
    search_sessions: SharedSessions,
    progress_sinks: SharedProgressSinks,
    session_metrics: Arc<SessionCacheMetrics>,
    session_ttl: Duration,
    max_cached_sessions: usize,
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
            session_metrics: Arc::new(SessionCacheMetrics::default()),
            session_ttl: default_session_ttl(),
            max_cached_sessions: default_max_cached_sessions(),
        }
    }
    async fn search_tool(
        &self,
        args: SearchArgs,
        request_id: Option<&str>,
    ) -> McpResult<ToolResult> {
        if let Some(token) = args.continuation_token.as_deref() {
            match parse_session_token(token) {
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
                    return Err(McpError::invalid_request(message));
                },
            }
        }

        let request = match build_search_request(args) {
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
        let permit = Arc::clone(&self.search_semaphore)
            .acquire_owned()
            .await
            .map_err(|err| McpError::unavailable(format!("Search limiter is closed: {err}")))?;
        // Cancellation contract: the search runs on Tokio's blocking pool, which
        // cannot abort a started closure. If this request future is dropped
        // (client cancellation or session teardown), `cancel_on_drop` fires the
        // token and the search stops cooperatively at its next cancellation
        // check; the blocking thread and its search permit are released only
        // then. Completed searches disarm the guard below.
        let cancellation = rdump::SearchCancellationToken::new();
        let task_cancellation = cancellation.clone();
        let mut cancel_on_drop = rdump::CancelOnDrop::new(cancellation);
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
                Some(task_cancellation),
            )
            .map_err(|err| McpError::tool_execution_failed("search", err.to_string()))?;
            let response = pager
                .next_page(|event| {
                    if let Some(progress) = progress.as_ref() {
                        progress.emit(event);
                    }
                })
                .map_err(|err| McpError::tool_execution_failed("search", err.to_string()))?;
            let session = if response.next_offset.is_some() && !pager.is_finished() {
                let now = Instant::now();
                Some(CachedSearchSession {
                    pager,
                    created_at: now,
                    last_accessed: now,
                })
            } else {
                None
            };
            Ok((response, session))
        })
        .await
        .map_err(|err| {
            rdump::request::contract_error(
                types::ErrorCode::AsyncJoin,
                format!("Search task failed to join: {err}"),
                None,
                true,
                Some("Retry the request or lower concurrent search load.".to_string()),
            )
        });
        cancel_on_drop.disarm();

        match response {
            Ok(Ok((mut response, session))) => {
                response.stats.semaphore_wait_millis = elapsed_millis(queue_wait_started);
                self.maybe_attach_queue_overload_diagnostic(&mut response);
                if let Some(session) = session {
                    response.continuation_token = response
                        .next_offset
                        .map(|offset| format_session_token(&session_id, offset));
                    self.insert_session(session_id, session);
                } else {
                    response.continuation_token = None;
                }
                let text = format_search_response_text(&response);
                tool_result(&response, text)
            },
            Ok(Err(err)) => {
                let error = rdump::request::classify_error_message(&err.to_string());
                tool_error_result(&error, format!("Search failed: {}", error.message))
            },
            Err(error) => tool_error_result(&error, format!("Search failed: {}", error.message)),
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
        let permit = Arc::clone(&self.search_semaphore)
            .acquire_owned()
            .await
            .map_err(|err| McpError::unavailable(format!("Search limiter is closed: {err}")))?;
        let progress = request_id.and_then(|request_id| self.progress_emitter(request_id));

        let response = tokio::task::spawn_blocking({
            let cache = SessionCacheHandle {
                sessions: Arc::clone(&self.search_sessions),
                ttl: self.session_ttl,
                metrics: Arc::clone(&self.session_metrics),
            };
            let session_id = session_id.to_owned();
            move || -> McpResult<rdump::contracts::SearchResponse> {
                let _permit = permit;
                next_session_page(&cache, &session_id, offset, progress.as_ref())
            }
        })
        .await
        .map_err(|err| McpError::tool_execution_failed("search", err.to_string()))?;

        let mut response = response?;
        response.stats.semaphore_wait_millis = elapsed_millis(queue_wait_started);
        self.maybe_attach_queue_overload_diagnostic(&mut response);
        let text = format_search_response_text(&response);
        tool_result(&response, text)
    }

    pub(crate) fn register_progress_sink(
        &self,
        request_id: String,
        progress_token: String,
        notifications_tx: Sender<JsonRpcNotification>,
    ) {
        let _replaced = lock_recovering(&self.progress_sinks).insert(
            request_id,
            SearchProgressSink {
                progress_token,
                notifications_tx,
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
            })
    }

    fn insert_session(&self, session_id: String, session: CachedSearchSession) {
        let mut guard = lock_sessions(&self.search_sessions);
        prune_expired_sessions_locked(&mut guard, self.session_ttl, &self.session_metrics);
        while guard.len() >= self.max_cached_sessions {
            let Some(evicted_id) = least_recently_used_session_id(&guard) else {
                break;
            };
            drop(guard.remove(&evicted_id));
            let _previous_evicted = self
                .session_metrics
                .evicted_capacity
                .fetch_add(1, Ordering::Relaxed);
        }
        drop(guard.insert(session_id, session));
        let _previous_created = self.session_metrics.created.fetch_add(1, Ordering::Relaxed);
    }

    fn prune_expired_sessions(&self) {
        let mut guard = lock_sessions(&self.search_sessions);
        prune_expired_sessions_locked(&mut guard, self.session_ttl, &self.session_metrics);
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
    }

    fn session_cache_text(&self) -> String {
        let guard = lock_sessions(&self.search_sessions);
        let active_sessions = guard.len();
        let retained_bytes: usize = guard
            .values()
            .map(|session| session.pager.estimated_state_bytes())
            .sum();
        let oldest_session_age_seconds = guard
            .values()
            .map(|session| session.created_at.elapsed().as_secs())
            .max()
            .unwrap_or(0);
        drop(guard);

        format!(
            "rdump MCP session cache\nactive_sessions={active_sessions}\nretained_bytes={retained_bytes}\noldest_session_age_seconds={oldest_session_age_seconds}\nsession_ttl_seconds={}\nmax_cached_sessions={}\nsessions_created={}\nevicted_ttl={}\nevicted_capacity={}\ninvalid_tokens={}",
            self.session_ttl.as_secs(),
            self.max_cached_sessions,
            self.session_metrics.created.load(Ordering::Relaxed),
            self.session_metrics.evicted_ttl.load(Ordering::Relaxed),
            self.session_metrics
                .evicted_capacity
                .load(Ordering::Relaxed),
            self.session_metrics.invalid_tokens.load(Ordering::Relaxed),
        )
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

    fn validate_query_tool(&self, args: ValidateQueryArgs) -> McpResult<ToolResult> {
        let response = match rdump::parser::parse_query(&args.query) {
            Ok(_) => {
                let explanation = rdump::explain_query_with_runtime(
                    &self.search_runtime,
                    &args.query,
                    &rdump::SearchOptions::default(),
                )
                .ok();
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
                errors: vec![rdump::request::contract_error(
                    types::ErrorCode::QuerySyntax,
                    err.to_string(),
                    Some("query".to_string()),
                    false,
                    Some(
                        "Use explain_query to inspect the normalized query and stages.".to_string(),
                    ),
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

    fn explain_query_tool(&self, args: ExplainQueryArgs) -> McpResult<ToolResult> {
        let options = rdump::SearchOptions {
            presets: args.presets,
            ..Default::default()
        };
        match rdump::explain_query_with_runtime(&self.search_runtime, &args.query, &options) {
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
        .ok_or_else(|| "Continuation token is missing an integrity checksum.".to_string())?;
    let expected = session_token_checksum(&session_id, offset);
    let parsed = u64::from_str_radix(checksum, 16)
        .map_err(|err| format!("Continuation token checksum is malformed: {err}."))?;
    if parsed != expected {
        return Err(
            "Continuation token failed integrity validation. It may be stale, tampered, or from a different schema version."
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

fn session_token_checksum(session_id: &str, offset: usize) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    rdump::contracts::SCHEMA_VERSION.hash(&mut hasher);
    SESSION_TOKEN_VERSION.hash(&mut hasher);
    session_id.hash(&mut hasher);
    offset.hash(&mut hasher);
    hasher.finish()
}

fn prune_expired_sessions_locked(
    sessions: &mut HashMap<String, CachedSearchSession>,
    session_ttl: Duration,
    metrics: &SessionCacheMetrics,
) {
    let expired: Vec<_> = sessions
        .iter()
        .filter(|(_, session)| session.last_accessed.elapsed() > session_ttl)
        .map(|(session_id, _)| session_id.clone())
        .collect();
    for session_id in expired {
        drop(sessions.remove(&session_id));
        let _previous_expired = metrics.evicted_ttl.fetch_add(1, Ordering::Relaxed);
    }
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
/// After the page, the session is reinserted unless it is finished; it is also
/// reinserted after a search error, matching the previous behavior of keeping
/// a session whose page failed.
fn next_session_page(
    cache: &SessionCacheHandle,
    session_id: &str,
    offset: usize,
    progress: Option<&SearchProgressEmitter>,
) -> McpResult<rdump::contracts::SearchResponse> {
    let mut cached = {
        let mut guard = lock_sessions(&cache.sessions);
        prune_expired_sessions_locked(&mut guard, cache.ttl, &cache.metrics);
        let Some(cached) = guard.remove(session_id) else {
            return Err(McpError::invalid_request(format!(
                "Unknown continuation session `{session_id}`"
            )));
        };
        if cached.last_accessed.elapsed() > cache.ttl {
            let _previous_expired = cache.metrics.evicted_ttl.fetch_add(1, Ordering::Relaxed);
            return Err(McpError::invalid_request(format!(
                "Continuation session `{session_id}` expired after {}s of inactivity",
                cache.ttl.as_secs()
            )));
        }
        let cursor = cached.pager.current_offset();
        if offset != cursor {
            drop(guard.insert(session_id.to_owned(), cached));
            return Err(McpError::invalid_request(format!(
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
    let finished = match &page {
        Ok(response) => response.next_offset.is_none() || cached.pager.is_finished(),
        Err(_) => false,
    };
    if !finished {
        drop(lock_sessions(&cache.sessions).insert(session_id.to_owned(), cached));
    }
    let mut response =
        page.map_err(|err| McpError::tool_execution_failed("search", err.to_string()))?;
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

/// Converts a count to the JSON progress number, saturating at `u64::MAX`.
fn progress_count(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

impl SearchProgressEmitter {
    fn emit(&self, event: &rdump::contracts::ProgressEvent) {
        let params = match event {
            rdump::contracts::ProgressEvent::Started {
                root,
                queue_wait_millis,
                ..
            } => serde_json::json!({
                "progressToken": self.progress_token,
                "progress": 0,
                "total": 100,
                "message": format!(
                    "started search under `{root}` (queue_wait_ms={queue_wait_millis})"
                ),
            }),
            rdump::contracts::ProgressEvent::Phase {
                name,
                completed_items,
                total_items,
                ..
            } => serde_json::json!({
                "progressToken": self.progress_token,
                "progress": progress_count(*completed_items),
                "total": total_items.map(progress_count),
                "message": format!("phase `{name}`"),
            }),
            rdump::contracts::ProgressEvent::Result {
                path,
                emitted_results,
                ..
            } => serde_json::json!({
                "progressToken": self.progress_token,
                "progress": progress_count(*emitted_results),
                "message": format!("emitted result for `{path}`"),
            }),
            rdump::contracts::ProgressEvent::Finished {
                returned_files,
                returned_matches,
                truncated,
                ..
            } => {
                let completed = progress_count((*returned_files).max(1));
                serde_json::json!({
                    "progressToken": self.progress_token,
                    "progress": completed,
                    "total": completed,
                    "message": format!(
                        "finished (files={returned_files}, matches={returned_matches}, truncated={truncated})"
                    ),
                })
            },
        };
        let notification =
            JsonRpcNotification::new("notifications/progress".to_string(), Some(params));
        // Progress is advisory: when the bounded notification queue is full
        // (slow client) or closed (session ending), the update is dropped
        // rather than blocking the search thread. See `stdio` module docs.
        match self.notifications_tx.try_send(notification) {
            Ok(()) | Err(TrySendError::Full(_) | TrySendError::Closed(_)) => {},
        }
    }
}

impl McpHandler for RdumpServer {
    fn server_info(&self) -> ServerInfo {
        ServerInfo::new("rdump", env!("CARGO_PKG_VERSION"))
            .with_description("Search codebases using rdump and RQL. Structured outputs are versioned with schema_version=rdump.v1.")
    }

    fn list_tools(&self) -> Vec<Tool> {
        vec![
            Tool::new(
                "search",
                "Search codebases using rdump + RQL. Output modes: paths|matches|snippets|full|summary. Limits accept null for unlimited.",
            )
            .with_schema(tool_schema::<SearchArgs>())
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
                "list_languages" => self.list_languages_tool(),
                "validate_query" => match parse_args(args) {
                    Ok(args) => self.validate_query_tool(args),
                    Err(err) => {
                        invalid_arguments(&err, "Provide a JSON object with a `query` string.")
                    },
                },
                "explain_query" => match parse_args(args) {
                    Ok(args) => self.explain_query_tool(args),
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
                _ => Err(McpError::tool_not_found(&name)),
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
                    include_str!("../../../docs/runtime-guide.md").to_string(),
                )),
                "rdump://docs/stdio" => Ok(ResourceResult::text(
                    uri,
                    include_str!("../../../docs/mcp-stdio-guide.md").to_string(),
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
                    include_str!("../../../docs/stability.md").to_string(),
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
                    json_resource_text(&rdump::config::load_config().unwrap_or_default())?,
                )),
                "rdump://config/presets" => Ok(ResourceResult::text(
                    uri,
                    json_resource_text(&rdump::config::load_config().unwrap_or_default().presets)?,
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
                    "1. Validate the query.\n2. Explain it to confirm preset expansion and cost.\n3. Search with `output=summary` first.\n4. Escalate to `snippets` or `full` only when needed.\n5. Respect `schema_version`, diagnostics, and typed error codes in structured output.",
                )),
                _ => Err(McpError::prompt_not_found(&name)),
            }
        }
    }
}

/// Serves a default [`RdumpServer`] (host filesystem) over stdin/stdout until
/// stdin closes.
///
/// # Errors
/// Returns an error if the stdio transport fails; see [`stdio::run`].
pub async fn run_stdio() -> Result<(), Box<dyn std::error::Error>> {
    stdio::run(RdumpServer::default()).await?;
    Ok(())
}

fn default_max_concurrent_searches() -> usize {
    std::env::var("RDUMP_MCP_MAX_CONCURRENT_SEARCHES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or_else(rdump::default_max_concurrent_searches)
}

fn default_session_ttl() -> Duration {
    std::env::var("RDUMP_MCP_SESSION_TTL_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(15 * 60))
}

fn default_max_cached_sessions() -> usize {
    std::env::var("RDUMP_MCP_MAX_CACHED_SESSIONS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(16)
}

fn queue_overload_threshold_millis() -> u64 {
    std::env::var("RDUMP_MCP_QUEUE_OVERLOAD_MILLIS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(200)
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
                    resolved_path: self.root.join(&relative),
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
                resolved_path: self.root.join(&relative),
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
        assert!(result.is_err(), "unknown tools are a protocol error");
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
}
