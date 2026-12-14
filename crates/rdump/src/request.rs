//! Contract-level search execution shared by the SDK, CLI JSON output, and MCP server.
//!
//! A [`rdump_contracts::SearchRequest`] is resolved into [`SearchOptions`] plus output [`rdump_contracts::Limits`], executed
//! through a [`SearchRuntime`], and shaped into a paged [`rdump_contracts::SearchResponse`]. Every byte and
//! count budget in the response is enforced here (see the `DEFAULT_*` constants).

use anyhow::Result;
use rdump_contracts::{
    CapabilityMetadata, ContractError, ErrorCode, ErrorEnvelope, ErrorMode, ErrorRemediation,
    ExecutionProfile, FileIdentity as ContractFileIdentity, LanguageCapabilityMatrix, LimitValue,
    Limits, LineEndingMode, MatchCoordinateSemantics, MatchInfo, OutputMode, PathDisplayMode,
    PathMetadata, PredicateCatalog, PredicateDescriptor, ProgressEvent,
    ResultKind as ContractResultKind, SCHEMA_VERSION, SearchDiagnostic as ContractDiagnostic,
    SearchItem, SearchRequest, SearchResponse, SearchStats as ContractStats, SearchStatus,
    SemanticSkipReason as ContractSemanticSkipReason, Snippet, SnippetMode, StabilityTier,
    SurfaceStability,
};
use std::path::PathBuf;

use crate::tokens::TokenCounter;
use crate::{
    SearchCancellationToken, SearchDiagnostic, SearchOptions, SearchResult, SearchRuntime,
    materialize_raw_search_item,
};

/// Default maximum result files per response page.
pub const DEFAULT_MAX_RESULTS: usize = 50;
/// Default maximum matches reported per file.
pub const DEFAULT_MAX_MATCHES_PER_FILE: usize = 20;
/// Default maximum content bytes returned per file (full output).
pub const DEFAULT_MAX_BYTES_PER_FILE: usize = 20_000;
/// Default maximum estimated response bytes per page.
pub const DEFAULT_MAX_TOTAL_BYTES: usize = 200_000;
/// Default maximum bytes of match text per match.
pub const DEFAULT_MAX_MATCH_BYTES: usize = 200;
/// Default maximum bytes per snippet.
pub const DEFAULT_MAX_SNIPPET_BYTES: usize = 2_000;
/// Default maximum per-file errors reported in one response (`SkipErrors` mode).
pub const DEFAULT_MAX_ERRORS: usize = 10;
/// Default context lines around each snippet match.
pub const DEFAULT_CONTEXT_LINES: usize = 2;
/// `truncation_reason` of a page cut by [`Limits::max_total_tokens`].
pub const TOKEN_BUDGET_REASON: &str = "token_budget";

/// Output limits after resolving `Unset` to defaults and `Unlimited` to `usize::MAX`.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedLimits {
    /// Maximum result files per page.
    pub max_results: usize,
    /// Maximum matches reported per file.
    pub max_matches_per_file: usize,
    /// Maximum content bytes per file.
    pub max_bytes_per_file: usize,
    /// Maximum estimated bytes per page (at least one result is always returned).
    pub max_total_bytes: usize,
    /// Maximum estimated tokens of result text per page (at least one result is always
    /// returned); `usize::MAX` when unbounded, the default.
    pub max_total_tokens: usize,
    /// Maximum match-text bytes per match.
    pub max_match_bytes: usize,
    /// Maximum bytes per snippet.
    pub max_snippet_bytes: usize,
    /// Maximum per-file errors reported per response; further errors are dropped.
    pub max_errors: usize,
}

/// Returns the default contract [`Limits`] (the `DEFAULT_*` constants).
#[must_use]
pub fn default_limits() -> Limits {
    Limits {
        max_results: LimitValue::Value(DEFAULT_MAX_RESULTS),
        max_matches_per_file: LimitValue::Value(DEFAULT_MAX_MATCHES_PER_FILE),
        max_bytes_per_file: LimitValue::Value(DEFAULT_MAX_BYTES_PER_FILE),
        max_total_bytes: LimitValue::Value(DEFAULT_MAX_TOTAL_BYTES),
        // No default token budget: `max_total_bytes` already bounds every page.
        max_total_tokens: LimitValue::Unlimited,
        max_match_bytes: LimitValue::Value(DEFAULT_MAX_MATCH_BYTES),
        max_snippet_bytes: LimitValue::Value(DEFAULT_MAX_SNIPPET_BYTES),
        max_errors: LimitValue::Value(DEFAULT_MAX_ERRORS),
    }
}

/// Describes supported outputs, stability tiers, default limits, coordinate semantics,
/// and execution profiles for hosts negotiating with rdump.
#[must_use]
pub fn capability_metadata() -> CapabilityMetadata {
    CapabilityMetadata {
        schema_version: SCHEMA_VERSION.to_string(),
        supported_outputs: vec![
            OutputMode::Paths,
            OutputMode::Matches,
            OutputMode::Snippets,
            OutputMode::Full,
            OutputMode::Summary,
            OutputMode::Outline,
        ],
        default_context_lines: DEFAULT_CONTEXT_LINES,
        stability: vec![
            SurfaceStability {
                surface: "cli".to_string(),
                tier: StabilityTier::Stable,
                semver_notes:
                    "Command names and default output flags follow semver. Human-readable help and prose may evolve."
                        .to_string(),
            },
            SurfaceStability {
                surface: "sdk".to_string(),
                tier: StabilityTier::Stable,
                semver_notes:
                    "Core search APIs are semver-stable. Legacy CLI-facing exports remain available but are compatibility-bound."
                        .to_string(),
            },
            SurfaceStability {
                surface: "mcp".to_string(),
                tier: StabilityTier::Provisional,
                semver_notes:
                    "Structured payloads are versioned by schema_version. Hosts should gate behavior on that field."
                        .to_string(),
            },
            SurfaceStability {
                surface: "mcp.pack".to_string(),
                tier: StabilityTier::Provisional,
                semver_notes:
                    "The pack tool's text follows `rdump search --format pack`; its structured summary is versioned by schema_version."
                        .to_string(),
            },
        ],
        default_limits: default_limits(),
        coordinate_semantics: coordinate_semantics(),
        execution_profiles: vec![
            ExecutionProfile::Interactive,
            ExecutionProfile::Batch,
            ExecutionProfile::Agent,
        ],
        token_estimator: crate::tokens::TOKEN_ESTIMATOR.to_string(),
        token_estimators: TokenCounter::available()
            .iter()
            .map(|kind| kind.as_str().to_string())
            .collect(),
    }
}

/// Converts a contract [`SearchRequest`] into engine [`SearchOptions`], applying the
/// request's execution profile defaults (root defaults to `.`).
#[must_use]
pub fn search_options_from_request(request: &SearchRequest) -> SearchOptions {
    let mut options = SearchOptions {
        root: PathBuf::from(request.root.as_deref().unwrap_or(".")),
        presets: request.presets.clone(),
        no_ignore: request.no_ignore,
        hidden: request.hidden,
        max_depth: request.max_depth,
        sql_dialect: request.sql_dialect.map(Into::into),
        sql_strict: request.sql_strict,
        error_mode: resolved_error_mode(request),
        execution_budget_ms: request.execution_budget_ms,
        semantic_budget_ms: request.semantic_budget_ms,
        max_semantic_matches_per_file: request.max_semantic_matches_per_file,
        language_override: request.language_override.clone(),
        semantic_match_mode: request.semantic_match_mode,
        snippet_mode: request.snippet_mode,
        semantic_strict: request.semantic_strict,
        strict_path_resolution: request.strict_path_resolution,
        snapshot_drift_detection: request.snapshot_drift_detection,
        execution_profile: request.execution_profile,
        ignore_debug: request.ignore_debug,
        language_debug: request.language_debug,
        sql_trace: request.sql_trace,
    };
    apply_execution_profile(request, &mut options);
    options
}

#[derive(Debug)]
struct PendingSearchItem {
    item: SearchItem,
    path: String,
    diagnostics: Vec<ContractDiagnostic>,
    match_count: usize,
    approx_bytes: usize,
    /// The item's `tokens_estimate`, or 0 for items without text.
    approx_tokens: usize,
}

/// Incremental executor that returns a [`SearchRequest`]'s results as bounded pages.
///
/// Each [`next_page`](Self::next_page) returns at most `max_results` items and roughly
/// `max_total_bytes` of payload, carrying `next_offset` while more results remain.
#[derive(Debug)]
pub struct SearchRequestPager {
    runtime: SearchRuntime,
    session_id: String,
    request: SearchRequest,
    output: OutputMode,
    limits: ResolvedLimits,
    context_lines: usize,
    root: String,
    effective_query: String,
    line_endings: LineEndingMode,
    /// The request's token estimator, resolved before any search work.
    tokens: TokenCounter,
    raw_iter: crate::engine::SearchRawIterator,
    pending: Option<PendingSearchItem>,
    current_offset: usize,
    reported_engine_diagnostics: usize,
    started: bool,
    finished: bool,
    /// A budget error seen while skipping to `offset`, reported on the first page.
    deferred_budget_error: Option<anyhow::Error>,
    budget_reported: bool,
    /// Whether discovery gaps (unreadable entries, default depth cap) were reported.
    gaps_reported: bool,
}

impl SearchRequestPager {
    /// Starts paging `request` on the host filesystem.
    ///
    /// # Errors
    /// Same as [`with_runtime`](Self::with_runtime).
    pub fn new(
        request: &SearchRequest,
        session_id: impl Into<String>,
        cancellation: Option<SearchCancellationToken>,
    ) -> Result<Self> {
        Self::with_runtime(SearchRuntime::real_fs(), request, session_id, cancellation)
    }

