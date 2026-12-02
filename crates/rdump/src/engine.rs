//! Streaming search engine: discovery, staged predicate evaluation, and raw results.

use crate::backend::{
    DiscoveryInterrupt, DiscoveryRequest, SearchBackend, build_directory_hotspots,
    saturating_millis,
};
use crate::evaluator::{Evaluator, FileContext, MatchResult};
use crate::parser::{self, AstNode, PredicateKey};
use crate::planner::resolve_effective_query;
use crate::predicates::code_aware::CodeAwareSettings;
use crate::predicates::{self, PredicateRegistry};
use crate::request::{ClassifiedError, classify_as};
use crate::{
    FileSnapshot, PathResolution, RawSearchItem, SearchCancellationToken, SearchDiagnostic,
    SearchOptions, SearchStats,
};
use anyhow::{Result, anyhow};
use rdump_contracts::ErrorCode;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Time accounting for one search's execution budget.
///
/// Only active work counts: the clock runs from the start of planning through discovery
/// and while results are being produced, and a pager pauses it between pages so that a
/// continuation requested later is not charged for the idle time in between.
#[derive(Debug)]
pub(crate) struct SearchClock {
    budget: Option<Duration>,
    state: Mutex<ClockState>,
}

#[derive(Debug)]
struct ClockState {
    accumulated: Duration,
    running_since: Option<Instant>,
}

impl SearchClock {
    /// A running clock with an optional budget.
    pub(crate) fn started(budget: Option<Duration>) -> Self {
        Self {
            budget,
            state: Mutex::new(ClockState {
                accumulated: Duration::ZERO,
                running_since: Some(Instant::now()),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ClockState> {
        // Each update leaves the state consistent, so a poisoned lock is still usable.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stops charging time to the budget until [`resume`](Self::resume).
    pub(crate) fn pause(&self) {
        let mut state = self.lock();
        if let Some(since) = state.running_since.take() {
            state.accumulated = state.accumulated.saturating_add(since.elapsed());
        }
    }

    /// Starts charging time to the budget again.
    pub(crate) fn resume(&self) {
        let mut state = self.lock();
        if state.running_since.is_none() {
            state.running_since = Some(Instant::now());
        }
    }

    /// Active time charged so far.
    pub(crate) fn elapsed(&self) -> Duration {
        let state = self.lock();
        state.accumulated.saturating_add(
            state
                .running_since
                .map_or(Duration::ZERO, |since| since.elapsed()),
        )
    }

    /// The configured budget, if any.
    pub(crate) const fn budget(&self) -> Option<Duration> {
        self.budget
    }

    /// Whether the active time has passed the budget.
    pub(crate) fn exceeded(&self) -> bool {
        self.budget.is_some_and(|budget| self.elapsed() > budget)
    }

    /// The instant at which the budget runs out if the clock keeps running.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        let remaining = self.budget?.saturating_sub(self.elapsed());
        Instant::now().checked_add(remaining)
    }
}

/// Context attached to a per-file evaluation failure, naming the file.
#[derive(Debug, Clone)]
pub(crate) struct FileEvaluationError {
    pub(crate) path: PathBuf,
    stage: &'static str,
}

impl fmt::Display for FileEvaluationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "error {} {}", self.stage, self.path.display())
    }
}

/// The file a per-file failure concerns, if `err` names one.
///
/// `FileEvaluationError` is attached as anyhow context, which `chain()` cannot downcast,
/// so a classified wrapper is looked through with [`ClassifiedError::inner`].
pub(crate) fn failed_file_path(err: &anyhow::Error) -> Option<PathBuf> {
    let direct = err.downcast_ref::<FileEvaluationError>();
    let wrapped = err
        .downcast_ref::<ClassifiedError>()
        .and_then(ClassifiedError::inner)
        .and_then(|inner| inner.downcast_ref::<FileEvaluationError>());
    direct.or(wrapped).map(|file| file.path.clone())
}

/// Wraps a per-file failure: keeps its cause chain, names the file, and classifies it
/// as a search execution failure unless it already carries a class.
fn per_file_error(err: anyhow::Error, path: &Path, stage: &'static str) -> anyhow::Error {
    classify_as(
        ErrorCode::SearchExecution,
        err.context(FileEvaluationError {
            path: path.to_path_buf(),
            stage,
        }),
    )
}

pub(crate) struct RawSearchReport {
    pub(crate) results: Vec<RawSearchItem>,
    #[allow(
        dead_code,
        reason = "collected for callers; the CLI currently reads only results"
    )]
    pub(crate) stats: SearchStats,
    #[allow(
        dead_code,
        reason = "collected for callers; the CLI currently reads only results"
    )]
    pub(crate) diagnostics: Vec<SearchDiagnostic>,
}

