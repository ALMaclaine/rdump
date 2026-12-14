//! Prompt-ready packs as a library call.
//!
//! [`render_pack`](crate::pack::render_pack) runs a search and renders its results as one
//! pack document: the same summary, tree of matched files, documents, notes and
//! instructions that `rdump search --format pack` writes, with the same escaping (XML packs
//! are well-formed for any file text, file name, query or instructions; Markdown fences
//! outgrow any backtick run). The CLI's pack is built by the same code.
//!
//! A pack is bounded by the limits of its [`PackRequest`](crate::pack::PackRequest): at
//! most `max_documents` documents, `max_total_tokens` estimated tokens and
//! `max_total_bytes` bytes for the whole pack, and `max_body_bytes` per document body (a
//! longer body is cut at a line break and the document is marked `truncated`). The first
//! document is always kept. Results the limits cut are reported as
//! [`PackSummary::next_offset`](crate::pack::PackSummary::next_offset): a request with that
//! `offset` runs the search again and packs the files after it (each pack's tree covers
//! its own files).
//!
//! ```no_run
//! let request = rdump::pack::PackRequest {
//!     query: "ext:rs & func:main".to_string(),
//!     max_total_tokens: Some(8_000),
//!     ..Default::default()
//! };
//! let pack = rdump::pack::render_pack(&rdump::SearchRuntime::real_fs(), &request, None)?;
//! print!("{}", pack.text);
//! if let Some(offset) = pack.summary.next_offset {
//!     eprintln!("more files from offset {offset}");
//! }
//! # Ok::<(), anyhow::Error>(())
//! ```

use anyhow::Result;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::formatter::{self, OutlinedResult, PackOptions, PackPlan, PackStatus};
use crate::predicates::changed;
use crate::predicates::code_aware::CodeAwareSettings;
use crate::request::classify_as;
use crate::{
    PackContent, PackStyle, PackTree, SearchCancellationToken, SearchDiagnostic, SearchOptions,
    SearchReport, SearchRuntime,
};
use rdump_contracts::{ErrorCode, SearchStatus};

/// One pack to build: the search, the layout, and the limits.
#[derive(Debug, Clone, Default)]
pub struct PackRequest {
    /// RQL query (may be empty when `options.presets` supplies it).
    pub query: String,
    /// Search options: root, presets, budgets and semantic settings.
    pub options: SearchOptions,
    /// XML (default) or Markdown.
    pub style: PackStyle,
    /// What each document holds: full text (default), snippets or outline.
    pub content: PackContent,
    /// Tree of the matched files (default) or none.
    pub tree: PackTree,
    /// With outline content, list every definition rather than those containing a match.
    pub outline_all: bool,
    /// Number the lines of full and snippet bodies.
    pub line_numbers: bool,
    /// Context lines around each match in snippet bodies.
    pub context_lines: usize,
    /// Text appended as the pack's instructions.
    pub instructions: Option<String>,
    /// Attach each changed file's `git diff` (see `--pack-diff`).
    pub diff: bool,
    /// Diff base: `worktree`, `staged` or a revision. Defaults to the query's only
    /// `changed:` value, else `worktree`. Requires `diff`.
    pub diff_base: Option<String>,
    /// Remove comments from full content (see `--remove-comments`).
    pub remove_comments: bool,
    /// Remove empty lines from full content; not with `line_numbers`.
    pub remove_empty_lines: bool,
    /// Results to skip before the first document (a previous pack's `next_offset`).
    pub offset: usize,
    /// Most documents in the pack (`None`: no limit).
    pub max_documents: Option<usize>,
    /// Longest document body in bytes (`None`: no limit).
    pub max_body_bytes: Option<usize>,
    /// Largest pack in bytes (`None`: no limit).
    pub max_total_bytes: Option<usize>,
    /// Largest pack in estimated tokens (`None`: no limit).
    pub max_total_tokens: Option<usize>,
    /// Estimator for every token count and for `max_total_tokens`; `None` is
    /// `bytes_div_4`. An estimator this build does not include is `invalid_request`.
    pub token_estimator: Option<rdump_contracts::TokenEstimatorKind>,
}

/// A rendered pack.
#[derive(Debug, Clone)]
pub struct PackOutput {
    /// The pack document.
    pub text: String,
    /// What the pack holds and how complete it is.
    pub summary: PackSummary,
    /// Diagnostics of the packed results (skipped files, comment removal, ...).
    pub diagnostics: Vec<SearchDiagnostic>,
}