    /// Starts paging `request` on `runtime`, skipping to `request.offset`.
    ///
    /// An execution budget that runs out, during discovery or later, is not an error: the
    /// next page is returned with `truncation_reason: "execution_budget"`. Presets are
    /// read from the host filesystem even when `runtime` has a custom backend.
    ///
    /// # Errors
    /// Fails on invalid queries or presets, a `max_results` of 0, a `token_estimator` this
    /// build does not include, an inaccessible root,
    /// an invalid `RDUMP_MAX_SEARCH_MILLIS`, cancellation during discovery, or a per-file
    /// error while skipping to the offset under the request's error mode.
    pub fn with_runtime(
        runtime: SearchRuntime,
        request: &SearchRequest,
        session_id: impl Into<String>,
        cancellation: Option<SearchCancellationToken>,
    ) -> Result<Self> {
        validate_request_limits(request.limits.as_ref())?;
        let tokens = TokenCounter::for_request(request.token_estimator)?;
        let output = request.output.unwrap_or(OutputMode::Snippets);
        let limits = resolve_limits(request.limits);
        let context_lines = request.context_lines.unwrap_or(DEFAULT_CONTEXT_LINES);
        let root = request.root.clone().unwrap_or_else(|| ".".to_string());
        let options = search_options_from_request(request);
        // The iterator validates the root before the presets are read, so a root that is not
        // a directory is reported as such (invalid request) rather than as a config failure.
        let raw_iter = runtime.search_raw_iter(&request.query, &options, cancellation)?;
        // Only the effective query is needed. `explain_query_with_runtime` also runs the
        // planner's repository preflight, a second full walk of the root that honours neither
        // the execution budget nor cancellation (a 500 ms budget ran 4.9 s over 100k files).
        let effective_query =
            crate::planner::resolve_effective_query_details(&request.query, &options)?
                .effective_query;

        let mut pager = Self {
            runtime,
            session_id: session_id.into(),
            request: request.clone(),
            output,
            limits,
            context_lines,
            root,
            effective_query,
            line_endings: request.line_endings.unwrap_or(LineEndingMode::Preserve),
            tokens,
            raw_iter,
            pending: None,
            current_offset: 0,
            reported_engine_diagnostics: 0,
            started: false,
            finished: false,
            deferred_budget_error: None,
            budget_reported: false,
            gaps_reported: false,
        };
        pager.skip_to_offset(request.offset)?;
        // Time between pages is idle; only page production counts against the budget.
        pager.raw_iter.pause_clock();
        Ok(pager)
    }

    /// Number of results returned (or skipped via `offset`) so far.
    #[must_use]
    pub fn current_offset(&self) -> usize {
        self.current_offset
    }

