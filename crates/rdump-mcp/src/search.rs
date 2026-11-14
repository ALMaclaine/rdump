//! Translation of MCP `search` tool arguments into rdump search requests.

use crate::types::{ErrorMode, SearchArgs, SearchRequest};
use rdump::contracts::ProgressEvent;
use rdump::request::format_search_text;
use turbomcp::prelude::{McpError, McpResult};

/// Converts `search` tool arguments into a [`SearchRequest`], applying MCP
/// defaults (`skip_errors`, drift detection and match text on).
///
/// # Errors
/// Returns `invalid_request` when neither a non-blank query nor a preset is given.
pub fn build_search_request(args: SearchArgs) -> McpResult<SearchRequest> {
    let query = normalize_query(args.query, args.presets.as_ref())?;
    check_root_allowed(args.root.as_deref())?;
    let error_mode = args
        .error_mode
        .or_else(|| {
            args.skip_errors.map(|skip| {
                if skip {
                    ErrorMode::SkipErrors
                } else {
                    ErrorMode::FailFast
                }
            })
        })
        .unwrap_or(ErrorMode::SkipErrors);

    let offset = args.offset.unwrap_or_else(|| {
        args.continuation_token
            .as_deref()
            .and_then(parse_continuation_offset)
            .unwrap_or(0)
    });

    Ok(SearchRequest {
        query,
        root: args.root,
        presets: args.presets.unwrap_or_default(),
        no_ignore: args.no_ignore.unwrap_or(false),
        hidden: args.hidden.unwrap_or(false),
        max_depth: args.max_depth,
        sql_dialect: args.sql_dialect,
        sql_strict: args.sql_strict.unwrap_or(false),
        output: args.output,
        limits: crate::limits::cap_limits(args.limits),
        context_lines: args.context_lines,
        error_mode,
        execution_budget_ms: args.execution_budget_ms,
        semantic_budget_ms: args.semantic_budget_ms,
        max_semantic_matches_per_file: args.max_semantic_matches_per_file,
        language_override: args.language_override,
        semantic_match_mode: args.semantic_match_mode.unwrap_or_default(),
        snippet_mode: args.snippet_mode.unwrap_or_default(),
        semantic_strict: args.semantic_strict.unwrap_or(false),
        strict_path_resolution: args.strict_path_resolution.unwrap_or(false),
        snapshot_drift_detection: args.snapshot_drift_detection.unwrap_or(true),
        ignore_debug: args.ignore_debug.unwrap_or(false),
        language_debug: args.language_debug.unwrap_or(false),
        sql_trace: args.sql_trace.unwrap_or(false),
        execution_profile: args.execution_profile,
        offset,
        continuation_token: args.continuation_token,
        path_display: args.path_display,
        line_endings: args.line_endings,
        include_match_text: args.include_match_text.unwrap_or(true),
    })
}

/// Environment variable naming the directories MCP clients may search, as a
/// platform path list (`:`-separated on Unix, `;` on Windows). When unset, any root the
/// server process can read is allowed.
pub const ALLOWED_ROOTS_ENV: &str = "RDUMP_MCP_ALLOWED_ROOTS";

/// Rejects a client-supplied `root` outside [`ALLOWED_ROOTS_ENV`] (Rust-OE INPUT-5).
///
/// The check canonicalizes both sides, so `..` and symlinks in the requested root are
/// resolved before comparison. It is a path-prefix check at request time, not
/// race-free confinement: a process that can rewrite the tree concurrently can still
/// redirect the walk.
///
/// # Errors
/// Returns `invalid_request` when the allow-list is set and `root` (default: the
/// server's working directory) cannot be resolved or lies outside every allowed root.
pub fn check_root_allowed(root: Option<&str>) -> McpResult<()> {
    let Some(allowed) = std::env::var_os(ALLOWED_ROOTS_ENV) else {
        return Ok(());
    };
    let allowed: Vec<std::path::PathBuf> = std::env::split_paths(&allowed)
        .filter(|path| !path.as_os_str().is_empty())
        .filter_map(|path| canonicalize_existing(&path))
        .collect();
    let requested = std::path::Path::new(root.unwrap_or("."));
    let resolved = canonicalize_existing(requested).ok_or_else(|| {
        McpError::invalid_request(format!("root {} cannot be resolved", requested.display()))
    })?;
    if root_is_allowed(&resolved, &allowed) {
        Ok(())
    } else {
        Err(McpError::invalid_request(format!(
            "root {} is outside the roots allowed by {ALLOWED_ROOTS_ENV}",
            requested.display()
        )))
    }
}

/// Canonicalizes `path`, or `None` when it does not exist or cannot be resolved.
fn canonicalize_existing(path: &std::path::Path) -> Option<std::path::PathBuf> {
    std::fs::canonicalize(path).ok()
}

/// Whether canonical `root` equals or lies below one of the canonical `allowed` roots.
#[must_use]
pub fn root_is_allowed(root: &std::path::Path, allowed: &[std::path::PathBuf]) -> bool {
    allowed.iter().any(|base| root.starts_with(base))
}