/// What a pack holds and how complete it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackSummary {
    /// Documents in this pack.
    pub files: usize,
    /// Results after this pack's documents that it does not hold.
    pub files_omitted: usize,
    /// Results the search found, before `offset`.
    pub total_files: usize,
    /// Results skipped before this pack's first document.
    pub offset: usize,
    /// The `offset` of the next pack, when results remain.
    pub next_offset: Option<usize>,
    /// Bytes of the documents' text (bodies and diffs).
    pub bytes: usize,
    /// Bytes of the whole pack.
    pub pack_bytes: usize,
    /// Estimated tokens of the whole pack.
    pub estimated_tokens: usize,
    /// How tokens were counted: the estimator's wire name (`bytes_div_4` by default).
    pub token_estimator: String,
    /// The pack's status, as its summary states it.
    pub status: SearchStatus,
    /// Why results are missing, when they are (`max_results`, `max_total_bytes`,
    /// `token_budget`).
    pub truncation_reason: Option<String>,
    /// The diff base, when diffs were attached.
    pub diff_base: Option<String>,
    /// Files whose comments `remove_comments` had to keep.
    pub comments_kept: usize,
}

/// Searches with `runtime` and renders the results as a pack.
///
/// `cancellation` stops the search, git, comment removal and outlining at their next
/// check; a cancelled pack is an error rather than a partial pack.
///
/// # Errors
/// - `invalid_request`: options that contradict each other (`diff_base` without `diff`,
///   comment or empty-line removal without full content, empty-line removal with line
///   numbers), or a `token_estimator` this build does not include
/// - `query_validation`: an invalid query or diff base, or a diff outside a git work tree
/// - the search's errors ([`SearchRuntime::search_with_stats`]), including an exhausted
///   execution budget
/// - `search_cancelled`: `cancellation` fired
pub fn render_pack(
    runtime: &SearchRuntime,
    request: &PackRequest,
    cancellation: Option<SearchCancellationToken>,
) -> Result<PackOutput> {
    validate(request)?;
    let tokens = crate::tokens::TokenCounter::for_request(request.token_estimator)?;
    let options = &request.options;
    let started = Instant::now();
    let budget = crate::engine::search_time_budget(options)?;
    let deadline = budget.and_then(|budget| started.checked_add(budget));
    // git runs before searching, so a bad base or a missing repository fails fast.
    let diffs = if request.diff {
        let effective = crate::planner::resolve_effective_query(&request.query, options)?;
        let ast = crate::parser::parse_query(&effective)?;
        let base = changed::pack_diff_base(&ast, request.diff_base.as_deref())?;
        Some(changed::collect_pack_diffs(
            &options.root,
            &base,
            &changed::GitInterrupt {
                deadline,
                budget,
                cancellation: cancellation.clone(),
            },
        )?)
    } else {
        None
    };
    let mut report = crate::backend::collect_search_report(
        runtime,
        &request.query,
        options,
        options.error_mode,
        cancellation.clone(),
    )?;
    check_cancelled(cancellation.as_ref())?;
    let total_files = report.results.len();
    let offset = request.offset.min(total_files);
    drop(report.results.drain(..offset));

    // Comment removal and outlines share the time left in the execution budget.
    let remaining = budget.map(|budget| budget.saturating_sub(started.elapsed()));
    let code_aware = code_aware_settings(options, remaining, cancellation.as_ref());
    let comments_kept = shape_report(
        &mut report,
        request.remove_comments,
        request.remove_empty_lines,
        Arc::clone(runtime.backend()),
        &code_aware,
    )?
    .values()
    .sum();
    check_cancelled(cancellation.as_ref())?;
    let outlines = match request.content {
        PackContent::Outline => {
            let mut settings =
                crate::predicates::code_aware::outline::OutlineSettings::from_options(
                    options,
                    request.outline_all,
                );
            settings.code_aware = code_aware.clone();
            Some(formatter::outline_report(&report, &settings)?)
        },
        PackContent::Full | PackContent::Snippets => None,
    };
    check_cancelled(cancellation.as_ref())?;

    let pack_options = PackOptions {
        style: request.style,
        content: request.content,
        tree: request.tree,
        with_line_numbers: request.line_numbers,
        context_lines: request.context_lines,
        query: Some(&request.query),
        root: Some(options.root.as_path()),
        instructions: request.instructions.as_deref(),
        diffs: diffs.as_ref(),
        max_body_bytes: request.max_body_bytes,
        tokens,
    };
    let depth_is_default = options.max_depth.is_none();
    let assembled = assemble(
        report,
        outlines,
        pack_options,
        PackLimits {
            token_budget: request.max_total_tokens,
            byte_budget: request.max_total_bytes,
            max_documents: request.max_documents,
        },
        &|packed| (report_status(packed, depth_is_default), None),
    )?;
    let kept = assembled.kept;
    let remaining_after = assembled.total - kept;
    let text = String::from_utf8(assembled.bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    Ok(PackOutput {
        text,
        summary: PackSummary {
            files: kept,
            files_omitted: remaining_after,
            total_files,
            offset,
            next_offset: (remaining_after > 0).then_some(offset + kept),
            bytes: assembled.written.text_bytes,
            pack_bytes: assembled.written.pack_bytes,
            estimated_tokens: assembled.written.tokens,
            token_estimator: tokens.name().to_string(),
            status: assembled.status,
            truncation_reason: assembled.truncation_reason,
            diff_base: diffs.map(|diffs| diffs.base),
            comments_kept,
        },
        diagnostics: assembled.report.diagnostics,
    })
}

/// Rejects options that contradict each other, as the CLI rejects the matching flags.
fn validate(request: &PackRequest) -> Result<()> {
    let invalid = |message: &str| {
        Err(classify_as(
            ErrorCode::InvalidRequest,
            anyhow::anyhow!(message.to_string()),
        ))
    };
    if request.diff_base.is_some() && !request.diff {
        return invalid("diff_base requires diff");
    }
    if (request.remove_comments || request.remove_empty_lines)
        && request.content != PackContent::Full
    {
        return invalid("remove_comments and remove_empty_lines apply to full content only");
    }
    if request.remove_empty_lines && request.line_numbers {
        return invalid(
            "remove_empty_lines cannot be combined with line_numbers: the numbers would not be the file's",
        );
    }
    Ok(())
}

/// A `search_cancelled` error when `cancellation` fired.
fn check_cancelled(cancellation: Option<&SearchCancellationToken>) -> Result<()> {
    if cancellation.is_some_and(SearchCancellationToken::is_cancelled) {
        return Err(anyhow::Error::new(crate::request::ClassifiedError::new(
            ErrorCode::SearchCancelled,
            "pack was cancelled",
        )));
    }
    Ok(())
}

/// Code-aware settings for comment removal and outlines: `options`'s semantic choices,
/// a clock for the `remaining` execution budget, and `cancellation`.
fn code_aware_settings(
    options: &SearchOptions,
    remaining: Option<Duration>,
    cancellation: Option<&SearchCancellationToken>,
) -> CodeAwareSettings {
    let mut settings = CodeAwareSettings::from_options(options);
    if remaining.is_some() {
        settings.search_clock = Some(Arc::new(crate::engine::SearchClock::started(remaining)));
    }
    settings.cancellation = cancellation.cloned();
    settings
}

/// The status of `report`: partial when files were skipped after errors or the walk or
/// semantic evaluation left gaps (default-depth skips only when `depth_is_default`).
pub(crate) fn report_status(report: &SearchReport, depth_is_default: bool) -> SearchStatus {
    let errors = report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.level == crate::content::DiagnosticLevel::Error);
    let gaps = report.stats.semantic_budget_exhaustions > 0
        || report.stats.unreadable_entries > 0
        || (depth_is_default && report.stats.max_depth_skipped > 0);
    let status = report.status();
    if errors || (gaps && status == SearchStatus::FullSuccess) {
        SearchStatus::PartialSuccess
    } else {
        status
    }
}