#[derive(Clone)]
struct CandidateEntry {
    identity: crate::backend::BackendPathIdentity,
    estimated_bytes: usize,
}

pub(crate) struct SearchRawIterator {
    backend: Arc<dyn SearchBackend>,
    candidates: Vec<CandidateEntry>,
    next_candidate: usize,
    canonical_root: PathBuf,
    options: SearchOptions,
    stats: SearchStats,
    diagnostics: Vec<SearchDiagnostic>,
    clock: Arc<SearchClock>,
    budget_exhausted: bool,
    metadata_evaluator: Evaluator,
    full_evaluator: Evaluator,
    semantic_telemetry: Arc<predicates::code_aware::SemanticTelemetry>,
    query_cache_hits_before: usize,
    query_cache_misses_before: usize,
    cancellation: Option<SearchCancellationToken>,
    /// Candidates between cancellation checks
    /// ([`crate::SearchExecutionPolicy::cancellation_check_interval`]; at least 1).
    cancel_check_interval: usize,
    cancelled: bool,
    remaining_candidate_bytes: usize,
    /// A budget error raised during discovery, returned as the first item.
    pending_budget_error: Option<anyhow::Error>,
}

impl fmt::Debug for SearchRawIterator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchRawIterator")
            .field("next_candidate", &self.next_candidate)
            .field("candidate_files", &self.stats.candidate_files)
            .field("matched_files", &self.stats.matched_files)
            .field("cancelled", &self.cancelled)
            .finish()
    }
}

