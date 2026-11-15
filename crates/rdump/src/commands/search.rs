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

/// Returned by [`run_search`] after complete output was rendered for a search that its
/// execution budget cut short; `main` maps it to exit status 3 (Rust-OE CLI-2).
///
/// The stderr summary has already been written when this is returned, so `main` does not
/// print it again.
#[derive(Debug)]
pub struct IncompleteSearch {
    /// Why the results are incomplete (currently always `execution_budget`).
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
}

impl Completeness {
    const fn full() -> Self {
        Self {
            status: SearchStatus::FullSuccess,
            errors: 0,
            truncation_reason: None,
        }
    }

    fn from_response(response: &rdump_contracts::SearchResponse) -> Self {
        Self {
            status: response.status,
            errors: response.errors.len(),
            truncation_reason: response.truncation_reason.clone(),
        }
    }

    /// Per-file errors skipped under `skip_errors` appear as error-level diagnostics.
    fn from_report(report: &SearchReport) -> Self {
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
            truncation_reason: None,
        }
    }

    fn budget_exhausted(&self) -> bool {
        self.truncation_reason.as_deref() == Some(EXECUTION_BUDGET_REASON)
    }

    /// Whether results are missing, rather than present with content withheld by policy.
    fn missing_results(&self) -> bool {
        self.errors > 0 || self.truncation_reason.is_some()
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
/// JSON (whose payload carries `status`, `errors`, and `truncation_reason`), a search that
/// is not a full success writes one summary line to stderr after its output, naming the
/// error count, the truncation reason, and an incomplete `--output` file. Results skipped
/// after per-file errors under `skip_errors` still exit 0; a search cut short by its
/// execution budget returns [`IncompleteSearch`] (exit status 3) in every format.
///
/// # Errors
/// Returns an error for an invalid query or request, a search failure, a failed
/// write, flush, or rename of the output (Rust-OE CLI-1), or [`IncompleteSearch`].
pub fn run_search(mut args: SearchArgs) -> Result<()> {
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
    if completeness.budget_exhausted() {
        return Err(IncompleteSearch {
            truncation_reason: EXECUTION_BUDGET_REASON.to_string(),
        }
        .into());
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
            "Unknown --language-override '{}'; run `rdump lang list` for supported languages",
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
        return Ok(Completeness::from_response(&response));
    }

    let completeness = match args.format {
        crate::Format::Paths | crate::Format::Find => {
            let response = crate::request::execute_search_request(&request)?;
            formatter::print_contract_path_items(
                &mut writer,
                &response.results,
                &args.format,
                args.time_format,
            )?;
            maybe_log_contract_diagnostics(&response.diagnostics);
            maybe_log_contract_errors(&response.errors);
            Completeness::from_response(&response)
        },
        crate::Format::Summary => {
            let report = apply_cli_output_preferences(
                crate::search_with_stats(query, options)?,
                args,
                settings,
            );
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
            Completeness::from_report(&report)
        },
        crate::Format::Json
        | crate::Format::Cat
        | crate::Format::Markdown
        | crate::Format::Hunks
        | crate::Format::Diagnostics
        | crate::Format::Matches
        | crate::Format::Snippets => {
            let report = apply_cli_output_preferences(
                crate::search_with_stats(query, options)?,
                args,
                settings,
            );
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
            Completeness::from_report(&report)
        },
    };

    Ok(completeness)
}

/// Publishes `render`'s output at `destination` (Rust-OE CLI-4).
///
/// Regular-file (or absent) destinations go through [`crate::atomic_write::publish`]: a new,
/// exclusively created, uniquely named `PATH.<unique>.partial` sibling that is renamed into
/// place only on success. A pre-existing `PATH.partial` (or a symlink planted there) is never
/// opened. On failure the partial file is left as the unmistakably incomplete artifact and an
/// existing `destination` is untouched. Existing non-regular destinations (FIFOs, character
/// devices such as `/dev/stdout`) cannot be renamed over and are written directly.
fn write_to_file(
    destination: &Path,
    render: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    let direct = fs::metadata(destination).is_ok_and(|metadata| !metadata.is_file());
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
            crate::Format::Json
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
        limits: Some(cli_unbounded_limits()),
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
    }
}

fn cli_unbounded_limits() -> Limits {
    Limits {
        max_results: LimitValue::Unlimited,
        max_matches_per_file: LimitValue::Unlimited,
        max_bytes_per_file: LimitValue::Unlimited,
        max_total_bytes: LimitValue::Unlimited,
        max_match_bytes: LimitValue::Unlimited,
        max_snippet_bytes: LimitValue::Unlimited,
        max_errors: LimitValue::Unlimited,
    }
}