/// A report's status and truncation reason before any cut.
pub(crate) type StatusOf<'a> = dyn Fn(&SearchReport) -> (SearchStatus, Option<String>) + 'a;

/// Limits a pack is cut to.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PackLimits {
    /// Estimated tokens of the whole pack.
    pub(crate) token_budget: Option<usize>,
    /// Bytes of the whole pack.
    pub(crate) byte_budget: Option<usize>,
    /// Documents in the pack.
    pub(crate) max_documents: Option<usize>,
}

/// A pack cut to its limits and rendered.
#[derive(Debug)]
pub(crate) struct Assembled {
    /// The report holding the kept results, with their outlines' diagnostics.
    pub(crate) report: SearchReport,
    /// Results before the cut.
    pub(crate) total: usize,
    /// Results kept.
    pub(crate) kept: usize,
    /// The status the summary states.
    pub(crate) status: SearchStatus,
    /// The truncation reason the summary states.
    pub(crate) truncation_reason: Option<String>,
    /// What was written.
    pub(crate) written: formatter::PackWritten,
    /// The pack.
    pub(crate) bytes: Vec<u8>,
}

/// Cuts `report` (and its `outlines`, one per result) to `limits`, then renders the kept
/// results as a pack. `status_of` gives a report's status and truncation reason before
/// any cut; a cut sets the reason of the limit that cut and turns a full success into a
/// truncated one.
///
/// # Errors
/// Returns rendering failures.
pub(crate) fn assemble(
    mut report: SearchReport,
    outlines: Option<Vec<OutlinedResult>>,
    options: PackOptions<'_>,
    limits: PackLimits,
    status_of: &StatusOf<'_>,
) -> Result<Assembled> {
    let total = report.results.len();
    let notes = formatter::pack_notes(&report, options.content);
    // Every document is rendered once to find how many fit the limits, then the kept
    // documents are rendered again over the cut report, whose status the summary shows.
    let kept = if limits.token_budget.is_some()
        || limits.byte_budget.is_some()
        || limits.max_documents.is_some()
    {
        let plan = PackPlan::new(&report, outlines.as_deref(), options, notes.clone())?;
        let (status, truncation_reason) = status_of(&report);
        plan.kept_within_limits(
            limits.token_budget,
            limits.byte_budget,
            limits.max_documents,
            &pack_status(status, truncation_reason, 0),
        )?
    } else {
        formatter::KeptDocuments {
            kept: total,
            reason: None,
        }
    };
    report.results.truncate(kept.kept);
    let outlines = outlines.map(|mut outlines| {
        outlines.truncate(kept.kept);
        outlines
    });
    if let Some(outlines) = outlines.as_deref() {
        fold_outline_outcomes(&mut report, outlines);
    }
    let (mut status, mut truncation_reason) = status_of(&report);
    if kept.kept < total {
        if let Some(reason) = kept.reason {
            truncation_reason = Some(reason.to_string());
        }
        if matches!(
            status,
            SearchStatus::FullSuccess | SearchStatus::PolicySuppressed
        ) {
            status = SearchStatus::TruncatedSuccess;
        }
    }
    let plan = PackPlan::new(&report, outlines.as_deref(), options, notes)?;
    let mut bytes = Vec::new();
    let written = plan.write_measured(
        &mut bytes,
        kept.kept,
        &pack_status(status, truncation_reason.clone(), total - kept.kept),
    )?;
    Ok(Assembled {
        report,
        total,
        kept: kept.kept,
        status,
        truncation_reason,
        written,
        bytes,
    })
}