impl SearchRawIterator {
    pub(crate) fn new(
        backend: Arc<dyn SearchBackend>,
        query: &str,
        requested: &SearchOptions,
        cancellation: Option<SearchCancellationToken>,
    ) -> Result<Self> {
        // The library path honors `execution_profile` budgets too (the request path has
        // already filled them; filling is idempotent).
        let mut profiled = requested.clone();
        if let Some(profile) = requested.execution_profile {
            crate::request::apply_profile_budget_defaults(profile, &mut profiled);
        }
        let options = &profiled;
        let clock = Arc::new(SearchClock::started(search_time_budget(options)?));
        let canonical_root = backend
            .normalize_root(&options.root)
            .map_err(|err| classify_as(ErrorCode::InvalidRequest, err))?;
        let query_to_parse = resolve_effective_query(query, options)?;
        let ast = crate::planner::optimize_ast(parser::parse_query(&query_to_parse)?);
        validate_ast_predicates(
            &ast,
            &predicates::create_predicate_registry(),
            options.semantic_match_mode,
        )
        .map_err(|err| classify_as(ErrorCode::QueryValidation, err))?;
        // `changed:` asks git once, up front, so evaluation is a set lookup per file.
        let changed_sets = predicates::changed::resolve_changed_sets(
            &ast,
            &canonical_root,
            &predicates::changed::GitInterrupt {
                deadline: clock.deadline(),
                budget: clock.budget(),
                cancellation: cancellation.clone(),
            },
        )?;

        let walk_started = Instant::now();
        let discovered = backend.discover_with_interrupt(
            &DiscoveryRequest {
                root: canonical_root.clone(),
                display_root: options.root.clone(),
                no_ignore: options.no_ignore,
                hidden: options.hidden,
                max_depth: options.max_depth,
                ignore_debug: options.ignore_debug,
            },
            &DiscoveryInterrupt::new(clock.deadline(), clock.budget(), cancellation.clone()),
        );
        // A budget that runs out during discovery ends the search exactly as one that runs
        // out later does: the iterator yields the budget error once and stops, so request
        // pages report `truncation_reason: "execution_budget"` whichever phase it hit.
        let (discovery, pending_budget_error) = match discovered {
            Ok(discovery) => (discovery, None),
            Err(err)
                if crate::request::explicit_error_code(&err)
                    == Some(ErrorCode::SearchBudgetExceeded) =>
            {
                (crate::backend::DiscoveryReport::default(), Some(err))
            },
            Err(err) => return Err(err),
        };

        let candidates: Vec<CandidateEntry> = discovery
            .candidates
            .into_iter()
            .map(|identity| {
                let estimated_bytes = identity.resolved_path.as_os_str().len()
                    + identity.display_path.as_os_str().len()
                    + identity
                        .root_relative_path
                        .as_ref()
                        .map(|path| path.as_os_str().len())
                        .unwrap_or_default()
                    + 64;
                CandidateEntry {
                    identity,
                    estimated_bytes,
                }
            })
            .collect();

        let mut stats = SearchStats {
            candidate_files: candidates.len(),
            hidden_skipped: discovery.hidden_skipped,
            ignore_skipped: discovery.ignore_skipped,
            max_depth_skipped: discovery.max_depth_skipped,
            unreadable_entries: discovery.unreadable_entries,
            root_boundary_excluded: discovery.root_boundary_excluded,
            directory_hotspots: build_directory_hotspots(
                &candidates
                    .iter()
                    .map(|candidate| candidate.identity.clone())
                    .collect::<Vec<_>>(),
            ),
            walk_millis: saturating_millis(walk_started.elapsed()),
            ..Default::default()
        };

        let mut diagnostics = discovery.diagnostics;
        // Files below the *default* depth cap were left out without the caller asking
        // for a depth limit; say so instead of reporting a complete search.
        if options.max_depth.is_none() && stats.max_depth_skipped > 0 {
            diagnostics.push(SearchDiagnostic::walk_warning(
                None,
                format!(
                    "{} file(s) deeper than the default depth limit of {} were not searched; \
                     set max_depth to search deeper",
                    stats.max_depth_skipped,
                    crate::limits::DEFAULT_MAX_DEPTH
                ),
            ));
        }

        let mut metadata_registry = predicates::create_metadata_predicate_registry();
        if let Some(sets) = &changed_sets {
            predicates::changed::install_changed_sets(&mut metadata_registry, sets);
        }
        let metadata_evaluator = Evaluator::new(ast.clone(), metadata_registry);
        let (query_cache_hits_before, query_cache_misses_before) =
            predicates::code_aware::query_cache_metrics_snapshot();
        let semantic_telemetry = Arc::new(predicates::code_aware::SemanticTelemetry::default());
        let mut code_settings = CodeAwareSettings::from_options(options);
        code_settings.telemetry = Some(Arc::clone(&semantic_telemetry));
        code_settings.search_clock = Some(Arc::clone(&clock));
        code_settings.cancellation.clone_from(&cancellation);
        let mut full_registry = predicates::create_predicate_registry_with_settings(code_settings);
        if let Some(sets) = &changed_sets {
            predicates::changed::install_changed_sets(&mut full_registry, sets);
        }
        let full_evaluator = Evaluator::new(ast, full_registry);

        let remaining_candidate_bytes = candidates
            .iter()
            .map(|candidate| candidate.estimated_bytes)
            .sum();
        stats.query_cache_hits = 0;
        stats.query_cache_misses = 0;

        Ok(Self {
            backend,
            candidates,
            next_candidate: 0,
            canonical_root,
            options: options.clone(),
            stats,
            diagnostics,
            clock,
            budget_exhausted: false,
            metadata_evaluator,
            full_evaluator,
            semantic_telemetry,
            query_cache_hits_before,
            query_cache_misses_before,
            cancellation,
            cancel_check_interval: crate::search_execution_policy()
                .cancellation_check_interval
                .max(1),
            cancelled: false,
            remaining_candidate_bytes,
            pending_budget_error,
        })
    }

    pub(crate) fn stats(&self) -> &SearchStats {
        &self.stats
    }

    /// Outline settings for this search: its semantic options, execution-budget clock
    /// and cancellation, so outlining a result stops when the search would.
    pub(crate) fn outline_settings(
        &self,
        all: bool,
        max_definitions: Option<usize>,
    ) -> predicates::code_aware::outline::OutlineSettings {
        let mut settings =
            predicates::code_aware::outline::OutlineSettings::from_options(&self.options, all);
        settings.code_aware.search_clock = Some(Arc::clone(&self.clock));
        settings
            .code_aware
            .cancellation
            .clone_from(&self.cancellation);
        settings.max_definitions = max_definitions;
        settings
    }

