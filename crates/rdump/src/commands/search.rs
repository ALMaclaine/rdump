use crate::{ColorChoice, SearchArgs, SearchOptions, SearchReport, SearchRuntime, SearchStats};
use anyhow::{Context, Result};
use rdump_contracts::{
    ErrorCode, ErrorMode, LimitValue, Limits, OutputMode, SearchRequest, SearchStatus,
};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufWriter, IsTerminal, Write};
use std::path::{Path, PathBuf};
use tree_sitter::Range;

use crate::atomic_write::ObservedWriter;

use crate::formatter::{self, report_stderr_note};

/// A legacy `(display path, matched ranges)` pair returned by [`perform_search`].
type LegacyMatch = (PathBuf, Vec<Range>);

/// `truncation_reason` of a search stopped by its execution budget.
const EXECUTION_BUDGET_REASON: &str = "execution_budget";

/// [`IncompleteSearch::truncation_reason`] when files' semantic evaluation ran out of its
/// semantic budget, so their code-aware matches are missing.
const SEMANTIC_BUDGET_REASON: &str = "semantic_budget";

use crate::request::TOKEN_BUDGET_REASON;

/// Returned by [`run_search`] after complete output was rendered for a search that a budget
/// cut short; `main` maps it to exit status 3 (Rust-OE CLI-2).
///
/// The stderr summary has already been written when this is returned, so `main` does not
/// print it again.
#[derive(Debug)]
pub struct IncompleteSearch {
    /// Why the results are incomplete: `execution_budget` (the search stopped),
    /// `semantic_budget` (some files' semantic matches were not all evaluated), or
    /// `token_budget` (`--token-budget` cut the output and `--fail-over-budget` was given).
    pub truncation_reason: String,
}

impl std::fmt::Display for IncompleteSearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "search results are incomplete ({})",
            self.truncation_reason
        )
    }
}

impl std::error::Error for IncompleteSearch {}

/// How complete a rendered search was, summarized on stderr when not a full success.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Completeness {
    status: SearchStatus,
    errors: usize,
    truncation_reason: Option<String>,
    /// Files whose semantic evaluation ran out of the semantic budget (matches missing).
    semantic_exhausted: usize,
    /// Directory entries the walk could not read (their files were not searched).
    unreadable_entries: usize,
    /// Entries beyond the default depth limit (not searched). Counted only when the caller
    /// did not choose `--max-depth`, where the cut-off is the request rather than a gap.
    depth_skipped: usize,
    /// Estimated tokens of the output, when `--token-budget` was given.
    estimated_tokens: Option<usize>,
}

/// Discovery and semantic counters shared by the response and report shapes.
#[derive(Debug, Clone, Copy, Default)]
struct Gaps {
    semantic_exhausted: usize,
    unreadable_entries: usize,
    depth_skipped: usize,
}

impl Gaps {
    const fn any(self) -> bool {
        self.semantic_exhausted > 0 || self.unreadable_entries > 0 || self.depth_skipped > 0
    }
}

impl Completeness {
    const fn full() -> Self {
        Self {
            status: SearchStatus::FullSuccess,
            errors: 0,
            truncation_reason: None,
            semantic_exhausted: 0,
            unreadable_entries: 0,
            depth_skipped: 0,
            estimated_tokens: None,
        }
    }

    /// Records that `--token-budget` cut the output after `kept_tokens` estimated tokens.
    fn cut_by_token_budget(mut self, kept_tokens: usize) -> Self {
        self.truncation_reason = Some(TOKEN_BUDGET_REASON.to_string());
        self.estimated_tokens = Some(kept_tokens);
        if matches!(
            self.status,
            SearchStatus::FullSuccess | SearchStatus::PolicySuppressed
        ) {
            self.status = SearchStatus::TruncatedSuccess;
        }
        self
    }

    /// Whether `--fail-over-budget` applies: the token budget cut the results.
    fn cut_by_tokens(&self) -> bool {
        self.truncation_reason.as_deref() == Some(TOKEN_BUDGET_REASON)
    }

    fn with_gaps(mut self, gaps: Gaps) -> Self {
        // A walk with gaps or semantically incomplete files is not a full success, even if
        // the library reports one.
        if gaps.any() && self.status == SearchStatus::FullSuccess {
            self.status = SearchStatus::PartialSuccess;
        }
        self.semantic_exhausted = gaps.semantic_exhausted;
        self.unreadable_entries = gaps.unreadable_entries;
        self.depth_skipped = gaps.depth_skipped;
        self
    }

    fn from_response(response: &rdump_contracts::SearchResponse, depth_is_default: bool) -> Self {
        let stats = &response.stats;
        Self {
            status: response.status,
            errors: response.errors.len(),
            truncation_reason: response.truncation_reason.clone(),
            ..Self::full()
        }
        .with_gaps(Gaps {
            semantic_exhausted: stats.semantic_budget_exhaustions,
            unreadable_entries: stats.unreadable_entries,
            depth_skipped: if depth_is_default {
                stats.max_depth_skipped
            } else {
                0
            },
        })
    }