    /// Returns `true` once the underlying search is exhausted and nothing is buffered.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.finished && self.pending.is_none()
    }

    /// Approximate memory held by this pager, for host-side cache budgeting.
    #[must_use]
    pub fn estimated_state_bytes(&self) -> usize {
        self.raw_iter.estimated_state_bytes()
            + self
                .pending
                .as_ref()
                .map(|item| item.approx_bytes)
                .unwrap_or(0)
            + self.session_id.len()
            + self.request.query.len()
            + self.root.len()
            + self.effective_query.len()
            + 256
    }

    /// Produces the next page, reporting progress events to `progress`.
    ///
    /// The execution budget counts only time spent producing pages, not idle time
    /// between them. When it runs out the search ends: the page is returned with
    /// `truncated: true`, `truncation_reason: "execution_budget"`, no `next_offset`, and
    /// one `search_budget_exceeded` error, under either error mode.
    ///
    /// # Errors
    /// Fails on the first per-file error under `FailFast`. Under `SkipErrors`, per-file
    /// errors are reported in the response (at most `max_errors`; later ones are dropped).
    pub fn next_page<F>(&mut self, progress: F) -> Result<SearchResponse>
    where
        F: FnMut(&ProgressEvent),
    {
        self.raw_iter.resume_clock();
        let page = self.produce_page(progress);
        self.raw_iter.pause_clock();
        page
    }

    fn produce_page<F>(&mut self, mut progress: F) -> Result<SearchResponse>
    where
        F: FnMut(&ProgressEvent),
    {
        self.emit_start_progress(&mut progress);

        let mut results = Vec::new();
        let mut errors = Vec::new();
        // Files discovery could not see make the search partial, never a full success;
        // reported once, on the first page.
        if !self.gaps_reported {
            self.gaps_reported = true;
            if let Some(message) = self.raw_iter.discovery_gap_message() {
                errors.push(contract_error_for_code(
                    ErrorCode::SearchExecution,
                    &message,
                ));
            }
        }
        let mut page_diagnostics = Vec::new();
        let mut truncated = false;
        let mut truncation_reason = None;
        let mut returned_matches = 0usize;
        let mut returned_bytes = 0usize;
        let mut returned_tokens = 0usize;

        progress(&ProgressEvent::Phase {
            session_id: self.session_id.clone(),
            name: "materialize".to_string(),
            completed_items: self.current_offset,
            total_items: None,
        });

        loop {
            if results.len() >= self.limits.max_results {
                truncated = !self.is_finished();
                if truncated {
                    truncation_reason = Some("max_results".to_string());
                }
                break;
            }

            let entry = match self.poll_item() {
                Some(Ok(entry)) => entry,
                Some(Err(err)) if self.raw_iter.budget_exhausted() => {
                    self.deferred_budget_error = Some(err);
                    break;
                },
                Some(Err(err)) => {
                    handle_error(
                        &mut errors,
                        &self.limits,
                        resolved_error_mode(&self.request),
                        err,
                    )?;
                    continue;
                },
                None => break,
            };

            let next_bytes = returned_bytes.saturating_add(entry.approx_bytes);
            if !results.is_empty() && next_bytes > self.limits.max_total_bytes {
                self.pending = Some(entry);
                truncated = true;
                truncation_reason = Some("max_total_bytes".to_string());
                break;
            }

            let next_tokens = returned_tokens.saturating_add(entry.approx_tokens);
            if !results.is_empty() && next_tokens > self.limits.max_total_tokens {
                self.pending = Some(entry);
                truncated = true;
                truncation_reason = Some(TOKEN_BUDGET_REASON.to_string());
                break;
            }

            returned_bytes = next_bytes;
            returned_tokens = next_tokens;
            returned_matches += entry.match_count;
            page_diagnostics.extend(entry.diagnostics);
            results.push(entry.item);
            self.current_offset += 1;

            progress(&ProgressEvent::Result {
                session_id: self.session_id.clone(),
                path: entry.path,
                emitted_results: results.len(),
            });
        }

        let budget_cut = self.raw_iter.budget_exhausted();
        if budget_cut {
            self.finished = true;
            truncated = true;
            truncation_reason = Some("execution_budget".to_string());
            if !self.budget_reported {
                self.budget_reported = true;
                let budget_error = self.deferred_budget_error.take().map_or_else(
                    || {
                        contract_error_for_code(
                            ErrorCode::SearchBudgetExceeded,
                            "Search exceeded its configured time budget",
                        )
                    },
                    |err| classify_error(&err),
                );
                errors.push(budget_error);
            }
        }

        if self.raw_iter.was_cancelled() {
            self.finished = true;
            truncated = true;
            let _reason = truncation_reason.get_or_insert_with(|| "cancelled".to_string());
        }

        // Engine-level content skips are files a predicate could not examine (results carry
        // their own skips), so the answer is incomplete (Rust-OE INPUT-7).
        let content_unexamined = self
            .raw_iter
            .diagnostics()
            .get(self.reported_engine_diagnostics..)
            .unwrap_or_default()
            .iter()
            .any(|diagnostic| diagnostic.kind == crate::content::DiagnosticKind::ContentSkipped);
        let mut diagnostics = self.take_engine_diagnostics();
        diagnostics.append(&mut page_diagnostics);

        let ResultCounts {
            whole_file_results,
            ranged_results,
            suppressed_too_large,
            suppressed_binary,
            suppressed_secret_like,
        } = summarize_results_for_stats(&results);

        let engine_stats = self.raw_iter.stats().clone();
        // A budget cut-off ends the search, so there is no page to continue to.
        let next_offset =
            if truncated && !budget_cut && (!self.is_finished() || !results.is_empty()) {
                Some(self.current_offset)
            } else {
                None
            };

        let stats = ContractStats {
            returned_files: results.len(),
            returned_matches,
            returned_bytes,
            errors: errors.len(),
            whole_file_results,
            ranged_results,
            candidate_files: engine_stats.candidate_files,
            prefiltered_files: engine_stats.prefiltered_files,
            evaluated_files: engine_stats.evaluated_files,
            matched_files: engine_stats.matched_files,
            matched_ranges: engine_stats.matched_ranges,
            hidden_skipped: engine_stats.hidden_skipped,
            ignore_skipped: engine_stats.ignore_skipped,
            max_depth_skipped: engine_stats.max_depth_skipped,
            unreadable_entries: engine_stats.unreadable_entries,
            root_boundary_excluded: engine_stats.root_boundary_excluded,
            suppressed_too_large,
            suppressed_binary,
            suppressed_secret_like,
            diagnostics: diagnostics.len(),
            walk_millis: engine_stats.walk_millis,
            prefilter_millis: engine_stats.prefilter_millis,
            evaluate_millis: engine_stats.evaluate_millis,
            materialize_millis: engine_stats.materialize_millis,
            semantic_parse_failures: engine_stats.semantic_parse_failures,
            semantic_budget_exhaustions: engine_stats.semantic_budget_exhaustions,
            query_cache_hits: engine_stats.query_cache_hits,
            query_cache_misses: engine_stats.query_cache_misses,
            tree_cache_hits: engine_stats.tree_cache_hits,
            tree_cache_misses: engine_stats.tree_cache_misses,
            semaphore_wait_millis: engine_stats.semaphore_wait_millis,
            semantic_parse_failures_by_language: engine_stats.semantic_parse_failures_by_language,
            semantic_degraded_parses: engine_stats.semantic_degraded_parses,
            semantic_degraded_parses_by_language: engine_stats.semantic_degraded_parses_by_language,
            directory_hotspots: engine_stats.directory_hotspots,
        };

        emit_evaluation_progress(&mut progress, self.raw_iter.stats(), &self.session_id);
        progress(&ProgressEvent::Finished {
            session_id: self.session_id.clone(),
            returned_files: stats.returned_files,
            returned_matches: stats.returned_matches,
            truncated,
        });

        Ok(SearchResponse {
            schema_version: SCHEMA_VERSION.to_string(),
            schema_reference: "rdump://docs/sdk".to_string(),
            status: derive_status(
                &results,
                &errors,
                truncated,
                engine_stats.semantic_budget_exhaustions > 0 || content_unexamined,
            ),
            coordinate_semantics: coordinate_semantics(),
            query: self.request.query.clone(),
            effective_query: self.effective_query.clone(),
            root: self.root.clone(),
            output: self.output,
            error_mode: resolved_error_mode(&self.request),
            results,
            estimated_tokens: returned_tokens,
            token_estimator: self.tokens.name().to_string(),
            stats,
            diagnostics,
            errors,
            truncated,
            truncation_reason,
            next_offset,
            continuation_token: next_offset.map(|offset| format!("offset:{offset}")),
            page_size: Some(self.limits.max_results),
        })
    }

    fn emit_start_progress<F>(&mut self, progress: &mut F)
    where
        F: FnMut(&ProgressEvent),
    {
        if self.started {
            return;
        }
        self.started = true;
        progress(&ProgressEvent::Started {
            session_id: self.session_id.clone(),
            query: self.request.query.clone(),
            effective_query: self.effective_query.clone(),
            root: self.root.clone(),
            queue_wait_millis: 0,
        });
        emit_discover_progress(progress, self.raw_iter.stats(), &self.session_id);
    }

    fn skip_to_offset(&mut self, offset: usize) -> Result<()> {
        while self.current_offset < offset {
            match self.poll_item() {
                Some(Ok(_)) => {
                    self.current_offset += 1;
                },
                Some(Err(err)) if self.raw_iter.budget_exhausted() => {
                    self.deferred_budget_error = Some(err);
                    break;
                },
                Some(Err(err)) => {
                    if resolved_error_mode(&self.request) == ErrorMode::FailFast {
                        return Err(err);
                    }
                },
                None => break,
            }
        }
        Ok(())
    }

    fn poll_item(&mut self) -> Option<Result<PendingSearchItem>> {
        if let Some(item) = self.pending.take() {
            return Some(Ok(item));
        }
        if self.finished {
            return None;
        }

        let raw = match self.raw_iter.next() {
            Some(raw) => raw,
            None => {
                self.finished = true;
                return None;
            },
        };

        Some(self.shape_item(raw))
    }

    fn shape_item(&self, raw: Result<crate::RawSearchItem>) -> Result<PendingSearchItem> {
        match self.output {
            OutputMode::Paths => {
                let raw = raw?;
                let file = crate::FileIdentity {
                    display_path: raw.display_path.clone(),
                    resolved_path: raw.resolved_path.clone(),
                    root_relative_path: raw.root_relative_path.clone(),
                    resolution: raw.resolution,
                };
                let backend_metadata = if raw.snapshot.is_none() {
                    Some(self.runtime.backend().stat(&raw.resolved_path)?)
                } else {
                    None
                };
                let item = SearchItem::Path {
                    path: render_contract_path(&file, self.request.path_display),
                    file: map_file_identity(&file),
                    fingerprint: raw
                        .snapshot
                        .as_ref()
                        .map(|snapshot| {
                            snapshot.stable_token.clone().unwrap_or_else(|| {
                                format!(
                                    "{}:{}:{}:{}:{}",
                                    snapshot.len,
                                    snapshot.modified_unix_millis.unwrap_or_default(),
                                    snapshot.readonly,
                                    snapshot.device_id.unwrap_or_default(),
                                    snapshot.inode.unwrap_or_default()
                                )
                            })
                        })
                        .or_else(|| {
                            backend_metadata.as_ref().map(|metadata| {
                                backend_path_fingerprint(metadata, &raw.resolved_path)
                            })
                        })
                        .unwrap_or_else(|| raw.resolved_path.display().to_string()),
                    metadata: if let Some(snapshot) = raw.snapshot.as_ref() {
                        snapshot.to_path_metadata()
                    } else if let Some(metadata) = backend_metadata.as_ref() {
                        metadata.to_path_metadata()
                    } else {
                        path_metadata(self.runtime.backend().as_ref(), &raw.resolved_path)?
                    },
                    result_kind: if raw.ranges.is_empty() {
                        ContractResultKind::WholeFile
                    } else {
                        ContractResultKind::Ranged
                    },
                    item_truncated: false,
                };
                let path = item_path(&item).to_string();
                let diagnostics = raw
                    .diagnostics
                    .iter()
                    .map(map_diagnostic)
                    .collect::<Vec<_>>();
                Ok(PendingSearchItem {
                    approx_bytes: estimate_search_item_bytes(&item),
                    approx_tokens: item_tokens_estimate(&item).unwrap_or(0),
                    item,
                    path,
                    diagnostics,
                    match_count: 0,
                })
            },
            OutputMode::Summary
            | OutputMode::Matches
            | OutputMode::Snippets
            | OutputMode::Full
            | OutputMode::Outline => {
                let result = materialize_raw_search_item(raw)?;
                let path = result.path.display().to_string();
                let outline = if self.output == OutputMode::Outline {
                    let settings = self.raw_iter.outline_settings(
                        self.request.outline_all,
                        Some(self.limits.max_matches_per_file),
                    );
                    Some(crate::predicates::code_aware::outline::outline_result(
                        &result,
                        std::sync::Arc::clone(self.runtime.backend()),
                        &settings,
                    )?)
                } else {
                    None
                };
                let diagnostics = result
                    .diagnostics
                    .iter()
                    .chain(
                        outline
                            .iter()
                            .flat_map(|outline| outline.diagnostics.iter()),
                    )
                    .map(map_diagnostic)
                    .collect::<Vec<_>>();
                let (item, match_count) = build_item(
                    self.runtime.backend().as_ref(),
                    self.output,
                    &result,
                    outline.as_ref(),
                    &ItemShaping {
                        context_lines: self.context_lines,
                        snippet_mode: self.request.snippet_mode,
                        limits: self.limits,
                        path_display: self.request.path_display,
                        line_endings: self.line_endings,
                        include_match_text: self.request.include_match_text,
                        tokens: self.tokens,
                    },
                )?;
                Ok(PendingSearchItem {
                    approx_bytes: estimate_search_item_bytes(&item),
                    approx_tokens: item_tokens_estimate(&item).unwrap_or(0),
                    item,
                    path,
                    diagnostics,
                    match_count,
                })
            },
        }
    }

    fn take_engine_diagnostics(&mut self) -> Vec<ContractDiagnostic> {
        let diagnostics = self.raw_iter.diagnostics();
        let new_diagnostics = diagnostics
            .get(self.reported_engine_diagnostics..)
            .unwrap_or_default()
            .iter()
            .map(map_diagnostic)
            .collect();
        self.reported_engine_diagnostics = diagnostics.len();
        new_diagnostics
    }
}

/// Executes `request` on the host filesystem and returns its first page.
///
/// # Errors
/// Same as [`SearchRequestPager::with_runtime`] and [`SearchRequestPager::next_page`].
pub fn execute_search_request(request: &SearchRequest) -> Result<SearchResponse> {
    execute_search_request_with_progress(request, |_| {})
}

/// [`execute_search_request`] on a caller-supplied runtime.
///
/// # Errors
/// Same as [`execute_search_request`].
pub fn execute_search_request_with_runtime(
    runtime: SearchRuntime,
    request: &SearchRequest,
) -> Result<SearchResponse> {
    execute_search_request_with_runtime_and_progress(runtime, request, |_| {})
}

/// [`execute_search_request`] reporting progress events to `progress`.
///
/// # Errors
/// Same as [`execute_search_request`].
pub fn execute_search_request_with_progress<F>(
    request: &SearchRequest,
    mut progress: F,
) -> Result<SearchResponse>
where
    F: FnMut(&ProgressEvent),
{
    execute_search_request_with_runtime_and_progress(
        SearchRuntime::real_fs(),
        request,
        &mut progress,
    )
}

/// [`execute_search_request`] on a caller-supplied runtime with progress reporting.
///
/// # Errors
/// Same as [`execute_search_request`].
pub fn execute_search_request_with_runtime_and_progress<F>(
    runtime: SearchRuntime,
    request: &SearchRequest,
    mut progress: F,
) -> Result<SearchResponse>
where
    F: FnMut(&ProgressEvent),
{
    execute_search_request_with_runtime_and_cancellation(
        runtime,
        request,
        None,
        "sync-request",
        &mut progress,
    )
}