    pub(crate) fn diagnostics(&self) -> &[SearchDiagnostic] {
        &self.diagnostics
    }

    /// Upper bound on the items still to come: unevaluated candidates, plus a budget
    /// error from discovery that has not been yielded yet.
    pub(crate) fn remaining_hint(&self) -> usize {
        self.candidates
            .len()
            .saturating_sub(self.next_candidate)
            .saturating_add(usize::from(self.pending_budget_error.is_some()))
    }

    pub(crate) fn was_cancelled(&self) -> bool {
        self.cancelled
    }

    /// Why discovery may have missed files, when it did: unreadable entries or files
    /// below the default depth cap. Such a search is incomplete, not a full success.
    pub(crate) fn discovery_gap_message(&self) -> Option<String> {
        discovery_gap_message(&self.stats, self.options.max_depth.is_none())
    }

    /// Whether the search stopped because its execution budget ran out.
    pub(crate) fn budget_exhausted(&self) -> bool {
        self.budget_exhausted
    }

    /// Stops charging time to the execution budget (between pages).
    pub(crate) fn pause_clock(&self) {
        self.clock.pause();
    }

    /// Resumes charging time to the execution budget.
    pub(crate) fn resume_clock(&self) {
        self.clock.resume();
    }

    pub(crate) fn estimated_state_bytes(&self) -> usize {
        self.remaining_candidate_bytes
            + self
                .diagnostics
                .iter()
                .map(|diagnostic| {
                    diagnostic.message.len()
                        + diagnostic
                            .path
                            .as_ref()
                            .map(|path| path.as_os_str().len())
                            .unwrap_or_default()
                        + 32
                })
                .sum::<usize>()
    }

    /// A non-matching file whose content was over the size bound was evaluated against an
    /// empty string; report the skip, or the non-match reads as a complete answer
    /// (Rust-OE INPUT-7). Matching files carry their skip on the result instead.
    fn record_unexamined_content(&mut self, context: &FileContext) {
        if let Some(skipped) = context.too_large_content_diagnostics() {
            self.diagnostics.extend(skipped.iter().cloned());
        }
    }

    fn refresh_runtime_stats(&mut self) {
        self.stats.semantic_parse_failures = self.semantic_telemetry.total_parse_failures();
        self.stats.semantic_budget_exhaustions = self.semantic_telemetry.budget_exhaustions();
        self.stats.semantic_parse_failures_by_language =
            self.semantic_telemetry.parse_failures_by_language();
        self.stats.semantic_degraded_parses = self.semantic_telemetry.total_degraded_parses();
        self.stats.semantic_degraded_parses_by_language =
            self.semantic_telemetry.degraded_parses_by_language();
        self.stats.tree_cache_hits = self.semantic_telemetry.tree_cache_hits();
        self.stats.tree_cache_misses = self.semantic_telemetry.tree_cache_misses();
        let (cache_hits_after, cache_misses_after) =
            predicates::code_aware::query_cache_metrics_snapshot();
        self.stats.query_cache_hits = cache_hits_after.saturating_sub(self.query_cache_hits_before);
        self.stats.query_cache_misses =
            cache_misses_after.saturating_sub(self.query_cache_misses_before);
        self.stats.diagnostics = self.diagnostics.len();
    }

    fn next_candidate(&mut self) -> Option<CandidateEntry> {
        let candidate = self.candidates.get(self.next_candidate)?.clone();
        self.next_candidate += 1;
        self.remaining_candidate_bytes = self
            .remaining_candidate_bytes
            .saturating_sub(candidate.estimated_bytes);
        Some(candidate)
    }

    /// Whether the search was cancelled, checked before every
    /// `cancel_check_interval`-th candidate. (Semantic work inside a file checks the token
    /// whatever the interval.)
    fn should_stop(&self) -> bool {
        self.next_candidate
            .is_multiple_of(self.cancel_check_interval)
            && self
                .cancellation
                .as_ref()
                .is_some_and(SearchCancellationToken::is_cancelled)
    }
}