    /// Per-file errors skipped under `skip_errors` appear as error-level diagnostics.
    fn from_report(report: &SearchReport, depth_is_default: bool) -> Self {
        let errors = report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.level == crate::content::DiagnosticLevel::Error)
            .count();
        let status = if errors > 0 {
            SearchStatus::PartialSuccess
        } else {
            report.status()
        };
        Self {
            status,
            errors,
            ..Self::full()
        }
        .with_gaps(Gaps {
            semantic_exhausted: report.stats.semantic_budget_exhaustions,
            unreadable_entries: report.stats.unreadable_entries,
            depth_skipped: if depth_is_default {
                report.stats.max_depth_skipped
            } else {
                0
            },
        })
    }

    /// Why a budget made the results incomplete, for exit status 3: the execution budget
    /// stopped the search, or the semantic budget left files' code-aware matches missing.
    fn budget_reason(&self) -> Option<&'static str> {
        if self.truncation_reason.as_deref() == Some(EXECUTION_BUDGET_REASON) {
            Some(EXECUTION_BUDGET_REASON)
        } else if self.semantic_exhausted > 0 {
            Some(SEMANTIC_BUDGET_REASON)
        } else {
            None
        }
    }

    /// Whether results are missing, rather than present with content withheld by policy.
    fn missing_results(&self) -> bool {
        self.errors > 0
            || self.truncation_reason.is_some()
            || self.semantic_exhausted > 0
            || self.unreadable_entries > 0
            || self.depth_skipped > 0
    }

    /// The one-line stderr summary, or `None` for a full success.
    fn summary(&self, output: Option<&Path>) -> Option<String> {
        if self.status == SearchStatus::FullSuccess {
            return None;
        }
        let status = serde_json::to_value(self.status)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_else(|| format!("{:?}", self.status));
        let mut line = if self.missing_results() {
            format!("rdump: warning: results are incomplete (status {status}")
        } else {
            format!("rdump: note: search status {status}")
        };
        // Writing to a String cannot fail.
        if self.errors > 0 {
            let plural = if self.errors == 1 { "" } else { "s" };
            let _infallible = write!(line, "; {} error{plural}", self.errors);
        }
        if let Some(reason) = &self.truncation_reason {
            let _infallible = write!(line, "; truncated by {reason}");
            if let (true, Some(tokens)) = (self.cut_by_tokens(), self.estimated_tokens) {
                let _tokens_written = write!(line, " after ~{tokens} estimated tokens");
            }
        }
        if self.semantic_exhausted > 0 {
            let _infallible = write!(
                line,
                "; semantic budget exhausted in {} file{}",
                self.semantic_exhausted,
                if self.semantic_exhausted == 1 {
                    ""
                } else {
                    "s"
                }
            );
        }
        if self.unreadable_entries > 0 {
            let _infallible = write!(
                line,
                "; {} unreadable entr{} not searched",
                self.unreadable_entries,
                if self.unreadable_entries == 1 {
                    "y"
                } else {
                    "ies"
                }
            );
        }
        if self.depth_skipped > 0 {
            let _infallible = write!(
                line,
                "; {} entr{} deeper than {} levels not searched",
                self.depth_skipped,
                if self.depth_skipped == 1 { "y" } else { "ies" },
                crate::limits::DEFAULT_MAX_DEPTH
            );
        }
        if self.missing_results() {
            line.push(')');
            if let Some(path) = output {
                let _infallible = write!(
                    line,
                    "; {} holds the incomplete results",
                    formatter::escape_human_text(&path.display().to_string())
                );
            }
            line.push_str("; set RDUMP_LOG_DIAGNOSTICS=1 or use --format json for details");
        }
        Some(line)
    }
}

/// The main entry point for the `search` command.
///
/// Output goes to stdout, or to `--output PATH`. A regular-file destination is
/// published atomically by name: results are written to a new, uniquely named
/// `PATH.<unique>.partial` file, flushed, and renamed over `PATH` only after rendering
/// succeeds, so a failed run leaves the incomplete `.partial` file and preserves any
/// previous complete `PATH`
/// (Rust-OE CLI-4). Non-regular destinations (FIFOs, devices) are written directly.
///
/// Incomplete results are never silent (Rust-OE CLI-2, CLI-4). Unless the format is
/// JSON (whose payload carries `status`, `errors`, `truncation_reason`, and the stats), a
/// search that is not a full success writes one summary line to stderr after its output,
/// naming the error count, the truncation reason, files whose semantic budget ran out,
/// unreadable directory entries, entries beyond the default depth limit, and an incomplete
/// `--output` file. Results skipped after per-file errors under `skip_errors`, or missing
/// because of discovery gaps, still exit 0; a search cut short by its execution budget, or
/// whose semantic budget left files' matches missing, returns [`IncompleteSearch`] (exit
/// status 3) in every format.
///
/// `--token-budget N` stops the output once about `N` estimated tokens
/// ([`crate::tokens::estimate_tokens`]) are written, always keeping the first file. Text
/// formats count the rendered output, file by file; `--format json` budgets the results'
/// `tokens_estimate`, as the library and MCP do. A cut is reported on stderr like any
/// truncation and exits 0, or 3 with `--fail-over-budget`.
///
/// # Errors
/// Returns an error for an invalid query or request, a search failure, a failed
/// write, flush, or rename of the output (Rust-OE CLI-1), or [`IncompleteSearch`].
pub fn run_search(mut args: SearchArgs) -> Result<()> {
    validate_env()?;
    if args.no_headers && args.find {
        report_stderr_note(format_args!(
            "Warning: --no-headers has no effect with --find."
        ));
    }
    if args.no_headers {
        args.format = crate::Format::Cat;
    }
    if args.find && !matches!(args.format, crate::Format::Json) {
        args.format = crate::Format::Find;
    }
    if matches!(args.format, crate::Format::Paths | crate::Format::Find) && args.no_headers {
        report_stderr_note(format_args!(
            "Warning: --no-headers only affects content-oriented formats and is ignored here."
        ));
    }
    validate_pack_flags(&args)?;
    validate_content_shaping_flags(&args)?;

    let use_color = if args.output.is_some() {
        args.color == ColorChoice::Always
    } else {
        match args.color {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => io::stdout().is_terminal(),
        }
    };

    // Content is neutralized only for a human reading a terminal: `cat`, JSON, and files
    // written with `--output` keep the exact bytes.
    let neutralize = args.output.is_none()
        && !matches!(args.format, crate::Format::Cat | crate::Format::Json)
        && io::stdout().is_terminal();
    let render = RenderSettings {
        use_color,
        neutralize_controls: neutralize,
    };

    let completeness = match args.output.clone() {
        Some(output_path) => {
            let mut completeness = Completeness::full();
            write_to_file(&output_path, |writer| {
                completeness = render_search(&args, render, writer)?;
                Ok(())
            })?;
            completeness
        },
        None => {
            let mut stdout = ObservedWriter::new(io::stdout());
            let rendered = render_search(&args, render, &mut stdout);
            if stdout.write_failed() {
                return rendered
                    .map(|_| ())
                    .context("failed to write results to stdout");
            }
            let completeness = rendered?;
            stdout.flush().context("failed to flush stdout")?;
            completeness
        },
    };

    if !matches!(args.format, crate::Format::Json)
        && let Some(summary) = completeness.summary(args.output.as_deref())
    {
        report_stderr_note(format_args!("{summary}"));
    }
    if let Some(reason) = completeness.budget_reason() {
        return Err(IncompleteSearch {
            truncation_reason: reason.to_string(),
        }
        .into());
    }
    if args.fail_over_budget && completeness.cut_by_tokens() {
        return Err(IncompleteSearch {
            truncation_reason: TOKEN_BUDGET_REASON.to_string(),
        }
        .into());
    }
    Ok(())
}