/// [`execute_search_request`] with progress, cancellation, and a session id for events.
///
/// # Errors
/// Same as [`execute_search_request`]; cancellation yields a truncated response.
pub fn execute_search_request_with_progress_and_cancellation<F>(
    request: &SearchRequest,
    cancellation: Option<SearchCancellationToken>,
    session_id: &str,
    mut progress: F,
) -> Result<SearchResponse>
where
    F: FnMut(&ProgressEvent),
{
    execute_search_request_with_runtime_and_cancellation(
        SearchRuntime::real_fs(),
        request,
        cancellation,
        session_id,
        &mut progress,
    )
}

/// Fully parameterized single-page execution: runtime, cancellation, session id, progress.
///
/// # Errors
/// Same as [`execute_search_request`]; cancellation yields a truncated response.
pub fn execute_search_request_with_runtime_and_cancellation<F>(
    runtime: SearchRuntime,
    request: &SearchRequest,
    cancellation: Option<SearchCancellationToken>,
    session_id: &str,
    mut progress: F,
) -> Result<SearchResponse>
where
    F: FnMut(&ProgressEvent),
{
    let mut pager =
        SearchRequestPager::with_runtime(runtime, request, session_id.to_string(), cancellation)?;
    pager.next_page(&mut progress)
}

/// Renders a human-readable text summary of a [`SearchResponse`].
#[must_use]
pub fn format_search_text(response: &SearchResponse) -> String {
    let mut lines = vec![
        format!("Query: {}", response.query),
        format!("Effective query: {}", response.effective_query),
        format!("Root: {}", response.root),
        format!("Output: {}", output_mode_label(response.output)),
        format!(
            "Results: {} files, {} matches, {} bytes, ~{} tokens ({})",
            response.stats.returned_files,
            response.stats.returned_matches,
            response.stats.returned_bytes,
            response.estimated_tokens,
            response.token_estimator
        ),
        format!(
            "Engine: {} candidates, {} prefiltered, {} evaluated, {} matched files",
            response.stats.candidate_files,
            response.stats.prefiltered_files,
            response.stats.evaluated_files,
            response.stats.matched_files
        ),
        format!(
            "Discovery buckets: hidden_skipped={} ignore_skipped={} max_depth_skipped={} root_boundary_excluded={} unreadable_entries={}",
            response.stats.hidden_skipped,
            response.stats.ignore_skipped,
            response.stats.max_depth_skipped,
            response.stats.root_boundary_excluded,
            response.stats.unreadable_entries
        ),
        format!(
            "Timing: walk={}ms prefilter={}ms evaluate={}ms materialize={}ms",
            response.stats.walk_millis,
            response.stats.prefilter_millis,
            response.stats.evaluate_millis,
            response.stats.materialize_millis
        ),
    ];

    if response.stats.suppressed_too_large > 0
        || response.stats.suppressed_binary > 0
        || response.stats.suppressed_secret_like > 0
    {
        lines.push(format!(
            "Suppressed content: too_large={} binary={} secret_like={}",
            response.stats.suppressed_too_large,
            response.stats.suppressed_binary,
            response.stats.suppressed_secret_like
        ));
    }
    if !response.stats.directory_hotspots.is_empty() {
        lines.push(format!(
            "Hotspots: {}",
            response
                .stats
                .directory_hotspots
                .iter()
                .take(5)
                .map(|entry| format!("{} ({})", entry.path, entry.candidate_files))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    if response.truncated {
        lines.push(format!(
            "Truncated: true ({})",
            response.truncation_reason.as_deref().unwrap_or("unknown")
        ));
    }

    if !response.errors.is_empty() {
        lines.push(format!("Errors: {}", response.errors.len()));
    }
    if !response.diagnostics.is_empty() {
        lines.push(format!("Diagnostics: {}", response.diagnostics.len()));
    }
    if !response.results.is_empty() {
        lines.push("Top results:".to_string());
        for path in response.results.iter().take(10).map(item_path) {
            lines.push(format!("- {path}"));
        }
        if response.results.len() > 10 {
            lines.push(format!("... and {} more", response.results.len() - 10));
        }
    }

    lines.join("\n")
}

fn emit_discover_progress<F>(progress: &mut F, stats: &crate::SearchStats, session_id: &str)
where
    F: FnMut(&ProgressEvent),
{
    progress(&ProgressEvent::Phase {
        session_id: session_id.to_string(),
        name: "discover".to_string(),
        completed_items: stats.candidate_files,
        total_items: Some(stats.candidate_files),
    });
}

/// Reports prefilter/evaluate counts. Evaluation is lazy, so these are emitted after a
/// page is produced (with the counts so far), not when the search starts.
fn emit_evaluation_progress<F>(progress: &mut F, stats: &crate::SearchStats, session_id: &str)
where
    F: FnMut(&ProgressEvent),
{
    progress(&ProgressEvent::Phase {
        session_id: session_id.to_string(),
        name: "prefilter".to_string(),
        completed_items: stats.prefiltered_files,
        total_items: Some(stats.candidate_files),
    });
    progress(&ProgressEvent::Phase {
        session_id: session_id.to_string(),
        name: "evaluate".to_string(),
        completed_items: stats.evaluated_files,
        total_items: Some(stats.prefiltered_files.max(stats.evaluated_files)),
    });
}

fn handle_error(
    errors: &mut Vec<ContractError>,
    limits: &ResolvedLimits,
    error_mode: ErrorMode,
    err: anyhow::Error,
) -> Result<()> {
    match error_mode {
        ErrorMode::SkipErrors => {
            if errors.len() < limits.max_errors {
                // Keep the error's own class (and its full cause chain in the message).
                errors.push(classify_error(&err));
            }
            Ok(())
        },
        ErrorMode::FailFast => Err(err),
    }
}

/// Per-request settings that shape how one result becomes a [`SearchItem`].
#[derive(Debug, Clone, Copy)]
struct ItemShaping {
    context_lines: usize,
    snippet_mode: SnippetMode,
    limits: ResolvedLimits,
    path_display: Option<PathDisplayMode>,
    line_endings: LineEndingMode,
    include_match_text: bool,
    tokens: TokenCounter,
}

/// Shapes `result` as an `output` item. `outline` is the result's outline, required for
/// [`OutputMode::Outline`] and ignored otherwise.
fn build_item(
    backend: &dyn crate::backend::SearchBackend,
    output: OutputMode,
    result: &SearchResult,
    outline: Option<&crate::predicates::code_aware::outline::FileOutline>,
    shaping: &ItemShaping,
) -> Result<(SearchItem, usize)> {
    let ItemShaping {
        context_lines,
        snippet_mode,
        limits,
        path_display,
        line_endings,
        include_match_text,
        tokens,
    } = *shaping;
    let limits = &limits;
    let file = map_file_identity(result.file_identity());
    let path = render_contract_path(result.file_identity(), path_display);
    let fingerprint = result.metadata.fingerprint.clone();
    let result_kind = map_result_kind(result.result_kind());
    let semantic_skip_reasons = result
        .semantic_skip_reasons()
        .iter()
        .copied()
        .map(map_semantic_skip_reason)
        .collect::<Vec<_>>();
    match output {
        OutputMode::Summary => Ok((
            SearchItem::Summary {
                path,
                file,
                fingerprint,
                matches: result.match_count(),
                whole_file_match: result.is_whole_file_match(),
                result_kind,
                matches_truncated: result.match_count() > limits.max_matches_per_file,
                content_state: Some(content_state_label(&result.content_state)),
                diagnostic_count: result.diagnostics.len(),
                semantic_skip_reasons,
                item_truncated: false,
            },
            result.match_count(),
        )),
        OutputMode::Matches => {
            let matches = shape_matches(result, limits, include_match_text);
            let match_count = matches.len();
            let tokens_estimate = match_text_tokens(&matches, tokens);
            Ok((
                SearchItem::Matches {
                    path,
                    file,
                    fingerprint,
                    matches,
                    tokens_estimate,
                    whole_file_match: result.is_whole_file_match(),
                    result_kind,
                    matches_truncated: result.match_count() > limits.max_matches_per_file,
                    content_state: Some(content_state_label(&result.content_state)),
                    diagnostic_count: result.diagnostics.len(),
                    semantic_skip_reasons,
                    item_truncated: result.match_count() > limits.max_matches_per_file,
                },
                match_count,
            ))
        },
        OutputMode::Snippets => {
            let snippets =
                shape_snippets(result, context_lines, snippet_mode, limits, line_endings);
            let match_count = snippets.len();
            Ok((
                SearchItem::Snippets {
                    path,
                    file,
                    fingerprint,
                    tokens_estimate: Some(
                        snippets
                            .iter()
                            .map(|snippet| tokens.count(&snippet.text))
                            .sum(),
                    ),
                    snippets,
                    whole_file_match: result.is_whole_file_match(),
                    result_kind,
                    matches_truncated: result.match_count() > limits.max_matches_per_file,
                    content_state: Some(content_state_label(&result.content_state)),
                    diagnostic_count: result.diagnostics.len(),
                    semantic_skip_reasons,
                    item_truncated: result.match_count() > limits.max_matches_per_file,
                },
                match_count,
            ))
        },
        OutputMode::Full => {
            let matches = shape_matches(result, limits, include_match_text);
            let match_count = matches.len();
            let rendered_content = apply_line_endings(&result.content, line_endings);
            let content_truncated = rendered_content.len() > limits.max_bytes_per_file;
            let content = truncate_string(&rendered_content, limits.max_bytes_per_file);
            Ok((
                SearchItem::Full {
                    path,
                    file,
                    fingerprint,
                    tokens_estimate: Some(tokens.count(&content)),
                    content,
                    matches,
                    content_truncated,
                    matches_truncated: result.match_count() > limits.max_matches_per_file,
                    result_kind,
                    content_state: Some(content_state_label(&result.content_state)),
                    diagnostic_count: result.diagnostics.len(),
                    semantic_skip_reasons,
                    item_truncated: content_truncated
                        || result.match_count() > limits.max_matches_per_file,
                },
                match_count,
            ))
        },
        OutputMode::Outline => {
            let outline = outline
                .ok_or_else(|| anyhow::anyhow!("outline item requested without an outline"))?;
            let mut semantic_skip_reasons = semantic_skip_reasons;
            for reason in outline
                .skip_reasons
                .iter()
                .copied()
                .map(map_semantic_skip_reason)
            {
                if !semantic_skip_reasons.contains(&reason) {
                    semantic_skip_reasons.push(reason);
                }
            }
            let definitions = outline.definitions.clone();
            let definition_count = definitions.len();
            Ok((
                SearchItem::Outline {
                    path,
                    file,
                    fingerprint,
                    tokens_estimate: Some(outline.tokens_estimate(tokens)),
                    definitions,
                    whole_file_match: result.is_whole_file_match(),
                    result_kind,
                    content_state: Some(content_state_label(&result.content_state)),
                    diagnostic_count: result.diagnostics.len() + outline.diagnostics.len(),
                    semantic_skip_reasons,
                    item_truncated: outline.is_truncated(),
                },
                definition_count,
            ))
        },
        OutputMode::Paths => Ok((
            SearchItem::Path {
                path,
                file,
                fingerprint,
                metadata: if let Some(snapshot) = result.metadata.snapshot.as_ref() {
                    snapshot.to_path_metadata()
                } else {
                    path_metadata(backend, &result.file_identity().resolved_path)?
                },
                result_kind,
                item_truncated: false,
            },
            0,
        )),
    }
}

/// Tokens of the matches' text under `tokens`, or `None` when no match carries text.
fn match_text_tokens(matches: &[MatchInfo], tokens: TokenCounter) -> Option<usize> {
    matches
        .iter()
        .filter_map(|matched| matched.text.as_deref())
        .map(|text| tokens.count(text))
        .reduce(usize::saturating_add)
}

/// The `tokens_estimate` of a text-carrying item; `None` for other kinds.
#[must_use]
pub fn item_tokens_estimate(item: &SearchItem) -> Option<usize> {
    match item {
        SearchItem::Matches {
            tokens_estimate, ..
        }
        | SearchItem::Snippets {
            tokens_estimate, ..
        }
        | SearchItem::Full {
            tokens_estimate, ..
        }
        | SearchItem::Outline {
            tokens_estimate, ..
        } => *tokens_estimate,
        SearchItem::Path { .. } | SearchItem::Summary { .. } | SearchItem::Unknown | _ => None,
    }
}

fn shape_matches(
    result: &SearchResult,
    limits: &ResolvedLimits,
    include_match_text: bool,
) -> Vec<MatchInfo> {
    result
        .matches
        .iter()
        .take(limits.max_matches_per_file)
        .map(|matched| {
            let text_truncated = matched.text.len() > limits.max_match_bytes;
            MatchInfo {
                start_line: matched.start_line,
                end_line: matched.end_line,
                start_column: matched.start_column,
                end_column: matched.end_column,
                byte_range: [matched.byte_range.start, matched.byte_range.end],
                text: if !include_match_text || matched.text.is_empty() {
                    None
                } else {
                    Some(truncate_string(&matched.text, limits.max_match_bytes))
                },
                text_truncated,
            }
        })
        .collect()
}

fn shape_snippets(
    result: &SearchResult,
    context_lines: usize,
    snippet_mode: SnippetMode,
    limits: &ResolvedLimits,
    line_endings: LineEndingMode,
) -> Vec<Snippet> {
    if !result.content_available() || result.matches.is_empty() {
        return Vec::new();
    }

    let lines = split_lines_with_endings(&result.content);
    result
        .matches
        .iter()
        .take(limits.max_matches_per_file)
        .map(|matched| {
            let range = snippet_range(matched, lines.len(), context_lines);
            let text = lines
                .get(range.clone())
                .map(<[String]>::concat)
                .unwrap_or_default();
            let line_ending = detect_line_ending(&text);
            let text_truncated = text.len() > limits.max_snippet_bytes;
            let text = if result.content.is_empty() {
                String::new()
            } else {
                let shaped = match snippet_mode {
                    SnippetMode::Normalized => text.replace("\r\n", "\n").replace('\r', "\n"),
                    SnippetMode::PreserveLineEndings => text,
                };
                truncate_string(
                    &apply_line_endings(&shaped, line_endings),
                    limits.max_snippet_bytes,
                )
            };
            Snippet {
                start_line: range.start + 1,
                end_line: range.end,
                match_start_line: matched.start_line,
                match_end_line: matched.end_line,
                text,
                text_truncated,
                line_ending,
            }
        })
        .collect()
}

fn snippet_range(
    matched: &crate::Match,
    total_lines: usize,
    context_lines: usize,
) -> std::ops::Range<usize> {
    let start_line = matched.start_line.saturating_sub(1);
    let end_line = matched.end_line.saturating_sub(1);
    let context_start = start_line.saturating_sub(context_lines);
    let context_end = end_line
        .saturating_add(context_lines)
        .min(total_lines.saturating_sub(1));
    context_start..context_end + 1
}

/// Splits `content` into lines that keep their `\n` terminators (the last line may lack one).
fn split_lines_with_endings(content: &str) -> Vec<String> {
    content.split_inclusive('\n').map(str::to_string).collect()
}

fn detect_line_ending(text: &str) -> String {
    if text.contains("\r\n") {
        "crlf".to_string()
    } else if text.contains('\n') {
        "lf".to_string()
    } else if text.contains('\r') {
        "cr".to_string()
    } else {
        "none".to_string()
    }
}

fn render_contract_path(
    identity: &crate::FileIdentity,
    path_display: Option<PathDisplayMode>,
) -> String {
    let path = match path_display.unwrap_or(PathDisplayMode::Relative) {
        PathDisplayMode::Relative => identity.display_path.clone(),
        PathDisplayMode::Absolute => identity.resolved_path.clone(),
        PathDisplayMode::RootRelative => identity
            .root_relative_path
            .clone()
            .unwrap_or_else(|| identity.display_path.clone()),
    };
    crate::backend::portable_display_path(path)
        .display()
        .to_string()
}

fn apply_line_endings(text: &str, mode: LineEndingMode) -> String {
    match mode {
        LineEndingMode::Preserve => text.to_string(),
        LineEndingMode::Normalize => text.replace("\r\n", "\n").replace('\r', "\n"),
    }
}

/// Per-page result counters used to fill [`ContractStats`].
struct ResultCounts {
    whole_file_results: usize,
    ranged_results: usize,
    suppressed_too_large: usize,
    suppressed_binary: usize,
    suppressed_secret_like: usize,
}

fn summarize_results_for_stats(results: &[SearchItem]) -> ResultCounts {
    let mut whole_file_results = 0usize;
    let mut ranged_results = 0usize;
    let mut suppressed_too_large = 0usize;
    let mut suppressed_binary = 0usize;
    let mut suppressed_secret_like = 0usize;

    for result in results {
        let (whole_file_match, content_state) = match result {
            SearchItem::Path { .. } => (true, None),
            SearchItem::Summary {
                whole_file_match,
                content_state,
                ..
            }
            | SearchItem::Matches {
                whole_file_match,
                content_state,
                ..
            }
            | SearchItem::Snippets {
                whole_file_match,
                content_state,
                ..
            }
            | SearchItem::Outline {
                whole_file_match,
                content_state,
                ..
            } => (*whole_file_match, content_state.as_deref()),
            SearchItem::Full {
                result_kind,
                content_state,
                ..
            } => (
                matches!(result_kind, rdump_contracts::ResultKind::WholeFile),
                content_state.as_deref(),
            ),
            // rdump never produces item kinds it does not know.
            SearchItem::Unknown | _ => (false, None),
        };

        if whole_file_match {
            whole_file_results += 1;
        } else {
            ranged_results += 1;
        }

        match content_state {
            Some("skipped:too_large") => suppressed_too_large += 1,
            Some("skipped:binary") => suppressed_binary += 1,
            Some("skipped:secret_like") => suppressed_secret_like += 1,
            _ => {},
        }
    }

    ResultCounts {
        whole_file_results,
        ranged_results,
        suppressed_too_large,
        suppressed_binary,
        suppressed_secret_like,
    }
}

fn content_state_label(state: &crate::ContentState) -> String {
    match state {
        crate::ContentState::Loaded => "loaded".to_string(),
        crate::ContentState::LoadedLossy => "loaded_lossy".to_string(),
        crate::ContentState::Skipped { reason } => format!("skipped:{}", reason.as_str()),
    }
}

/// Rejects limits that make paging impossible: `max_results: 0` yields empty pages
/// whose `next_offset` never advances, so a paging loop would never end.
fn validate_request_limits(limits: Option<&Limits>) -> Result<()> {
    if limits.is_some_and(|limits| limits.max_results == LimitValue::Value(0)) {
        return Err(classify_as(
            ErrorCode::InvalidRequest,
            anyhow::anyhow!(
                "limits.max_results must be at least 1 (use null or omit it for the default)"
            ),
        ));
    }
    Ok(())
}

/// Resolves `limits`: `Unset` fields (or absent limits) take the `DEFAULT_*` values and
/// `Unlimited` becomes `usize::MAX`.
#[must_use]
pub fn resolve_limits(limits: Option<Limits>) -> ResolvedLimits {
    let limits = limits.unwrap_or_else(default_limits);
    ResolvedLimits {
        max_results: resolve_limit(limits.max_results, DEFAULT_MAX_RESULTS),
        max_matches_per_file: resolve_limit(
            limits.max_matches_per_file,
            DEFAULT_MAX_MATCHES_PER_FILE,
        ),
        max_bytes_per_file: resolve_limit(limits.max_bytes_per_file, DEFAULT_MAX_BYTES_PER_FILE),
        max_total_bytes: resolve_limit(limits.max_total_bytes, DEFAULT_MAX_TOTAL_BYTES),
        max_total_tokens: resolve_limit(limits.max_total_tokens, usize::MAX),
        max_match_bytes: resolve_limit(limits.max_match_bytes, DEFAULT_MAX_MATCH_BYTES),
        max_snippet_bytes: resolve_limit(limits.max_snippet_bytes, DEFAULT_MAX_SNIPPET_BYTES),
        max_errors: resolve_limit(limits.max_errors, DEFAULT_MAX_ERRORS),
    }
}

fn resolve_limit(value: LimitValue, default: usize) -> usize {
    match value {
        LimitValue::Value(value) => value,
        LimitValue::Unlimited => usize::MAX,
        LimitValue::Unset => default,
    }
}

fn truncate_string(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }

    let mut boundary = max_bytes;
    while !text.is_char_boundary(boundary) && boundary > 0 {
        boundary -= 1;
    }
    text.get(..boundary).unwrap_or_default().to_string()
}

fn map_diagnostic(diagnostic: &SearchDiagnostic) -> ContractDiagnostic {
    ContractDiagnostic {
        level: format!("{:?}", diagnostic.level).to_lowercase(),
        kind: format!("{:?}", diagnostic.kind).to_lowercase(),
        message: diagnostic.message.clone(),
        path: diagnostic
            .path
            .as_ref()
            .map(|path| path.display().to_string()),
    }
}

pub(crate) fn estimate_search_item_bytes(item: &SearchItem) -> usize {
    const SCALAR_BYTES: usize = 8;

    fn string_bytes(value: &str) -> usize {
        value.len() + 2
    }

    fn option_string_bytes(value: Option<&String>) -> usize {
        value.map(|value| string_bytes(value)).unwrap_or(1)
    }

    fn file_identity_bytes(file: &ContractFileIdentity) -> usize {
        string_bytes(&file.display_path)
            + string_bytes(&file.resolved_path)
            + option_string_bytes(file.root_relative_path.as_ref())
            + SCALAR_BYTES
    }

    fn path_metadata_bytes(metadata: &PathMetadata) -> usize {
        string_bytes(&metadata.permissions_display)
            + metadata
                .modified_unix_millis
                .map(|_| SCALAR_BYTES)
                .unwrap_or(1)
            + SCALAR_BYTES * 3
    }

    fn match_info_bytes(info: &MatchInfo) -> usize {
        option_string_bytes(info.text.as_ref()) + SCALAR_BYTES * 7
    }

    fn snippet_bytes(snippet: &Snippet) -> usize {
        string_bytes(&snippet.text) + string_bytes(&snippet.line_ending) + SCALAR_BYTES * 4
    }

    fn outline_entry_bytes(entry: &rdump_contracts::OutlineEntry) -> usize {
        string_bytes(&entry.kind)
            + string_bytes(&entry.name)
            + string_bytes(&entry.signature)
            + SCALAR_BYTES * 3
    }

    match item {
        SearchItem::Path {
            path,
            file,
            fingerprint,
            metadata,
            ..
        } => {
            string_bytes(path)
                + file_identity_bytes(file)
                + string_bytes(fingerprint)
                + path_metadata_bytes(metadata)
                + SCALAR_BYTES * 4
        },
        SearchItem::Summary {
            path,
            file,
            fingerprint,
            content_state,
            semantic_skip_reasons,
            ..
        } => {
            string_bytes(path)
                + file_identity_bytes(file)
                + string_bytes(fingerprint)
                + option_string_bytes(content_state.as_ref())
                + semantic_skip_reasons.len() * SCALAR_BYTES
                + SCALAR_BYTES * 8
        },
        SearchItem::Matches {
            path,
            file,
            fingerprint,
            matches,
            content_state,
            semantic_skip_reasons,
            ..
        } => {
            string_bytes(path)
                + file_identity_bytes(file)
                + string_bytes(fingerprint)
                + matches.iter().map(match_info_bytes).sum::<usize>()
                + option_string_bytes(content_state.as_ref())
                + semantic_skip_reasons.len() * SCALAR_BYTES
                + SCALAR_BYTES * 8
        },
        SearchItem::Snippets {
            path,
            file,
            fingerprint,
            snippets,
            content_state,
            semantic_skip_reasons,
            ..
        } => {
            string_bytes(path)
                + file_identity_bytes(file)
                + string_bytes(fingerprint)
                + snippets.iter().map(snippet_bytes).sum::<usize>()
                + option_string_bytes(content_state.as_ref())
                + semantic_skip_reasons.len() * SCALAR_BYTES
                + SCALAR_BYTES * 8
        },
        SearchItem::Full {
            path,
            file,
            fingerprint,
            content,
            matches,
            content_state,
            semantic_skip_reasons,
            ..
        } => {
            string_bytes(path)
                + file_identity_bytes(file)
                + string_bytes(fingerprint)
                + string_bytes(content)
                + matches.iter().map(match_info_bytes).sum::<usize>()
                + option_string_bytes(content_state.as_ref())
                + semantic_skip_reasons.len() * SCALAR_BYTES
                + SCALAR_BYTES * 10
        },
        SearchItem::Outline {
            path,
            file,
            fingerprint,
            definitions,
            content_state,
            semantic_skip_reasons,
            ..
        } => {
            string_bytes(path)
                + file_identity_bytes(file)
                + string_bytes(fingerprint)
                + definitions.iter().map(outline_entry_bytes).sum::<usize>()
                + option_string_bytes(content_state.as_ref())
                + semantic_skip_reasons.len() * SCALAR_BYTES
                + SCALAR_BYTES * 8
        },
        SearchItem::Unknown | _ => SCALAR_BYTES,
    }
}

/// Describes the coordinate conventions used in match payloads.
#[must_use]
pub fn coordinate_semantics() -> MatchCoordinateSemantics {
    MatchCoordinateSemantics {
        line_numbers: "1-indexed lines".to_string(),
        columns: "0-indexed byte offsets within the line".to_string(),
        byte_ranges: "0-indexed byte offsets within the file".to_string(),
    }
}

/// The overall status. A file not fully evaluated (a semantic budget ran out on it, or its
/// content was over the size bound) makes the search partial but not truncated: the
/// search itself ran to completion.
fn derive_status(
    results: &[SearchItem],
    errors: &[ContractError],
    truncated: bool,
    file_not_fully_evaluated: bool,
) -> SearchStatus {
    if truncated {
        return SearchStatus::TruncatedSuccess;
    }
    if !errors.is_empty() || file_not_fully_evaluated {
        return SearchStatus::PartialSuccess;
    }
    if !results.is_empty() && results.iter().all(item_is_policy_suppressed) {
        return SearchStatus::PolicySuppressed;
    }
    SearchStatus::FullSuccess
}

fn item_is_policy_suppressed(item: &SearchItem) -> bool {
    match item {
        SearchItem::Summary { content_state, .. }
        | SearchItem::Matches { content_state, .. }
        | SearchItem::Snippets { content_state, .. }
        | SearchItem::Full { content_state, .. }
        | SearchItem::Outline { content_state, .. } => content_state
            .as_deref()
            .is_some_and(|state| state.starts_with("skipped:")),
        SearchItem::Path { .. } | SearchItem::Unknown | _ => false,
    }
}

fn map_file_identity(identity: &crate::FileIdentity) -> ContractFileIdentity {
    ContractFileIdentity {
        display_path: identity.display_path.display().to_string(),
        resolved_path: identity.resolved_path.display().to_string(),
        root_relative_path: identity.root_relative_path.as_ref().map(|path| {
            crate::backend::portable_display_path(path.clone())
                .display()
                .to_string()
        }),
        resolution: match identity.resolution {
            crate::PathResolution::Canonical => rdump_contracts::PathResolution::Canonical,
            crate::PathResolution::Fallback => rdump_contracts::PathResolution::Fallback,
        },
    }
}

fn map_result_kind(kind: crate::ResultKind) -> ContractResultKind {
    match kind {
        crate::ResultKind::WholeFile => ContractResultKind::WholeFile,
        crate::ResultKind::Ranged => ContractResultKind::Ranged,
    }
}

fn map_semantic_skip_reason(reason: crate::SemanticSkipReason) -> ContractSemanticSkipReason {
    match reason {
        crate::SemanticSkipReason::UnsupportedLanguage => {
            ContractSemanticSkipReason::UnsupportedLanguage
        },
        crate::SemanticSkipReason::ParseFailed => ContractSemanticSkipReason::ParseFailed,
        crate::SemanticSkipReason::ContentUnavailable => {
            ContractSemanticSkipReason::ContentUnavailable
        },
        crate::SemanticSkipReason::BudgetExhausted => ContractSemanticSkipReason::BudgetExhausted,
    }
}

/// Applies the request's execution profile.
///
/// Budgets: fills only the budgets the request left unset (see
/// [`apply_profile_budget_defaults`]). Error mode: see [`resolved_error_mode`].
/// Profiles do not change output limits; `limits` fields that are unset use
/// [`default_limits`].
fn apply_execution_profile(request: &SearchRequest, options: &mut SearchOptions) {
    if let Some(profile) = request.execution_profile {
        apply_profile_budget_defaults(profile, options);
    }
    options.error_mode = resolved_error_mode(request);
}

/// The error mode a request runs with: an explicit `error_mode` always wins; when it
/// is omitted, the `batch` profile uses `fail_fast` and everything else `skip_errors`.
#[must_use]
pub fn resolved_error_mode(request: &SearchRequest) -> ErrorMode {
    match (request.error_mode, request.execution_profile) {
        (Some(mode), _) => mode,
        (None, Some(ExecutionProfile::Batch)) => ErrorMode::FailFast,
        (None, Some(ExecutionProfile::Interactive | ExecutionProfile::Agent) | None) => {
            ErrorMode::SkipErrors
        },
    }
}

/// Fills the budgets an execution profile implies, keeping any value already set (an
/// execution budget of `0` counts as unset).
///
/// - `interactive`: none.
/// - `batch`: 60 s execution, 5 s semantic budget per file.
/// - `agent`: 15 s execution, 1.5 s semantic budget per file, 25 semantic matches per file.
///
/// Applied on both the request path and the library path (from
/// [`SearchOptions::execution_profile`]).
pub(crate) fn apply_profile_budget_defaults(
    profile: ExecutionProfile,
    options: &mut SearchOptions,
) {
    // An execution budget of 0 means "no budget from the caller", like `None`
    // (see `SearchOptions::execution_budget_ms`), so the profile fills it too.
    if options.execution_budget_ms == Some(0) && profile != ExecutionProfile::Interactive {
        options.execution_budget_ms = None;
    }
    match profile {
        ExecutionProfile::Interactive => {},
        ExecutionProfile::Batch => {
            let _execution_budget = options.execution_budget_ms.get_or_insert(60_000);
            let _semantic_budget = options.semantic_budget_ms.get_or_insert(5_000);
        },
        ExecutionProfile::Agent => {
            let _execution_budget = options.execution_budget_ms.get_or_insert(15_000);
            let _semantic_budget = options.semantic_budget_ms.get_or_insert(1_500);
            let _max_matches = options.max_semantic_matches_per_file.get_or_insert(25);
        },
    }
}

/// Returns the machine-readable catalog of predicates, categories, and aliases.
#[must_use]
pub fn predicate_catalog() -> PredicateCatalog {
    let mut predicates = vec![
        PredicateDescriptor {
            name: "contains".to_string(),
            category: "content".to_string(),
            aliases: vec!["c".to_string()],
            deprecated_aliases: vec!["content".to_string()],
        },
        PredicateDescriptor {
            name: "matches".to_string(),
            category: "content".to_string(),
            aliases: vec!["m".to_string()],
            deprecated_aliases: Vec::new(),
        },
    ];
    for name in [
        "ext",
        "name",
        "path",
        "path_exact",
        "in",
        "size",
        "modified",
        "changed",
    ] {
        predicates.push(PredicateDescriptor {
            name: name.to_string(),
            category: "metadata".to_string(),
            aliases: Vec::new(),
            deprecated_aliases: Vec::new(),
        });
    }
    for name in [
        "def",
        "func",
        "import",
        "class",
        "struct",
        "enum",
        "interface",
        "trait",
        "type",
        "impl",
        "macro",
        "module",
        "object",
        "protocol",
        "comment",
        "str",
        "call",
        "component",
        "element",
        "hook",
        "customhook",
        "prop",
    ] {
        predicates.push(PredicateDescriptor {
            name: name.to_string(),
            category: "semantic".to_string(),
            aliases: Vec::new(),
            deprecated_aliases: Vec::new(),
        });
    }
    predicates.sort_by(|left, right| left.name.cmp(&right.name));
    PredicateCatalog {
        schema_version: SCHEMA_VERSION.to_string(),
        predicates,
    }
}

fn path_metadata(
    backend: &dyn crate::backend::SearchBackend,
    path: &std::path::Path,
) -> Result<PathMetadata> {
    Ok(backend.stat(path)?.to_path_metadata())
}

fn backend_path_fingerprint(
    metadata: &crate::backend::BackendMetadata,
    _resolved_path: &std::path::Path,
) -> String {
    metadata.stable_token.clone().unwrap_or_else(|| {
        format!(
            "{}:{}:{}:{}:{}",
            metadata.size_bytes,
            metadata.modified_unix_millis.unwrap_or_default(),
            metadata.readonly,
            metadata.device_id.unwrap_or_default(),
            metadata.inode.unwrap_or_default()
        )
    })
}

/// Returns the machine-readable language-by-predicate capability matrix.
#[must_use]
pub fn language_capability_matrix() -> LanguageCapabilityMatrix {
    LanguageCapabilityMatrix {
        schema_version: SCHEMA_VERSION.to_string(),
        capture_convention:
            "Language-profile queries that emit hunks must expose tree-sitter captures named @match."
                .to_string(),
        languages: crate::predicates::code_aware::profiles::list_canonical_language_profiles()
            .into_iter()
            .map(|profile| rdump_contracts::LanguageInfo {
                id: profile.id.to_string(),
                name: profile.profile.name.to_string(),
                extensions: profile
                    .profile
                    .extensions
                    .iter()
                    .map(|extension| extension.to_string())
                    .collect(),
                aliases: profile
                    .aliases
                    .iter()
                    .map(|alias| alias.to_string())
                    .collect(),
                support_tier: crate::predicates::code_aware::profiles::support_tier_for_id(
                    profile.id,
                ),
                predicates: rdump_contracts::LanguagePredicates {
                    metadata: vec![
                        "ext".to_string(),
                        "name".to_string(),
                        "path".to_string(),
                        "in".to_string(),
                        "size".to_string(),
                        "modified".to_string(),
                        "changed".to_string(),
                    ],
                    content: vec!["contains".to_string(), "matches".to_string()],
                    semantic: {
                        let mut semantic: Vec<String> = profile
                            .profile
                            .queries
                            .keys()
                            .map(|key| key.as_ref().to_string())
                            .collect();
                        semantic.sort();
                        semantic
                    },
                },
                outline: crate::predicates::code_aware::profiles::outline_support_for_language(
                    profile.profile.name,
                )
                .as_str()
                .to_string(),
                semantic_caveats: crate::predicates::code_aware::profiles::semantic_caveats_for_id(
                    profile.id,
                )
                .into_iter()
                .map(str::to_string)
                .collect(),
            })
            .collect(),
    }
}

fn output_mode_label(mode: OutputMode) -> &'static str {
    match mode {
        OutputMode::Paths => "paths",
        OutputMode::Matches => "matches",
        OutputMode::Snippets => "snippets",
        OutputMode::Full => "full",
        OutputMode::Summary => "summary",
        OutputMode::Outline => "outline",
    }
}

fn item_path(item: &SearchItem) -> &str {
    match item {
        SearchItem::Path { path, .. }
        | SearchItem::Summary { path, .. }
        | SearchItem::Matches { path, .. }
        | SearchItem::Snippets { path, .. }
        | SearchItem::Full { path, .. }
        | SearchItem::Outline { path, .. } => path,
        SearchItem::Unknown | _ => "",
    }
}

/// Builds a [`ContractError`] with remediation hints pointing at the runtime docs.
#[must_use]
pub fn contract_error(
    code: ErrorCode,
    message: impl Into<String>,
    field: Option<String>,
    retryable: bool,
    suggested_action: Option<String>,
) -> ContractError {
    ContractError {
        code,
        message: message.into(),
        field,
        remediation: ErrorRemediation {
            retryable,
            suggested_action,
            docs_uri: Some("rdump://docs/runtime".to_string()),
        },
    }
}

/// Wraps `error` in a versioned [`ErrorEnvelope`] with `status`.
#[must_use]
pub fn error_envelope(error: ContractError, status: SearchStatus) -> ErrorEnvelope {
    ErrorEnvelope {
        schema_version: SCHEMA_VERSION.to_string(),
        status,
        error,
    }
}

/// An error that carries its contract [`ErrorCode`] explicitly (Rust-OE CLI-2).
///
/// Producers that know an error's class (query parsing and predicate validation,
/// execution budgets, cancellation, per-file I/O) return it so that [`classify_error`]
/// does not have to guess from message text.
///
/// [`classify_as`] builds one from another error in one of three ways:
///
/// - A bare message with no cause (for example `anyhow!("invalid query syntax: ...")`)
///   becomes the classified error's own message, so `Display` is unchanged and nothing
///   is lost.
/// - An error with causes (for example `io_err.context("failed to read file x")`) keeps
///   its top-level message as `Display` and its causes as
///   [`source`](std::error::Error::source): `{err}` reads as before, and every cause,
///   including an `io::Error`, is reachable through [`anyhow::Error::chain`] and
///   [`anyhow::Error::root_cause`].
/// - A typed error with no cause (for example a bare `io::Error`) becomes the `source`,
///   and `Display` is a short label for the class (for example `search failed`), so the
///   typed error stays reachable through `chain()`; `{err:#}` reads
///   `search failed: <error>`.
///
/// [`inner`](Self::inner) always returns the wrapped error unchanged.
#[derive(Debug)]
pub struct ClassifiedError {
    code: ErrorCode,
    message: String,
    inner: Option<anyhow::Error>,
}

/// The `Display` label of a [`ClassifiedError`] that wraps another error.
const fn class_label(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::InvalidRequest => "invalid request",
        ErrorCode::QuerySyntax => "invalid query syntax",
        ErrorCode::QueryValidation => "invalid query",
        ErrorCode::Config => "configuration error",
        ErrorCode::SearchExecution => "search failed",
        ErrorCode::SearchBudgetExceeded => "search budget exceeded",
        ErrorCode::SearchCancelled => "search cancelled",
        ErrorCode::AsyncJoin => "search task failed",
        ErrorCode::UnsupportedLanguage => "unsupported language",
        ErrorCode::Internal => "internal error",
        ErrorCode::Unknown | _ => "error",
    }
}