impl Iterator for SearchRawIterator {
    type Item = Result<RawSearchItem>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(err) = self.pending_budget_error.take() {
            self.budget_exhausted = true;
            self.refresh_runtime_stats();
            return Some(Err(err));
        }
        loop {
            if self.budget_exhausted {
                return None;
            }
            if self.should_stop() {
                self.cancelled = true;
                self.refresh_runtime_stats();
                return None;
            }
            if self.remaining_hint() > 0
                && let Some(err) = budget_error(&self.clock)
            {
                // Terminal: the remaining candidates are not evaluated, and the error is
                // reported once rather than once per remaining file.
                self.budget_exhausted = true;
                self.refresh_runtime_stats();
                return Some(Err(err));
            }

            let candidate = match self.next_candidate() {
                Some(candidate) => candidate,
                None => {
                    self.refresh_runtime_stats();
                    return None;
                },
            };

            let mut context = FileContext::with_backend(
                candidate.identity.resolved_path.clone(),
                self.canonical_root.clone(),
                Arc::clone(&self.backend),
            );
            context.display_path = candidate.identity.display_path.clone();

            let prefilter_started = Instant::now();
            let prefilter = self.metadata_evaluator.evaluate(&mut context);
            self.stats.prefilter_millis = self
                .stats
                .prefilter_millis
                .saturating_add(saturating_millis(prefilter_started.elapsed()));
            let prefilter_result = match prefilter {
                Ok(result) => result,
                Err(err) => {
                    self.refresh_runtime_stats();
                    return Some(Err(per_file_error(
                        err,
                        &candidate.identity.resolved_path,
                        "during pre-filter on",
                    )));
                },
            };
            if !prefilter_result.is_match() {
                let diagnostics = context.take_diagnostics();
                if !diagnostics.is_empty() {
                    self.diagnostics.extend(diagnostics);
                    self.refresh_runtime_stats();
                }
                continue;
            }

            self.stats.prefiltered_files += 1;

            let evaluate_started = Instant::now();
            let evaluation = self.full_evaluator.evaluate(&mut context);
            self.stats.evaluate_millis = self
                .stats
                .evaluate_millis
                .saturating_add(saturating_millis(evaluate_started.elapsed()));
            self.stats.evaluated_files += 1;

            let path_diagnostics = context.take_diagnostics();
            let semantic_skip_reasons = context.take_semantic_skip_reasons();
            let snapshot = self
                .options
                .snapshot_drift_detection
                .then(|| {
                    context
                        .metadata()
                        .ok()
                        .map(FileSnapshot::from_backend_metadata)
                })
                .flatten();

            match evaluation {
                Ok(MatchResult::Boolean(false)) => {
                    self.diagnostics.extend(path_diagnostics);
                    self.record_unexamined_content(&context);
                    self.refresh_runtime_stats();
                },
                Ok(MatchResult::Boolean(true)) => {
                    if self.options.strict_path_resolution
                        && candidate.identity.resolution == PathResolution::Fallback
                    {
                        self.refresh_runtime_stats();
                        return Some(Err(strict_path_error(&candidate.identity.resolved_path)));
                    }
                    self.stats.matched_files += 1;
                    self.stats.whole_file_results += 1;
                    let diagnostics = attach_resolution_diagnostics(
                        candidate.identity.display_path.clone(),
                        candidate.identity.resolution,
                        path_diagnostics,
                    );
                    self.refresh_runtime_stats();
                    return Some(Ok(RawSearchItem {
                        backend: Arc::clone(&self.backend),
                        display_path: candidate.identity.display_path,
                        resolved_path: candidate.identity.resolved_path,
                        root_relative_path: candidate.identity.root_relative_path,
                        resolution: candidate.identity.resolution,
                        ranges: Vec::new(),
                        diagnostics,
                        semantic_skip_reasons,
                        snapshot,
                    }));
                },
                Ok(MatchResult::Hunks(hunks)) => {
                    if hunks.is_empty() {
                        // Extending with an empty Vec is a no-op, so no emptiness check is needed.
                        self.diagnostics.extend(path_diagnostics);
                        self.record_unexamined_content(&context);
                        self.refresh_runtime_stats();
                        continue;
                    }
                    if self.options.strict_path_resolution
                        && candidate.identity.resolution == PathResolution::Fallback
                    {
                        self.refresh_runtime_stats();
                        return Some(Err(strict_path_error(&candidate.identity.resolved_path)));
                    }
                    self.stats.matched_files += 1;
                    self.stats.ranged_results += 1;
                    self.stats.matched_ranges += hunks.len();
                    let diagnostics = attach_resolution_diagnostics(
                        candidate.identity.display_path.clone(),
                        candidate.identity.resolution,
                        path_diagnostics,
                    );
                    self.refresh_runtime_stats();
                    return Some(Ok(RawSearchItem {
                        backend: Arc::clone(&self.backend),
                        display_path: candidate.identity.display_path,
                        resolved_path: candidate.identity.resolved_path,
                        root_relative_path: candidate.identity.root_relative_path,
                        resolution: candidate.identity.resolution,
                        ranges: hunks,
                        diagnostics,
                        semantic_skip_reasons,
                        snapshot,
                    }));
                },
                Err(err) => {
                    self.refresh_runtime_stats();
                    return Some(Err(per_file_error(
                        err,
                        &candidate.identity.resolved_path,
                        "evaluating file",
                    )));
                },
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some(self.remaining_hint()))
    }
}

