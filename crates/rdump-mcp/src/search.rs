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
    check_field_bounds(&args)?;
    let query = normalize_query(args.query, args.presets.as_ref())?;
    check_root_allowed(args.root.as_deref())?;
    // Left unset when the client sends neither field, so the execution profile decides.
    let error_mode = args.error_mode.or_else(|| {
        args.skip_errors.map(|skip| {
            if skip {
                ErrorMode::SkipErrors
            } else {
                ErrorMode::FailFast
            }
        })
    });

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
        execution_budget_ms: effective_execution_budget_ms(
            args.execution_budget_ms,
            args.execution_profile,
        ),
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
        outline_all: args.outline_all.unwrap_or(false),
        token_estimator: args.token_estimator,
    })
}

/// Environment variable overriding [`DEFAULT_EXECUTION_BUDGET_MS`]; `0` disables
/// the default budget.
pub const DEFAULT_EXECUTION_BUDGET_ENV: &str = "RDUMP_MCP_DEFAULT_EXECUTION_BUDGET_MS";

/// End-to-end time budget applied to an MCP search that sets neither a
/// positive `execution_budget_ms` nor a budget-carrying `execution_profile`
/// (`batch`, `agent`). An unattended server must not run a client's search
/// without a bound: a runaway search holds a search permit and delays shutdown.
/// Only the operator can remove it (`RDUMP_MCP_DEFAULT_EXECUTION_BUDGET_MS=0`).
pub const DEFAULT_EXECUTION_BUDGET_MS: u64 = 60_000;

/// Environment variable overriding [`SERVER_MAX_EXECUTION_BUDGET_MS`].
pub const MAX_EXECUTION_BUDGET_ENV: &str = "RDUMP_MCP_MAX_EXECUTION_BUDGET_MS";

/// Ceiling on a client-requested `execution_budget_ms`: larger requests run
/// with this budget instead.
pub const SERVER_MAX_EXECUTION_BUDGET_MS: u64 = 600_000;

/// The execution budget a search runs with.
///
/// A client value of `0` means "no preference", like an absent value: rdump
/// reads a zero budget as unbounded, so passing it through would let a client
/// opt out of the server's bound. Client values are capped at
/// [`SERVER_MAX_EXECUTION_BUDGET_MS`] (or its [`MAX_EXECUTION_BUDGET_ENV`]
/// override).
fn effective_execution_budget_ms(
    requested: Option<u64>,
    profile: Option<crate::types::ExecutionProfile>,
) -> Option<u64> {
    match requested.filter(|budget| *budget > 0) {
        Some(budget) => Some(budget.min(server_max_execution_budget_ms())),
        None => default_execution_budget_ms(profile),
    }
}

/// The ceiling on client-requested budgets.
fn server_max_execution_budget_ms() -> u64 {
    max_execution_budget_from(std::env::var(MAX_EXECUTION_BUDGET_ENV).ok().as_deref())
}

/// The budget ceiling for a [`MAX_EXECUTION_BUDGET_ENV`] value: a positive
/// integer, or [`SERVER_MAX_EXECUTION_BUDGET_MS`] when unset, zero, or invalid.
fn max_execution_budget_from(value: Option<&str>) -> u64 {
    value
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(SERVER_MAX_EXECUTION_BUDGET_MS)
}

/// The budget a search that sets none and names no budget-carrying profile runs with:
/// [`DEFAULT_EXECUTION_BUDGET_MS`], its [`DEFAULT_EXECUTION_BUDGET_ENV`] override, or
/// `None` when the operator disabled it. Also bounds the repository walk of
/// `validate_query` and `explain_query`.
#[must_use]
pub fn server_default_execution_budget_ms() -> Option<u64> {
    default_execution_budget_ms(None)
}