/// The status a pack's summary shows.
fn pack_status(
    status: SearchStatus,
    truncation_reason: Option<String>,
    files_omitted: usize,
) -> PackStatus {
    PackStatus {
        status: formatter::status_label(status),
        truncation_reason,
        files_omitted,
    }
}

/// Adds the outlines' diagnostics to `report`, and counts each outline stopped by its
/// semantic budget as a semantic-budget exhaustion.
pub(crate) fn fold_outline_outcomes(report: &mut SearchReport, outlines: &[OutlinedResult]) {
    for outlined in outlines {
        report
            .diagnostics
            .extend(outlined.outline.diagnostics.iter().cloned());
        if outlined
            .outline
            .skip_reasons
            .contains(&crate::SemanticSkipReason::BudgetExhausted)
        {
            report.stats.semantic_budget_exhaustions += 1;
        }
    }
}

/// Applies comment removal and then empty-line removal to every loaded result. Each file
/// whose comments were looked at gets a
/// [`DiagnosticKind::CommentRemoval`](crate::content::DiagnosticKind::CommentRemoval)
/// diagnostic (info when removed, warn when kept). Returns how many files kept their
/// comments, by reason.
///
/// # Errors
/// Returns a strict semantic mode's parse rejection, as a semantic predicate would.
pub(crate) fn shape_report(
    report: &mut SearchReport,
    remove_comments: bool,
    remove_empty_lines: bool,
    backend: Arc<dyn crate::backend::SearchBackend>,
    code_aware: &CodeAwareSettings,
) -> Result<BTreeMap<&'static str, usize>> {
    use crate::content::{CommentRemoval, DiagnosticKind, DiagnosticLevel};
    let mut kept: BTreeMap<&'static str, usize> = BTreeMap::new();
    if !remove_comments && !remove_empty_lines {
        return Ok(kept);
    }
    for result in report
        .results
        .iter_mut()
        .filter(|result| result.content_available())
    {
        if remove_comments {
            let stripped = crate::predicates::code_aware::comments::strip_result(
                result,
                Arc::clone(&backend),
                code_aware,
            )?;
            result.diagnostics.extend(stripped.diagnostics);
            let (level, message) = match stripped.removal {
                CommentRemoval::Removed { comments } => (
                    DiagnosticLevel::Info,
                    format!("removed {comments} comment(s)"),
                ),
                other @ (CommentRemoval::UnsupportedLanguage
                | CommentRemoval::BudgetExhausted
                | CommentRemoval::NotParsed
                | CommentRemoval::ContentUnavailable) => {
                    *kept.entry(other.as_str()).or_insert(0) += 1;
                    (
                        DiagnosticLevel::Warn,
                        format!("comments kept: {}", other.as_str()),
                    )
                },
            };
            result.diagnostics.push(SearchDiagnostic::new(
                level,
                DiagnosticKind::CommentRemoval,
                message,
                Some(result.path.clone()),
            ));
            result.content = stripped.text;
        }
        if remove_empty_lines {
            result.content = crate::content::remove_empty_lines(&result.content);
        }
    }
    Ok(kept)
}