impl ClassifiedError {
    /// Creates an error classified as `code` with the user-facing `message`.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            inner: None,
        }
    }

    /// The contract classification of this error.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        self.code
    }

    /// The error this classification wraps, if any. It is also this error's
    /// [`source`](std::error::Error::source).
    #[must_use]
    pub const fn inner(&self) -> Option<&anyhow::Error> {
        self.inner.as_ref()
    }
}

impl ClassifiedError {
    /// Whether the wrapped error has causes of its own (and so supplies `Display`).
    fn wraps_chain(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|inner| inner.source().is_some())
    }
}

impl std::fmt::Display for ClassifiedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.inner {
            // The wrapped chain's top-level message; its causes follow through `source`.
            Some(inner) if self.wraps_chain() => std::fmt::Display::fmt(inner, f),
            _ => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for ClassifiedError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        let inner: &(dyn std::error::Error + 'static) = self.inner.as_ref()?.as_ref();
        if self.wraps_chain() {
            // The wrapped error's own message is already this error's `Display`.
            inner.source()
        } else {
            Some(inner)
        }
    }
}

/// Classifies `err` as `code` without discarding it (see [`ClassifiedError`]): `{err}`
/// keeps `err`'s top-level message (a class label is used only for a typed error with
/// no causes), and `err`'s whole chain stays reachable. An error that is already classified anywhere
/// in its chain keeps its existing class.
#[must_use]
pub fn classify_as(code: ErrorCode, err: anyhow::Error) -> anyhow::Error {
    if err.chain().any(|cause| cause.is::<ClassifiedError>()) {
        return err;
    }
    let bare_message = err.source().is_none()
        && (err.downcast_ref::<String>().is_some() || err.downcast_ref::<&str>().is_some());
    if bare_message {
        return anyhow::Error::new(ClassifiedError::new(code, err.to_string()));
    }
    anyhow::Error::new(ClassifiedError {
        code,
        message: class_label(code).to_string(),
        inner: Some(err),
    })
}