impl std::iter::FusedIterator for SearchRawIterator {}

/// Describes the files discovery may have missed (see
/// [`SearchRawIterator::discovery_gap_message`]); `default_depth` is whether the depth
/// cap was the default rather than one the caller set.
pub(crate) fn discovery_gap_message(stats: &SearchStats, default_depth: bool) -> Option<String> {
    let mut gaps = Vec::new();
    if stats.unreadable_entries > 0 {
        gaps.push(format!(
            "{} entr{} could not be read",
            stats.unreadable_entries,
            if stats.unreadable_entries == 1 {
                "y"
            } else {
                "ies"
            }
        ));
    }
    if default_depth && stats.max_depth_skipped > 0 {
        gaps.push(format!(
            "{} file(s) were below the default depth limit of {}",
            stats.max_depth_skipped,
            crate::limits::DEFAULT_MAX_DEPTH
        ));
    }
    (!gaps.is_empty()).then(|| format!("Discovery may have missed files: {}", gaps.join("; ")))
}

/// The execution budget: `options.execution_budget_ms` when positive, otherwise a
/// positive `RDUMP_MAX_SEARCH_MILLIS` from the environment, otherwise none.
///
/// # Errors
/// An `RDUMP_MAX_SEARCH_MILLIS` that is not a whole number of milliseconds (for example
/// `5s`) is an invalid request: ignoring it would silently run without a budget.
pub(crate) fn search_time_budget(options: &SearchOptions) -> Result<Option<Duration>> {
    if let Some(value) = options.execution_budget_ms.filter(|value| *value > 0) {
        return Ok(Some(Duration::from_millis(value)));
    }
    let Some(raw) = std::env::var_os("RDUMP_MAX_SEARCH_MILLIS") else {
        return Ok(None);
    };
    parse_budget_env(&raw.to_string_lossy())
}

/// Parses an `RDUMP_MAX_SEARCH_MILLIS` value; `0` or empty means no budget.
fn parse_budget_env(raw: &str) -> Result<Option<Duration>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let millis = trimmed.parse::<u64>().map_err(|err| {
        classify_as(
            ErrorCode::InvalidRequest,
            anyhow!(
                "RDUMP_MAX_SEARCH_MILLIS must be a whole number of milliseconds, got {trimmed:?}: {err}"
            ),
        )
    })?;
    Ok((millis > 0).then(|| Duration::from_millis(millis)))
}

fn budget_error(clock: &SearchClock) -> Option<anyhow::Error> {
    if !clock.exceeded() {
        return None;
    }
    let budget = clock.budget()?;
    Some(anyhow::Error::new(ClassifiedError::new(
        ErrorCode::SearchBudgetExceeded,
        format!(
            "search exceeded configured time budget of {}ms",
            budget.as_millis()
        ),
    )))
}

fn strict_path_error(path: &Path) -> anyhow::Error {
    anyhow::Error::new(ClassifiedError::new(
        ErrorCode::SearchExecution,
        format!("strict path resolution failed for {}", path.display()),
    ))
}