/// Numeric `RDUMP_*` variables the CLI honors. An unparseable value is an invalid request
/// (exit 2) naming the variable, instead of silently meaning "unset" (for example
/// `RDUMP_MAX_SEARCH_MILLIS=5s` used to run with no budget at all).
const NUMERIC_ENV_VARS: [&str; 1] = ["RDUMP_MAX_SEARCH_MILLIS"];

/// Boolean `RDUMP_*` variables: `1`/`true`/`0`/`false` (case-insensitive) or empty.
const BOOLEAN_ENV_VARS: [&str; 1] = ["RDUMP_LOG_DIAGNOSTICS"];

/// Rejects malformed values of the `RDUMP_*` variables the CLI reads.
///
/// # Errors
/// An [`ErrorCode::InvalidRequest`] error naming the variable and its value.
fn validate_env() -> Result<()> {
    validate_env_values(|name| std::env::var_os(name))
}

fn validate_env_values(lookup: impl Fn(&str) -> Option<std::ffi::OsString>) -> Result<()> {
    let invalid = |name: &str, value: &std::ffi::OsStr, expected: &str| {
        crate::request::classify_as(
            ErrorCode::InvalidRequest,
            anyhow::anyhow!(
                "invalid {name}={}: expected {expected}",
                formatter::escape_human_text(&value.to_string_lossy())
            ),
        )
    };
    for name in NUMERIC_ENV_VARS {
        if let Some(value) = lookup(name)
            // Empty means unset, as the search engine reads it (`export RDUMP_MAX_SEARCH_MILLIS=`).
            && value.to_str().is_none_or(|text| {
                let text = text.trim();
                !text.is_empty() && text.parse::<u64>().is_err()
            })
        {
            return Err(invalid(name, &value, "a whole number of milliseconds"));
        }
    }
    for name in BOOLEAN_ENV_VARS {
        if let Some(value) = lookup(name)
            && !value.to_str().is_some_and(|text| {
                text.is_empty()
                    || ["1", "0", "true", "false"]
                        .iter()
                        .any(|ok| text.eq_ignore_ascii_case(ok))
            })
        {
            return Err(invalid(name, &value, "1, true, 0, or false"));
        }
    }
    Ok(())
}

/// Output decoration chosen once per run.
#[derive(Debug, Clone, Copy)]
struct RenderSettings {
    use_color: bool,
    /// Replace terminal control characters in rendered content (stdout is a terminal).
    neutralize_controls: bool,
}

/// Rejects a `--language-override` that names no known language profile, instead of
/// silently matching nothing.
fn validate_language_override(args: &SearchArgs) -> Result<()> {
    let Some(language) = args.language_override.as_deref() else {
        return Ok(());
    };
    if crate::predicates::code_aware::profiles::find_canonical_language_profile(language).is_some()
    {
        return Ok(());
    }
    Err(crate::request::classify_as(
        ErrorCode::InvalidRequest,
        anyhow::anyhow!(
            "unknown --language-override '{}'; run `rdump lang list` for supported languages",
            formatter::escape_human_text(language)
        ),
    ))
}

