use crate::{ColorChoice, SearchArgs, SearchOptions, SearchReport, SearchRuntime, SearchStats};
use anyhow::{Context, Result};
use rdump_contracts::{ErrorMode, LimitValue, Limits, OutputMode, SearchRequest};
use std::fs::{self, File};
use std::io::{self, BufWriter, IsTerminal, Write};
use std::path::{Path, PathBuf};
use tree_sitter::Range;

use crate::formatter::{self, report_stderr_note};

/// A legacy `(display path, matched ranges)` pair returned by [`perform_search`].
type LegacyMatch = (PathBuf, Vec<Range>);

/// The main entry point for the `search` command.
///
/// Output goes to stdout, or to `--output PATH`. A regular-file destination is
/// published atomically by name: results are written to `PATH.partial`, flushed,
/// and renamed over `PATH` only after rendering succeeds, so a failed run leaves
/// the incomplete `.partial` file and preserves any previous complete `PATH`
/// (Rust-OE CLI-4). Non-regular destinations (FIFOs, devices) are written directly.
///
/// # Errors
/// Returns an error for an invalid query or request, a search failure, or a failed
/// write, flush, or rename of the output (Rust-OE CLI-1).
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

    match args.output.clone() {
        Some(output_path) => write_to_file(&output_path, |writer| {
            render_search(&args, use_color, writer)
        }),
        None => {
            let mut stdout = io::stdout();
            render_search(&args, use_color, &mut stdout)?;
            stdout.flush().context("failed to flush stdout")
        },
    }
}

/// Runs the search described by `args` and renders it to `writer`.
fn render_search(args: &SearchArgs, use_color: bool, mut writer: &mut dyn Write) -> Result<()> {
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
        return Ok(());
    }

    match args.format {
        crate::Format::Paths | crate::Format::Find => {
            let response = crate::request::execute_search_request(&request)?;
            formatter::print_contract_path_items(
                &mut writer,
                &response.results,
                &args.format,
                args.time_format,
            )?;
            maybe_log_contract_diagnostics(&response.diagnostics);
        },
        crate::Format::Summary => {
            let report =
                apply_cli_output_preferences(crate::search_with_stats(query, options)?, args);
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
        },
        crate::Format::Json
        | crate::Format::Cat
        | crate::Format::Markdown
        | crate::Format::Hunks
        | crate::Format::Diagnostics
        | crate::Format::Matches
        | crate::Format::Snippets => {
            let report =
                apply_cli_output_preferences(crate::search_with_stats(query, options)?, args);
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
        },
    }

    Ok(())
}

/// Publishes `render`'s output at `destination` (Rust-OE CLI-4).
///
/// Regular-file (or absent) destinations are written to a sibling `.partial` file,
/// flushed, and renamed into place only on success; on failure the `.partial` file
/// is left as the unmistakably incomplete artifact and an existing `destination`
/// is untouched. Same-filesystem rename is a naming step, not a durability
/// guarantee. Existing non-regular destinations (FIFOs, character devices such as
/// `/dev/stdout`) cannot be renamed over and are written directly.
fn write_to_file(
    destination: &Path,
    render: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    let direct = fs::metadata(destination).is_ok_and(|metadata| !metadata.is_file());
    if direct {
        let file = File::create(destination)
            .with_context(|| format!("failed to open output {}", destination.display()))?;
        let mut writer = BufWriter::new(file);
        render(&mut writer)?;
        return writer
            .flush()
            .with_context(|| format!("failed to write output {}", destination.display()));
    }

    let mut partial_name = destination.as_os_str().to_os_string();
    partial_name.push(".partial");
    let partial = PathBuf::from(partial_name);
    let file = File::create(&partial)
        .with_context(|| format!("failed to create partial output {}", partial.display()))?;
    let mut writer = BufWriter::new(file);
    // A render failure leaves the `.partial` file in place as the incomplete marker;
    // the error is returned unchanged so `main` classifies it as before.
    render(&mut writer)?;
    let flushed_file = writer
        .into_inner()
        .map_err(io::IntoInnerError::into_error)
        .with_context(|| format!("failed to write partial output {}", partial.display()))?;
    drop(flushed_file);
    fs::rename(&partial, destination).with_context(|| {
        format!(
            "failed to publish {} as {}",
            partial.display(),
            destination.display()
        )
    })
}

fn apply_cli_output_preferences(mut report: SearchReport, args: &SearchArgs) -> SearchReport {
    for result in &mut report.results {
        result.path = apply_cli_path_display(result.file_identity(), args.path_display);
        if matches!(args.line_endings, crate::LineEndingModeFlag::Normalize) {
            result.content = normalize_line_endings(&result.content);
            for matched in &mut result.matches {
                matched.text = normalize_line_endings(&matched.text);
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
        error_mode: if args.fail_fast {
            ErrorMode::FailFast
        } else {
            ErrorMode::SkipErrors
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