pub(crate) fn attach_resolution_diagnostics(
    display_path: PathBuf,
    resolution: PathResolution,
    mut diagnostics: Vec<SearchDiagnostic>,
) -> Vec<SearchDiagnostic> {
    if resolution == PathResolution::Fallback {
        diagnostics.push(SearchDiagnostic::path_resolution_fallback(
            display_path,
            "Fell back to a non-canonical display path because root-relative rewriting was not possible.",
        ));
    }
    diagnostics
}

/// Check every predicate in `node` before any file is evaluated: the key must be
/// registered and the value well-formed, including semantic values under `regex` and
/// `wildcard` [`SemanticMatchMode`](rdump_contracts::SemanticMatchMode)s.
pub(crate) fn validate_ast_predicates(
    node: &AstNode,
    registry: &PredicateRegistry,
    semantic_match_mode: rdump_contracts::SemanticMatchMode,
) -> Result<()> {
    match node {
        AstNode::Predicate(key, value) => {
            if !registry.contains_key(key) {
                if let PredicateKey::Other(name) = key {
                    return Err(anyhow!("unknown predicate: '{name}'"));
                }
                return Err(anyhow!("unknown predicate: '{}'", key.as_ref()));
            }
            predicates::validate_predicate_value(key, value)?;
            if is_semantic_key(key) {
                let _pattern =
                    predicates::code_aware::compile_semantic_pattern(value, semantic_match_mode)?;
            }
        },
        AstNode::LogicalOp(_, left, right) => {
            validate_ast_predicates(left, registry, semantic_match_mode)?;
            validate_ast_predicates(right, registry, semantic_match_mode)?;
        },
        AstNode::Not(child) => {
            validate_ast_predicates(child, registry, semantic_match_mode)?;
        },
    }
    Ok(())
}

/// Whether `key` is evaluated by tree-sitter captures (and so honors the semantic match mode).
fn is_semantic_key(key: &PredicateKey) -> bool {
    predicates::semantic_predicate_keys().contains(key)
        || predicates::react_predicate_keys().contains(key)
}

#[cfg(test)]
mod tests {
    use super::parse_budget_env;
    use std::time::Duration;

    /// Eighth-pass audit: `RDUMP_CANCEL_CHECK_INTERVAL` was read, validated and reported by
    /// `config doctor`, but the engine checked before every candidate whatever it said.
    #[test]
    fn cancellation_is_checked_every_configured_interval() {
        let dir = tempfile::tempdir().expect("tempdir");
        for index in 0..6 {
            std::fs::write(dir.path().join(format!("f{index}.txt")), "hello").expect("write");
        }
        let options = crate::SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        };
        for (interval, expected) in [(1, 1), (3, 3), (4, 4)] {
            let token = crate::SearchCancellationToken::new();
            let mut iter = super::SearchRawIterator::new(
                std::sync::Arc::new(crate::backend::RealFsSearchBackend),
                "contains:hello",
                &options,
                Some(token.clone()),
            )
            .expect("search");
            iter.cancel_check_interval = interval;
            let mut seen = 0;
            for item in iter.by_ref() {
                let _item = item.expect("result");
                seen += 1;
                token.cancel();
            }
            assert_eq!(seen, expected, "interval {interval}");
            assert!(iter.cancelled, "interval {interval} stops as cancelled");
        }
    }

    /// Fifth-pass audit: `RDUMP_MAX_SEARCH_MILLIS=5s` was silently ignored, so the search
    /// ran with no budget at all.
    #[test]
    fn invalid_budget_env_values_are_errors_that_name_the_variable() {
        for bad in ["5s", "-1", "1.5", "lots"] {
            let Err(err) = parse_budget_env(bad) else {
                panic!("{bad:?} must be rejected");
            };
            assert!(
                format!("{err}").contains("RDUMP_MAX_SEARCH_MILLIS"),
                "{err}"
            );
            assert_eq!(
                crate::request::explicit_error_code(&err),
                Some(rdump_contracts::ErrorCode::InvalidRequest)
            );
        }
        assert_eq!(
            parse_budget_env("250").ok().flatten(),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            parse_budget_env(" 250 ").ok().flatten(),
            Some(Duration::from_millis(250))
        );
        assert!(parse_budget_env("0").is_ok_and(|budget| budget.is_none()));
        assert!(parse_budget_env("").is_ok_and(|budget| budget.is_none()));
    }
}