/// Runs the search described by `args` and renders it to `writer`.
fn render_search(
    args: &SearchArgs,
    settings: RenderSettings,
    mut writer: &mut dyn Write,
) -> Result<Completeness> {
    validate_language_override(args)?;
    let use_color = settings.use_color;
    let request = search_request_from_args(args);
    let options = crate::request::search_options_from_request(&request);
    let query = args.query.as_deref().unwrap_or("");
    let depth_is_default = args.max_depth.is_none();

    if matches!(args.format, crate::Format::Json) {
        let mut json_request = request;
        json_request.output = Some(if args.find {
            OutputMode::Paths
        } else {
            OutputMode::Full
        });
        let response = crate::request::execute_search_request(&json_request)?;
        serde_json::to_writer_pretty(&mut writer, &response)?;
        writer.write_all(b"\n")?;
        let mut completeness = Completeness::from_response(&response, depth_is_default);
        if args.token_budget.is_some() {
            completeness.estimated_tokens = Some(response.estimated_tokens);
        }
        return Ok(completeness);
    }

    let completeness = match args.format {
        crate::Format::Paths | crate::Format::Find => {
            let response = crate::request::execute_search_request(&request)?;
            let cut = match args.token_budget {
                Some(budget) => Some(token_budget_prefix(
                    &response.results,
                    budget,
                    |item, scratch| {
                        formatter::print_contract_path_items(
                            scratch,
                            std::slice::from_ref(item),
                            &args.format,
                            args.time_format,
                        )
                    },
                )?),
                None => None,
            };
            let kept = cut.map_or(response.results.len(), |cut| cut.kept);
            formatter::print_contract_path_items(
                &mut writer,
                response.results.get(..kept).unwrap_or_default(),
                &args.format,
                args.time_format,
            )?;
            maybe_log_contract_diagnostics(&response.diagnostics);
            maybe_log_contract_errors(&response.errors);
            apply_token_cut(
                Completeness::from_response(&response, depth_is_default),
                cut,
                response.results.len(),
            )
        },
        crate::Format::Summary => {
            let report = apply_cli_output_preferences(
                crate::search_with_stats(query, options)?,
                args,
                settings,
            );
            let (report, cut, total) = apply_report_token_budget(report, args)?;
            for result in &report.results {
                let single = SearchReport {
                    results: vec![result.clone()],
                    stats: SearchStats::default(),
                    diagnostics: Vec::new(),
                };
                formatter::print_report_output(
                    &mut writer,
                    &single,
                    &args.format,
                    args.line_numbers,
                    args.no_headers,
                    use_color,
                    args.context.unwrap_or(0),
                    args.show_suppressed_placeholders,
                    args.time_format,
                )?;
            }
            maybe_log_diagnostics(&report.diagnostics);
            apply_token_cut(
                Completeness::from_report(&report, depth_is_default),
                cut,
                total,
            )
        },
        crate::Format::Outline => {
            let report = apply_cli_output_preferences(
                crate::search_with_stats(query, options.clone())?,
                args,
                settings,
            );
            let outline_settings =
                crate::predicates::code_aware::outline::OutlineSettings::from_options(
                    &options,
                    args.outline_all,
                );
            let outlines = formatter::outline_report(&report, &outline_settings)?;
            let total = report.results.len();
            let cut = match args.token_budget {
                Some(budget) => Some(token_budget_prefix(
                    &outlines,
                    budget,
                    |outlined, scratch| {
                        formatter::print_outline_results(
                            scratch,
                            std::slice::from_ref(outlined),
                            args.no_headers,
                        )
                    },
                )?),
                None => None,
            };
            let kept = cut.map_or(total, |cut| cut.kept);
            let mut report = report;
            report.results.truncate(kept);
            let outlines = outlines.get(..kept).unwrap_or_default();
            fold_outline_outcomes(&mut report, outlines);
            formatter::print_outline_report(&mut writer, &report, outlines, args.no_headers)?;
            maybe_log_diagnostics(&report.diagnostics);
            apply_token_cut(
                Completeness::from_report(&report, depth_is_default),
                cut,
                total,
            )
        },
        crate::Format::Pack => render_pack(args, &options, settings, writer)?,
        crate::Format::Json
        | crate::Format::Xml
        | crate::Format::Cat
        | crate::Format::Markdown
        | crate::Format::Hunks
        | crate::Format::Diagnostics
        | crate::Format::Matches
        | crate::Format::Snippets => {
            let code_aware =
                crate::predicates::code_aware::CodeAwareSettings::from_options(&options);
            let mut report = apply_cli_output_preferences(
                crate::search_with_stats(query, options)?,
                args,
                settings,
            );
            shape_content(&mut report, args, &code_aware)?;
            let (report, cut, total) = apply_report_token_budget(report, args)?;
            formatter::print_report_output(
                &mut writer,
                &report,
                &args.format,
                args.line_numbers,
                args.no_headers,
                use_color,
                args.context.unwrap_or(0),
                args.show_suppressed_placeholders,
                args.time_format,
            )?;
            maybe_log_diagnostics(&report.diagnostics);
            apply_token_cut(
                Completeness::from_report(&report, depth_is_default),
                cut,
                total,
            )
        },
    };

    Ok(completeness)
}