/// Whether any cause in `err`'s chain is an `std::io::Error` that satisfies `predicate`.
#[must_use]
pub fn io_error_in_chain(err: &anyhow::Error, predicate: impl Fn(&std::io::Error) -> bool) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(&predicate)
    })
}

/// Builds the contract error (remediation, retryability) for a known `code`.
#[must_use]
pub fn contract_error_for_code(code: ErrorCode, message: &str) -> ContractError {
    match code {
        ErrorCode::QuerySyntax | ErrorCode::QueryValidation => contract_error(
            code,
            message.to_string(),
            None,
            false,
            Some("Run `rdump query explain` or `validate_query` to inspect the query.".to_string()),
        ),
        ErrorCode::SearchBudgetExceeded => contract_error(
            code,
            message.to_string(),
            None,
            true,
            Some(
                "Increase execution_budget_ms or narrow the query with ext:/preset filters."
                    .to_string(),
            ),
        ),
        ErrorCode::SearchCancelled => contract_error(
            code,
            message.to_string(),
            None,
            true,
            Some("Retry the search or increase the host timeout.".to_string()),
        ),
        // `ErrorCode` is non-exhaustive: codes added later get the generic remediation.
        ErrorCode::InvalidRequest
        | ErrorCode::Config
        | ErrorCode::SearchExecution
        | ErrorCode::AsyncJoin
        | ErrorCode::UnsupportedLanguage
        | ErrorCode::Internal
        | _ => contract_error(
            code,
            message.to_string(),
            None,
            false,
            Some("Review diagnostics and try --fail-fast for the first failing file.".to_string()),
        ),
    }
}