/// The budget to use when the client gave none: `None` when the profile
/// supplies its own, otherwise [`DEFAULT_EXECUTION_BUDGET_MS`] or its
/// [`DEFAULT_EXECUTION_BUDGET_ENV`] override.
fn default_execution_budget_ms(profile: Option<crate::types::ExecutionProfile>) -> Option<u64> {
    use crate::types::ExecutionProfile;
    if matches!(
        profile,
        Some(ExecutionProfile::Batch | ExecutionProfile::Agent)
    ) {
        return None;
    }
    let configured = std::env::var(DEFAULT_EXECUTION_BUDGET_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_EXECUTION_BUDGET_MS);
    (configured > 0).then_some(configured)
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
/// A root that does not exist and a root outside the allow-list get the same
/// error, so the server does not reveal which paths outside the allowed roots
/// exist.
///
/// # Errors
/// Returns `invalid_request` when the allow-list is set and `root` (default: the
/// server's working directory) cannot be resolved or lies outside every allowed root.
pub fn check_root_allowed(root: Option<&str>) -> McpResult<()> {
    check_root_allowed_in(root, std::env::var_os(ALLOWED_ROOTS_ENV).as_deref())
}

/// [`check_root_allowed`] against an explicit allow-list value.
fn check_root_allowed_in(root: Option<&str>, allowed: Option<&std::ffi::OsStr>) -> McpResult<()> {
    let Some(allowed) = allowed else {
        return Ok(());
    };
    let allowed: Vec<std::path::PathBuf> = std::env::split_paths(allowed)
        .filter(|path| !path.as_os_str().is_empty())
        .filter_map(|path| canonicalize_existing(&path))
        .collect();
    let requested = std::path::Path::new(root.unwrap_or("."));
    if canonicalize_existing(requested).is_some_and(|resolved| root_is_allowed(&resolved, &allowed))
    {
        Ok(())
    } else {
        Err(McpError::invalid_request(format!(
            "root {} is not an existing path within the roots allowed by {ALLOWED_ROOTS_ENV}",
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
    // `{err:#}` keeps the cause chain (for example the `io::Error` under a missing root).
    .map_err(|err| McpError::tool_execution_failed("search", format!("{err:#}")))
}

/// Renders a search response as the human-readable text content of a tool result.
pub fn format_search_response_text(response: &rdump::contracts::SearchResponse) -> String {
    format_search_text(response)
}

/// Largest accepted `root` path, in bytes (well above common `PATH_MAX` values).
pub const MAX_ROOT_BYTES: usize = 16 * 1024;
/// Most presets one search may name.
pub const MAX_PRESETS: usize = 64;
/// Largest accepted preset name, in bytes.
pub const MAX_PRESET_NAME_BYTES: usize = 256;
/// Largest accepted `continuation_token` or `language_override`, in bytes.
pub const MAX_TOKEN_BYTES: usize = 512;

/// Bounds a client-supplied preset list: at most [`MAX_PRESETS`] names of at most
/// [`MAX_PRESET_NAME_BYTES`] each. Shared by `search` and `explain_query`, which both
/// expand presets before the RQL parser's own bounds apply.
///
/// # Errors
/// Returns `invalid_request` when the list or a name is over its bound.
pub fn check_preset_bounds(presets: &[String]) -> McpResult<()> {
    if presets.len() > MAX_PRESETS {
        return Err(McpError::invalid_request(format!(
            "presets names more than the maximum of {MAX_PRESETS} presets"
        )));
    }
    if presets
        .iter()
        .any(|name| name.len() > MAX_PRESET_NAME_BYTES)
    {
        return Err(McpError::invalid_request(format!(
            "a preset name exceeds the maximum of {MAX_PRESET_NAME_BYTES} bytes"
        )));
    }
    Ok(())
}

/// Bounds the open-schema string/collection fields of `search` independently of the
/// 10 MiB message cap (Rust-OE INPUT-6). The query itself is bounded by the RQL parser
/// (`rdump::parser::MAX_QUERY_BYTES`).
///
/// # Errors
/// Returns `invalid_request` naming the first field over its bound.
fn check_field_bounds(args: &SearchArgs) -> McpResult<()> {
    let too_long = |field: &str, limit: usize| {
        McpError::invalid_request(format!("{field} exceeds the maximum of {limit} bytes"))
    };
    if args
        .root
        .as_ref()
        .is_some_and(|root| root.len() > MAX_ROOT_BYTES)
    {
        return Err(too_long("root", MAX_ROOT_BYTES));
    }
    if let Some(presets) = &args.presets {
        check_preset_bounds(presets)?;
    }
    if args
        .continuation_token
        .as_ref()
        .is_some_and(|token| token.len() > MAX_TOKEN_BYTES)
    {
        return Err(too_long("continuation_token", MAX_TOKEN_BYTES));
    }
    if args
        .language_override
        .as_ref()
        .is_some_and(|language| language.len() > MAX_TOKEN_BYTES)
    {
        return Err(too_long("language_override", MAX_TOKEN_BYTES));
    }
    Ok(())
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

    /// The `RDUMP_MCP_MAX_EXECUTION_BUDGET_MS` override replaces the ceiling;
    /// unset, zero, and invalid values keep the built-in ceiling.
    #[test]
    fn the_budget_ceiling_override_is_parsed_and_validated() {
        assert_eq!(max_execution_budget_from(Some("1500")), 1500);
        assert_eq!(max_execution_budget_from(Some(" 42 ")), 42);
        for ignored in [None, Some(""), Some("0"), Some("-5"), Some("ten")] {
            assert_eq!(
                max_execution_budget_from(ignored),
                SERVER_MAX_EXECUTION_BUDGET_MS,
                "{ignored:?} keeps the default ceiling"
            );
        }
    }

    #[test]
    fn search_field_bounds_accept_the_limit_and_reject_one_more() {
        let at_limit = SearchArgs {
            root: Some("r".repeat(MAX_ROOT_BYTES)),
            presets: Some(vec!["p".repeat(MAX_PRESET_NAME_BYTES); MAX_PRESETS]),
            continuation_token: Some("t".repeat(MAX_TOKEN_BYTES)),
            language_override: Some("l".repeat(MAX_TOKEN_BYTES)),
            ..SearchArgs::default()
        };
        assert!(
            check_field_bounds(&at_limit).is_ok(),
            "values at each bound are accepted"
        );

        let cases = [
            SearchArgs {
                root: Some("r".repeat(MAX_ROOT_BYTES + 1)),
                ..SearchArgs::default()
            },
            SearchArgs {
                presets: Some(vec![String::new(); MAX_PRESETS + 1]),
                ..SearchArgs::default()
            },
            SearchArgs {
                presets: Some(vec!["p".repeat(MAX_PRESET_NAME_BYTES + 1)]),
                ..SearchArgs::default()
            },
            SearchArgs {
                continuation_token: Some("t".repeat(MAX_TOKEN_BYTES + 1)),
                ..SearchArgs::default()
            },
            SearchArgs {
                language_override: Some("l".repeat(MAX_TOKEN_BYTES + 1)),
                ..SearchArgs::default()
            },
        ];
        for args in &cases {
            assert!(
                check_field_bounds(args).is_err(),
                "one past a bound is rejected: {args:?}"
            );
        }
    }

    #[test]
    fn searches_without_a_budget_get_the_default_and_explicit_budgets_win() {
        // Assumes RDUMP_MCP_DEFAULT_EXECUTION_BUDGET_MS is unset in the test environment.
        let base = || SearchArgs {
            query: Some("ext:rs".to_string()),
            ..SearchArgs::default()
        };
        let defaulted = build_search_request(base()).expect("request");
        assert_eq!(
            defaulted.execution_budget_ms,
            Some(DEFAULT_EXECUTION_BUDGET_MS)
        );

        let explicit = build_search_request(SearchArgs {
            execution_budget_ms: Some(5),
            ..base()
        })
        .expect("request");
        assert_eq!(explicit.execution_budget_ms, Some(5));

        for profile in [
            crate::types::ExecutionProfile::Agent,
            crate::types::ExecutionProfile::Batch,
        ] {
            let profiled = build_search_request(SearchArgs {
                execution_profile: Some(profile),
                ..base()
            })
            .expect("request");
            assert_eq!(
                profiled.execution_budget_ms, None,
                "{profile:?} supplies its own budget"
            );
        }
    }

    #[test]
    fn preset_bounds_accept_the_limit_and_reject_one_more() {
        let names = |count: usize| {
            (0..count)
                .map(|index| format!("p{index}"))
                .collect::<Vec<_>>()
        };
        assert!(check_preset_bounds(&names(MAX_PRESETS)).is_ok());
        assert!(check_preset_bounds(&names(MAX_PRESETS + 1)).is_err());
        assert!(check_preset_bounds(&["a".repeat(MAX_PRESET_NAME_BYTES)]).is_ok());
        assert!(check_preset_bounds(&["a".repeat(MAX_PRESET_NAME_BYTES + 1)]).is_err());
    }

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

    #[test]
    fn a_zero_or_oversized_client_budget_cannot_remove_the_server_bound() {
        // Assumes the RDUMP_MCP_*_EXECUTION_BUDGET_MS overrides are unset.
        assert_eq!(
            effective_execution_budget_ms(Some(0), None),
            Some(DEFAULT_EXECUTION_BUDGET_MS),
            "0 means the server default, not unbounded"
        );
        assert_eq!(
            effective_execution_budget_ms(Some(u64::MAX), None),
            Some(SERVER_MAX_EXECUTION_BUDGET_MS),
            "a huge budget is capped"
        );
        assert_eq!(
            effective_execution_budget_ms(Some(SERVER_MAX_EXECUTION_BUDGET_MS), None),
            Some(SERVER_MAX_EXECUTION_BUDGET_MS),
            "the ceiling itself is kept"
        );
        assert_eq!(
            effective_execution_budget_ms(Some(0), Some(crate::types::ExecutionProfile::Agent)),
            None,
            "0 under a profile lets the profile supply its bounded budget"
        );
    }

    #[test]
    fn missing_and_disallowed_roots_get_the_same_error() {
        let base = tempfile::tempdir().expect("tempdir");
        let allowed = base.path().join("allowed");
        let outside = base.path().join("outside");
        std::fs::create_dir_all(&allowed).expect("create allowed");
        std::fs::create_dir_all(&outside).expect("create outside");
        let list = allowed.clone().into_os_string();
        let message = |root: &std::path::Path| {
            let root = root.display().to_string();
            check_root_allowed_in(Some(&root), Some(&list))
                .expect_err("rejected")
                .to_string()
                .replace(&root, "<root>")
        };

        assert!(check_root_allowed_in(Some(&allowed.display().to_string()), Some(&list)).is_ok());
        assert_eq!(
            message(&outside),
            message(&base.path().join("missing")),
            "an outside root and a missing root are indistinguishable"
        );
    }
}