/// Adds the outlines' diagnostics to `report`, and counts each outline stopped by its
/// semantic budget as a semantic-budget exhaustion (exit 3).
fn fold_outline_outcomes(report: &mut SearchReport, outlines: &[formatter::OutlinedResult]) {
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

/// Rejects `--pack-*` flags without `--format pack`, where they would do nothing.
///
/// # Errors
/// An [`ErrorCode::InvalidRequest`] error naming the first such flag.
fn validate_pack_flags(args: &SearchArgs) -> Result<()> {
    let invalid = |message: String| {
        Err(crate::request::classify_as(
            ErrorCode::InvalidRequest,
            anyhow::anyhow!(message),
        ))
    };
    if matches!(args.format, crate::Format::Pack) {
        if args.pack_diff_base.is_some() && !args.pack_diff {
            return invalid("--pack-diff-base requires --pack-diff".to_string());
        }
        return Ok(());
    }
    let given = [
        ("--pack-style", args.pack_style.is_some()),
        ("--pack-content", args.pack_content.is_some()),
        ("--pack-tree", args.pack_tree.is_some()),
        ("--pack-instructions", args.pack_instructions.is_some()),
        ("--pack-diff", args.pack_diff),
        ("--pack-diff-base", args.pack_diff_base.is_some()),
    ];
    match given.iter().find(|(_, given)| *given) {
        Some((flag, _)) => invalid(format!("{flag} requires --format pack")),
        None => Ok(()),
    }
}

/// Rejects `--remove-comments` and `--remove-empty-lines` where they would not apply:
/// formats other than `xml`, `markdown` and `pack` with full content (`cat` and `json` stay
/// byte-exact and contract-shaped; snippets, hunks and outlines point into the original
/// text), and `--remove-empty-lines` with `--line-numbers`, whose numbers would no longer
/// be the file's.
///
/// # Errors
/// An [`ErrorCode::InvalidRequest`] error naming the flag.
fn validate_content_shaping_flags(args: &SearchArgs) -> Result<()> {
    let flag = match (args.remove_comments, args.remove_empty_lines) {
        (false, false) => return Ok(()),
        (true, _) => "--remove-comments",
        (false, true) => "--remove-empty-lines",
    };
    let invalid = |message: String| {
        Err(crate::request::classify_as(
            ErrorCode::InvalidRequest,
            anyhow::anyhow!(message),
        ))
    };
    let full_content = match args.format {
        crate::Format::Xml | crate::Format::Markdown => true,
        crate::Format::Pack => matches!(
            args.pack_content.unwrap_or_default(),
            crate::PackContent::Full
        ),
        crate::Format::Hunks
        | crate::Format::Summary
        | crate::Format::Diagnostics
        | crate::Format::Matches
        | crate::Format::Snippets
        | crate::Format::Json
        | crate::Format::Outline
        | crate::Format::Paths
        | crate::Format::Cat
        | crate::Format::Find => false,
    };
    if !full_content {
        return invalid(format!(
            "{flag} applies to --format xml, markdown, or pack with full content"
        ));
    }
    if args.remove_empty_lines && args.line_numbers {
        return invalid(
            "--remove-empty-lines cannot be combined with --line-numbers: the numbers would not be the file's"
                .to_string(),
        );
    }
    Ok(())
}

/// Applies `--remove-comments` and then `--remove-empty-lines` to every loaded result.
/// Each file whose comments were looked at gets a [`DiagnosticKind::CommentRemoval`]
/// diagnostic (info when removed, warn when kept), and kept files are summed up on stderr,
/// so comments are never kept silently.
///
/// [`DiagnosticKind::CommentRemoval`]: crate::content::DiagnosticKind::CommentRemoval
///
/// # Errors
/// Returns a strict semantic mode's parse rejection, as a semantic predicate would.
fn shape_content(
    report: &mut SearchReport,
    args: &SearchArgs,
    code_aware: &crate::predicates::code_aware::CodeAwareSettings,
) -> Result<()> {
    use crate::content::{CommentRemoval, DiagnosticKind, DiagnosticLevel};
    if !args.remove_comments && !args.remove_empty_lines {
        return Ok(());
    }
    let backend: std::sync::Arc<dyn crate::backend::SearchBackend> =
        std::sync::Arc::new(crate::backend::RealFsSearchBackend);
    let mut kept: std::collections::BTreeMap<&'static str, usize> =
        std::collections::BTreeMap::new();
    for result in report
        .results
        .iter_mut()
        .filter(|result| result.content_available())
    {
        if args.remove_comments {
            let stripped = crate::predicates::code_aware::comments::strip_result(
                result,
                std::sync::Arc::clone(&backend),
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
            result.diagnostics.push(crate::SearchDiagnostic::new(
                level,
                DiagnosticKind::CommentRemoval,
                message,
                Some(result.path.clone()),
            ));
            result.content = stripped.text;
        }
        if args.remove_empty_lines {
            result.content = crate::content::remove_empty_lines(&result.content);
        }
    }
    if !kept.is_empty() {
        let files: usize = kept.values().sum();
        let reasons: Vec<String> = kept
            .iter()
            .map(|(reason, count)| format!("{count} {reason}"))
            .collect();
        report_stderr_note(format_args!(
            "Warning: --remove-comments kept the comments of {files} file(s) ({})",
            reasons.join(", ")
        ));
    }
    Ok(())
}

/// `--pack-diff`: each changed file's diff against the base [`pack_diff_base`] picks,
/// from one `git diff` over the search root. git is bounded by the search's execution
/// budget (when it has one) and the 30 s git timeout.
///
/// [`pack_diff_base`]: crate::predicates::changed::pack_diff_base
///
/// # Errors
/// `query_validation` for an invalid base or outside a git work tree; `search_execution`
/// when git cannot run or fails.
fn collect_pack_diffs(
    args: &SearchArgs,
    query: &str,
    options: &SearchOptions,
) -> Result<Option<crate::predicates::changed::PackDiffs>> {
    use crate::predicates::changed;
    if !args.pack_diff {
        return Ok(None);
    }
    let effective = crate::planner::resolve_effective_query(query, options)?;
    let ast = crate::parser::parse_query(&effective)?;
    let base = changed::pack_diff_base(&ast, args.pack_diff_base.as_deref())?;
    let budget = crate::engine::search_time_budget(options)?;
    let interrupt = changed::GitInterrupt {
        deadline: budget.and_then(|budget| std::time::Instant::now().checked_add(budget)),
        budget,
        cancellation: None,
    };
    changed::collect_pack_diffs(&options.root, &base, &interrupt).map(Some)
}

/// Reads `--pack-instructions`: a regular file (a symlink to one is followed, since the
/// user names the path), opened without blocking, at most
/// [`formatter::MAX_PACK_INSTRUCTIONS_BYTES`], and UTF-8.
///
/// # Errors
/// [`ErrorCode::InvalidRequest`] for a missing, non-regular, oversized or non-UTF-8 file;
/// other I/O errors as operational failures.
fn read_pack_instructions(path: &Path) -> Result<String> {
    use crate::backend::RegularRead;
    let shown = formatter::escape_human_text(&path.display().to_string());
    let invalid = |message: String| {
        crate::request::classify_as(ErrorCode::InvalidRequest, anyhow::anyhow!(message))
    };
    match crate::backend::read_regular_bounded(path, true, formatter::MAX_PACK_INSTRUCTIONS_BYTES)
        .with_context(|| format!("failed to read {shown}"))?
    {
        RegularRead::Regular(bytes) => String::from_utf8(bytes).map_err(|error| {
            crate::request::classify_as(
                ErrorCode::InvalidRequest,
                anyhow::Error::new(error)
                    .context(format!("pack instructions {shown} are not valid UTF-8")),
            )
        }),
        RegularRead::Missing => Err(invalid(format!("pack instructions {shown} do not exist"))),
        RegularRead::NotRegular => Err(invalid(format!(
            "pack instructions {shown} are not a regular file"
        ))),
        RegularRead::TooLarge => Err(invalid(format!(
            "pack instructions {shown} exceed the maximum size of {} bytes",
            formatter::MAX_PACK_INSTRUCTIONS_BYTES
        ))),
    }
}

/// `--format pack`: searches, renders every result as a pack document, cuts to
/// `--token-budget` (which covers the whole pack), and writes the pack.
fn render_pack(
    args: &SearchArgs,
    options: &SearchOptions,
    settings: RenderSettings,
    mut writer: &mut dyn Write,
) -> Result<Completeness> {
    let query = args.query.as_deref().unwrap_or("");
    let depth_is_default = args.max_depth.is_none();
    // Instructions are read before searching, so a bad path fails fast.
    let instructions = args
        .pack_instructions
        .as_deref()
        .map(read_pack_instructions)
        .transpose()?;
    let content = args.pack_content.unwrap_or_default();
    // git runs before searching too, so a bad base or a missing repository fails fast.
    let diffs = collect_pack_diffs(args, query, options)?;
    let mut report = apply_cli_output_preferences(
        crate::search_with_stats(query, options.clone())?,
        args,
        settings,
    );
    shape_content(
        &mut report,
        args,
        &crate::predicates::code_aware::CodeAwareSettings::from_options(options),
    )?;
    let outlines = match content {
        crate::PackContent::Outline => {
            let outline_settings =
                crate::predicates::code_aware::outline::OutlineSettings::from_options(
                    options,
                    args.outline_all,
                );
            Some(formatter::outline_report(&report, &outline_settings)?)
        },
        crate::PackContent::Full | crate::PackContent::Snippets => None,
    };
    let pack_options = formatter::PackOptions {
        style: args.pack_style.unwrap_or_default(),
        content,
        tree: args.pack_tree.unwrap_or_default(),
        with_line_numbers: args.line_numbers,
        context_lines: args.context.unwrap_or(0),
        query: Some(query),
        root: Some(args.root.as_path()),
        instructions: instructions.as_deref(),
        diffs: diffs.as_ref(),
    };
    let total = report.results.len();
    let notes = formatter::pack_notes(&report, content);
    // Every document is rendered once to find how many fit the budget, then the kept
    // documents are rendered again over the cut report, whose status the summary shows.
    let kept = match args.token_budget {
        Some(budget) => {
            let plan = formatter::PackPlan::new(
                &report,
                outlines.as_deref(),
                pack_options,
                notes.clone(),
            )?;
            plan.kept_within(
                budget,
                &pack_status(&Completeness::from_report(&report, depth_is_default), 0),
            )?
        },
        None => total,
    };
    report.results.truncate(kept);
    let outlines = outlines.map(|mut outlines| {
        outlines.truncate(kept);
        outlines
    });
    if let Some(outlines) = outlines.as_deref() {
        fold_outline_outcomes(&mut report, outlines);
    }
    let mut completeness = Completeness::from_report(&report, depth_is_default);
    if kept < total {
        completeness = completeness.cut_by_token_budget(0);
    }
    let plan = formatter::PackPlan::new(&report, outlines.as_deref(), pack_options, notes)?;
    let tokens = plan.write(&mut writer, kept, &pack_status(&completeness, total - kept))?;
    maybe_log_diagnostics(&report.diagnostics);
    if args.token_budget.is_some() {
        completeness.estimated_tokens = Some(tokens);
    }
    Ok(completeness)
}

/// The status a pack's summary shows for `completeness`, with `files_omitted` results
/// dropped by a budget cut.
fn pack_status(completeness: &Completeness, files_omitted: usize) -> formatter::PackStatus {
    formatter::PackStatus {
        status: formatter::status_label(completeness.status),
        truncation_reason: completeness.truncation_reason.clone(),
        files_omitted,
    }
}

/// A report after `--token-budget`: the kept results, the cut (when a budget was given),
/// and how many results there were before it.
type BudgetedReport = (SearchReport, Option<TokenCut>, usize);

/// How much of the output fit a `--token-budget`.
#[derive(Debug, Clone, Copy)]
struct TokenCut {
    /// Leading items kept (at least one when any exist).
    kept: usize,
    /// Estimated tokens of the kept items' rendered output.
    tokens: usize,
}

/// Measures each item's rendered output with `render` and keeps the longest prefix that
/// fits `budget` estimated tokens. The first item is always kept, so a budget smaller
/// than one file still shows that file.
fn token_budget_prefix<T>(
    items: &[T],
    budget: usize,
    mut render: impl FnMut(&T, &mut Vec<u8>) -> Result<()>,
) -> Result<TokenCut> {
    let mut scratch = Vec::new();
    let mut tokens = 0usize;
    for (index, item) in items.iter().enumerate() {
        scratch.clear();
        render(item, &mut scratch)?;
        let next = tokens.saturating_add(crate::tokens::estimate_tokens_for_len(scratch.len()));
        if index > 0 && next > budget {
            return Ok(TokenCut {
                kept: index,
                tokens,
            });
        }
        tokens = next;
    }
    Ok(TokenCut {
        kept: items.len(),
        tokens,
    })
}

/// Applies `--token-budget` to a report rendered in `args.format`, measuring each result
/// as it would be printed (without color). Returns the kept report, the cut, and how many
/// results there were before it.
fn apply_report_token_budget(
    mut report: SearchReport,
    args: &SearchArgs,
) -> Result<BudgetedReport> {
    let total = report.results.len();
    let Some(budget) = args.token_budget else {
        return Ok((report, None, total));
    };
    let cut = token_budget_prefix(&report.results, budget, |result, scratch| {
        let single = SearchReport {
            results: vec![result.clone()],
            stats: SearchStats::default(),
            diagnostics: Vec::new(),
        };
        formatter::print_report_output(
            scratch,
            &single,
            &args.format,
            args.line_numbers,
            args.no_headers,
            false,
            args.context.unwrap_or(0),
            args.show_suppressed_placeholders,
            args.time_format,
        )
    })?;
    report.results.truncate(cut.kept);
    Ok((report, Some(cut), total))
}

/// Folds a `--token-budget` cut into `completeness`: a cut that dropped results marks the
/// search truncated by `token_budget`; otherwise only the token total is recorded.
fn apply_token_cut(
    mut completeness: Completeness,
    cut: Option<TokenCut>,
    total: usize,
) -> Completeness {
    match cut {
        Some(cut) if cut.kept < total => completeness.cut_by_token_budget(cut.tokens),
        Some(cut) => {
            completeness.estimated_tokens = Some(cut.tokens);
            completeness
        },
        None => completeness,
    }
}

/// Publishes `render`'s output at `destination` (Rust-OE CLI-4).
///
/// Regular-file (or absent) destinations go through [`crate::atomic_write::publish`]: a new,
/// exclusively created, uniquely named `PATH.<unique>.partial` sibling that is renamed into
/// place only on success. A pre-existing `PATH.partial` (or a symlink planted there) is never
/// opened. On failure the partial file is left as the unmistakably incomplete artifact and an
/// existing `destination` is untouched. An existing character device (such as `/dev/stdout`
/// or `/dev/null`) cannot be renamed over and is written directly. Any other existing
/// non-regular destination is refused before it is opened: opening a FIFO with no reader
/// blocks forever, and writing a block device or socket is never what `--output` means.
fn write_to_file(
    destination: &Path,
    render: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    let existing = fs::metadata(destination).ok();
    if let Some(metadata) = &existing
        && !metadata.is_file()
        && !is_character_device(metadata)
    {
        return Err(crate::request::classify_as(
            ErrorCode::InvalidRequest,
            anyhow::anyhow!(
                "refusing to write output to {}: it is not a regular file or a character device",
                formatter::escape_human_text(&destination.display().to_string())
            ),
        ));
    }
    let direct = existing.is_some_and(|metadata| !metadata.is_file());
    if direct {
        let file = File::create(destination)
            .with_context(|| format!("failed to open output {}", destination.display()))?;
        let mut writer = ObservedWriter::new(BufWriter::new(file));
        let rendered = render(&mut writer);
        if writer.write_failed() {
            return rendered
                .with_context(|| format!("failed to write output {}", destination.display()));
        }
        rendered?;
        return writer
            .flush()
            .with_context(|| format!("failed to write output {}", destination.display()));
    }
    crate::atomic_write::publish(destination, false, render)
}

#[cfg(unix)]
fn is_character_device(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::FileTypeExt as _;
    metadata.file_type().is_char_device()
}

/// Without Unix file types, only regular files are accepted besides the console devices that
/// `fs::metadata` reports as neither file nor directory.
#[cfg(not(unix))]
fn is_character_device(metadata: &fs::Metadata) -> bool {
    !metadata.is_dir()
}

fn apply_cli_output_preferences(
    mut report: SearchReport,
    args: &SearchArgs,
    settings: RenderSettings,
) -> SearchReport {
    for result in &mut report.results {
        result.path = apply_cli_path_display(result.file_identity(), args.path_display);
        if matches!(args.line_endings, crate::LineEndingModeFlag::Normalize) {
            result.content = normalize_line_endings(&result.content);
            for matched in &mut result.matches {
                matched.text = normalize_line_endings(&matched.text);
            }
        }
        if settings.neutralize_controls {
            // Length-preserving, so match byte ranges and columns stay valid.
            if let std::borrow::Cow::Owned(safe) =
                formatter::neutralize_terminal_controls(&result.content)
            {
                result.content = safe;
            }
            for matched in &mut result.matches {
                if let std::borrow::Cow::Owned(safe) =
                    formatter::neutralize_terminal_controls(&matched.text)
                {
                    matched.text = safe;
                }
            }
        }
    }
    report
}

fn apply_cli_path_display(
    identity: &crate::FileIdentity,
    mode: crate::PathDisplayModeFlag,
) -> PathBuf {
    match mode {
        crate::PathDisplayModeFlag::Relative => identity.display_path.clone(),
        crate::PathDisplayModeFlag::Absolute => identity.resolved_path.clone(),
        crate::PathDisplayModeFlag::RootRelative => identity
            .root_relative_path
            .clone()
            .unwrap_or_else(|| identity.display_path.clone()),
    }
}

fn normalize_line_endings(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn maybe_log_diagnostics(diagnostics: &[crate::SearchDiagnostic]) {
    let enabled = std::env::var("RDUMP_LOG_DIAGNOSTICS")
        .ok()
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
    if !enabled {
        return;
    }

    for diagnostic in diagnostics {
        if let Some(path) = &diagnostic.path {
            report_stderr_note(format_args!(
                "[{}:{}] {} ({})",
                format!("{:?}", diagnostic.level).to_lowercase(),
                format!("{:?}", diagnostic.kind).to_lowercase(),
                diagnostic.message,
                path.display()
            ));
        } else {
            report_stderr_note(format_args!(
                "[{}:{}] {}",
                format!("{:?}", diagnostic.level).to_lowercase(),
                format!("{:?}", diagnostic.kind).to_lowercase(),
                diagnostic.message
            ));
        }
    }
}

fn maybe_log_contract_diagnostics(diagnostics: &[rdump_contracts::SearchDiagnostic]) {
    let enabled = std::env::var("RDUMP_LOG_DIAGNOSTICS")
        .ok()
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
    if !enabled {
        return;
    }

    for diagnostic in diagnostics {
        if let Some(path) = &diagnostic.path {
            report_stderr_note(format_args!(
                "[{}:{}] {} ({})",
                diagnostic.level, diagnostic.kind, diagnostic.message, path
            ));
        } else {
            report_stderr_note(format_args!(
                "[{}:{}] {}",
                diagnostic.level, diagnostic.kind, diagnostic.message
            ));
        }
    }
}

/// Under `RDUMP_LOG_DIAGNOSTICS`, also lists the per-file errors of path-only output.
fn maybe_log_contract_errors(errors: &[rdump_contracts::ContractError]) {
    let enabled = std::env::var("RDUMP_LOG_DIAGNOSTICS")
        .ok()
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
    if !enabled {
        return;
    }
    for error in errors {
        report_stderr_note(format_args!("[error] {}", error.message));
    }
}

/// Performs the search logic and returns the matching files and their hunks.
/// This function is separated from `run_search` to be testable.
pub(crate) fn perform_search_internal(
    query: &str,
    options: &SearchOptions,
) -> Result<crate::engine::RawSearchReport> {
    SearchRuntime::real_fs().collect_raw_search(query, options, None)
}

/// Performs the search logic and returns the matching files and their hunks.
/// This function is separated from `run_search` to be testable.
///
/// # Errors
/// The errors of [`crate::search`]: an invalid query or preset, an unusable root, an
/// exhausted budget, or the first per-file error under `ErrorMode::FailFast`.
#[deprecated(
    note = "legacy CLI-compat export; prefer request::execute_search_request or search/search_iter"
)]
pub fn perform_search(args: &SearchArgs) -> Result<Vec<LegacyMatch>> {
    let options = crate::request::search_options_from_request(&search_request_from_args(args));

    Ok(
        perform_search_internal(args.query.as_deref().unwrap_or(""), &options)?
            .results
            .into_iter()
            .map(|item| (item.display_path, item.ranges))
            .collect(),
    )
}

/// Translates parsed `rdump search` arguments into a contract [`SearchRequest`].
///
/// CLI searches are unbounded: every [`Limits`] field is [`LimitValue::Unlimited`].
pub fn search_request_from_args(args: &SearchArgs) -> SearchRequest {
    let output = if args.find || matches!(args.format, crate::Format::Paths | crate::Format::Find) {
        Some(OutputMode::Paths)
    } else {
        match args.format {
            crate::Format::Summary => Some(OutputMode::Summary),
            crate::Format::Diagnostics => Some(OutputMode::Summary),
            crate::Format::Matches => Some(OutputMode::Matches),
            crate::Format::Snippets => Some(OutputMode::Snippets),
            // Outlines are computed from the file content after the search.
            crate::Format::Json
            | crate::Format::Xml
            | crate::Format::Outline
            | crate::Format::Pack
            | crate::Format::Cat
            | crate::Format::Markdown
            | crate::Format::Hunks => Some(OutputMode::Full),
            crate::Format::Paths | crate::Format::Find => Some(OutputMode::Paths),
        }
    };

    SearchRequest {
        query: args.query.clone().unwrap_or_default(),
        root: Some(args.root.display().to_string()),
        presets: args.preset.clone(),
        no_ignore: args.no_ignore,
        hidden: args.hidden,
        max_depth: args.max_depth,
        sql_dialect: args.dialect.map(Into::into),
        sql_strict: args.sql_strict,
        output,
        limits: Some(Limits {
            max_total_tokens: args
                .token_budget
                .map_or(LimitValue::Unlimited, LimitValue::Value),
            ..cli_unbounded_limits()
        }),
        context_lines: args.context,
        // Unset unless a flag was given, so `--execution-profile batch` can pick fail-fast.
        error_mode: if args.fail_fast {
            Some(ErrorMode::FailFast)
        } else if args.skip_errors {
            Some(ErrorMode::SkipErrors)
        } else {
            None
        },
        execution_budget_ms: args.execution_budget_ms,
        semantic_budget_ms: args.semantic_budget_ms,
        max_semantic_matches_per_file: args.max_semantic_matches_per_file,
        language_override: args.language_override.clone(),
        semantic_match_mode: args.semantic_match_mode.into(),
        snippet_mode: rdump_contracts::SnippetMode::PreserveLineEndings,
        semantic_strict: args.semantic_strict,
        strict_path_resolution: args.strict_path_resolution,
        snapshot_drift_detection: !args.no_snapshot_drift_detection,
        ignore_debug: args.ignore_debug,
        language_debug: args.language_debug,
        sql_trace: args.sql_trace,
        execution_profile: args.execution_profile.map(Into::into),
        offset: 0,
        continuation_token: None,
        path_display: Some(args.path_display.into()),
        line_endings: Some(args.line_endings.into()),
        include_match_text: !args.no_match_text,
        outline_all: args.outline_all,
    }
}

fn cli_unbounded_limits() -> Limits {
    Limits {
        max_results: LimitValue::Unlimited,
        max_matches_per_file: LimitValue::Unlimited,
        max_bytes_per_file: LimitValue::Unlimited,
        max_total_bytes: LimitValue::Unlimited,
        max_total_tokens: LimitValue::Unlimited,
        max_match_bytes: LimitValue::Unlimited,
        max_snippet_bytes: LimitValue::Unlimited,
        max_errors: LimitValue::Unlimited,
    }
}