/// Classifies an error message into a [`ContractError`] code by keyword heuristics:
/// mentions of "query"/"predicate"/"syntax" → `QueryValidation`, "time budget" →
/// `SearchBudgetExceeded`, "cancel" → `SearchCancelled`, else `SearchExecution`.
///
/// This is substring matching on the message text, so unrelated text containing those
/// words (for example a path) can be misclassified. Prefer [`classify_error`], which
/// uses explicit [`ClassifiedError`] classes first.
#[must_use]
pub fn classify_error_message(message: &str) -> ContractError {
    let lower = message.to_ascii_lowercase();
    let code = if lower.contains("query") || lower.contains("predicate") || lower.contains("syntax")
    {
        ErrorCode::QueryValidation
    } else if lower.contains("time budget") {
        ErrorCode::SearchBudgetExceeded
    } else if lower.contains("cancel") {
        ErrorCode::SearchCancelled
    } else {
        ErrorCode::SearchExecution
    };
    contract_error_for_code(code, message)
}

/// Classifies `err` into a [`ContractError`] (Rust-OE CLI-2).
///
/// Uses, in order: an explicit [`ClassifiedError`] anywhere in the chain; then any
/// `std::io::Error` in the chain → `SearchExecution` (operational failure, so a path that
/// merely contains "query" is not reported as a query problem); otherwise the legacy
/// [`classify_error_message`] heuristic on the top-level message. The contract message
/// is the full context chain (`{err:#}`), so the root cause is not lost.
#[must_use]
pub fn classify_error(err: &anyhow::Error) -> ContractError {
    let message = format!("{err:#}");
    if let Some(classified) = err
        .chain()
        .find_map(|cause| cause.downcast_ref::<ClassifiedError>())
    {
        return contract_error_for_code(classified.code(), &message);
    }
    if io_error_in_chain(err, |_| true) {
        return contract_error_for_code(ErrorCode::SearchExecution, &message);
    }
    contract_error_for_code(classify_error_message(&err.to_string()).code, &message)
}