/// Runs a search on the host filesystem without cancellation or progress.
///
/// # Errors
/// Returns `tool_execution_failed` when the search fails.
pub fn run_search(params: SearchRequest) -> McpResult<rdump::contracts::SearchResponse> {
    run_search_with_runtime(params, rdump::SearchRuntime::real_fs())
}

/// Runs a search on `runtime` without cancellation or progress.
///
/// # Errors
/// Returns `tool_execution_failed` when the search fails.
pub fn run_search_with_runtime(
    params: SearchRequest,
    runtime: rdump::SearchRuntime,
) -> McpResult<rdump::contracts::SearchResponse> {
    run_search_with_runtime_and_cancellation(params, runtime, rdump::SearchCancellationToken::new())
}

/// Runs a search on the host filesystem that stops early when `cancellation` fires.
///
/// # Errors
/// Returns `tool_execution_failed` when the search fails or is cancelled.
pub fn run_search_with_cancellation(
    params: SearchRequest,
    cancellation: rdump::SearchCancellationToken,
) -> McpResult<rdump::contracts::SearchResponse> {
    run_search_with_runtime_and_cancellation(params, rdump::SearchRuntime::real_fs(), cancellation)
}

/// Runs a search on `runtime` that stops early when `cancellation` fires.
///
/// # Errors
/// Returns `tool_execution_failed` when the search fails or is cancelled.
pub fn run_search_with_runtime_and_cancellation(
    params: SearchRequest,
    runtime: rdump::SearchRuntime,
    cancellation: rdump::SearchCancellationToken,
) -> McpResult<rdump::contracts::SearchResponse> {
    run_search_with_runtime_and_cancellation_and_progress(params, runtime, cancellation, |_| {})
}

/// Runs a cancellable host-filesystem search, calling `progress` for each event.
///
/// # Errors
/// Returns `tool_execution_failed` when the search fails or is cancelled.
pub fn run_search_with_cancellation_and_progress<F>(
    params: SearchRequest,
    cancellation: rdump::SearchCancellationToken,
    mut progress: F,
) -> McpResult<rdump::contracts::SearchResponse>
where
    F: FnMut(&ProgressEvent),
{
    run_search_with_runtime_and_cancellation_and_progress(
        params,
        rdump::SearchRuntime::real_fs(),
        cancellation,
        &mut progress,
    )
}

/// Runs a cancellable search on `runtime`, calling `progress` for each event.
///
/// The search runs synchronously on the calling thread.
///
/// # Errors
/// Returns `tool_execution_failed` when the search fails or is cancelled.
pub fn run_search_with_runtime_and_cancellation_and_progress<F>(
    params: SearchRequest,
    runtime: rdump::SearchRuntime,
    cancellation: rdump::SearchCancellationToken,
    mut progress: F,
) -> McpResult<rdump::contracts::SearchResponse>
where
    F: FnMut(&ProgressEvent),
{
    rdump::request::execute_search_request_with_runtime_and_cancellation(
        runtime,
        &params,
        Some(cancellation),
        "mcp-search",
        |event| progress(event),
    )
    .map_err(|err| McpError::tool_execution_failed("search", err.to_string()))
}

/// Renders a search response as the human-readable text content of a tool result.
pub fn format_search_response_text(response: &rdump::contracts::SearchResponse) -> String {
    format_search_text(response)
}

fn normalize_query(query: Option<String>, presets: Option<&Vec<String>>) -> McpResult<String> {
    match query {
        Some(query) if !query.trim().is_empty() => Ok(query),
        _ if presets.is_some_and(|presets| !presets.is_empty()) => Ok(String::new()),
        _ => Err(McpError::invalid_request(
            "search requires a non-empty query or at least one preset",
        )),
    }
}

fn parse_continuation_offset(token: &str) -> Option<usize> {
    token.strip_prefix("offset:")?.parse::<usize>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_allow_list_accepts_descendants_and_rejects_siblings() {
        let base = tempfile::tempdir().expect("tempdir");
        let allowed = base.path().join("allowed");
        let sibling = base.path().join("allowed-sibling");
        std::fs::create_dir_all(allowed.join("nested")).expect("create dirs");
        std::fs::create_dir_all(&sibling).expect("create sibling");
        let allowed = std::fs::canonicalize(&allowed).expect("canonical allowed");
        let list = vec![allowed.clone()];

        assert!(
            root_is_allowed(&allowed, &list),
            "the allowed root itself is allowed"
        );
        assert!(
            root_is_allowed(&allowed.join("nested"), &list),
            "descendants are allowed"
        );
        let sibling = std::fs::canonicalize(&sibling).expect("canonical sibling");
        assert!(
            !root_is_allowed(&sibling, &list),
            "a sibling sharing a name prefix is rejected (component-wise comparison)"
        );
        assert!(
            !root_is_allowed(&allowed, &[]),
            "an empty allow-list allows nothing"
        );
    }
}