/// The explicit [`ErrorCode`] of `err`, if a [`ClassifiedError`] is in its chain.
#[must_use]
pub fn explicit_error_code(err: &anyhow::Error) -> Option<ErrorCode> {
    err.chain()
        .find_map(|cause| cause.downcast_ref::<ClassifiedError>())
        .map(ClassifiedError::code)
}

#[cfg(test)]
mod classification_tests {
    use super::*;

    #[test]
    fn classify_error_prefers_explicit_classes_over_message_text() {
        let io_error = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        ))
        .context("failed to read file src/query.rs");
        assert_eq!(
            classify_error(&io_error).code,
            ErrorCode::SearchExecution,
            "an I/O failure on a path containing 'query' is operational, not a query error"
        );

        let parse_error = crate::parser::parse_query("ext:rs & &").expect_err("invalid query");
        let wrapped = parse_error.context("failed to plan search");
        assert_eq!(
            classify_error(&wrapped).code,
            ErrorCode::QueryValidation,
            "a parser error stays a query error under added context"
        );

        let budget = anyhow::Error::new(ClassifiedError::new(
            ErrorCode::SearchBudgetExceeded,
            "search exceeded configured time budget of 5ms",
        ));
        let contract = classify_error(&budget);
        assert_eq!(
            contract.code,
            ErrorCode::SearchBudgetExceeded,
            "explicit class wins"
        );
        assert!(
            contract.remediation.retryable,
            "budget errors are retryable"
        );
    }

    #[test]
    fn classified_io_error_stays_reachable_through_chain_and_root_cause() {
        let io_error = std::io::Error::new(std::io::ErrorKind::NotFound, "gone");
        let classified = classify_as(ErrorCode::SearchExecution, anyhow::Error::new(io_error));
        assert!(
            classified.chain().any(|cause| cause.is::<std::io::Error>()),
            "chain must include the wrapped io::Error"
        );
        assert!(classified.root_cause().is::<std::io::Error>());
        assert!(io_error_in_chain(&classified, |io| io.kind() == std::io::ErrorKind::NotFound));
        assert_eq!(format!("{classified:#}"), "search failed: gone");
        assert_eq!(
            explicit_error_code(&classified),
            Some(ErrorCode::SearchExecution)
        );

        let with_context = classify_as(
            ErrorCode::Config,
            anyhow::Error::new(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "denied",
            ))
            .context("failed to read config"),
        );
        // A chain keeps its own top-level message: `{err}` stays informative.
        assert_eq!(format!("{with_context}"), "failed to read config");
        assert_eq!(format!("{with_context:#}"), "failed to read config: denied");
        assert!(with_context.root_cause().is::<std::io::Error>());
        assert!(
            with_context
                .chain()
                .any(|cause| cause.is::<std::io::Error>())
        );
        assert_eq!(explicit_error_code(&with_context), Some(ErrorCode::Config));

        let message = classify_as(
            ErrorCode::QueryValidation,
            anyhow::anyhow!("invalid query syntax: {}", "x"),
        );
        assert_eq!(format!("{message:#}"), "invalid query syntax: x");
        assert_eq!(
            explicit_error_code(&message),
            Some(ErrorCode::QueryValidation)
        );
    }
}
