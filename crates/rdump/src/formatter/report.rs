use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use rdump_contracts::SearchItem;
use serde::Serialize;
use std::io::Write;
use std::path::PathBuf;
use syntect::util::LinesWithEndings;

use crate::backend::{RealFsSearchBackend, SearchBackend};
use crate::formatter::shared::{
    ContentStyle, content_notice, content_state_label, display_path_text, escape_human_text,
    format_size, format_timestamp, get_contextual_line_ranges_from_matches,
    print_content_with_style, print_markdown_fenced_content, snippet_range_for_match,
};
use crate::tokens::TokenCounter;
use crate::{Format, SearchDiagnostic, SearchReport, SearchResult, SearchStats, TimeFormat};

#[derive(Serialize)]
struct JsonSearchOutput<'a> {
    schema_version: &'static str,
    schema_reference: &'static str,
    status: rdump_contracts::SearchStatus,
    coordinate_semantics: rdump_contracts::MatchCoordinateSemantics,
    results: &'a [SearchResult],
    stats: &'a SearchStats,
    diagnostics: &'a [SearchDiagnostic],
}

/// Renders plain path lists (`paths`) or `ls -l`-style listings (`find`) for paths
/// on the real filesystem.
///
/// # Errors
/// Returns an error for any other format, unreadable metadata, or a failed write
/// to `writer` (Rust-OE CLI-1).
pub fn print_path_output(
    writer: &mut impl Write,
    paths: &[PathBuf],
    format: &Format,
    time_format: TimeFormat,
) -> Result<()> {
    print_path_output_with_backend(&RealFsSearchBackend, writer, paths, format, time_format)
}

/// Like [`print_path_output`], but reads metadata through `backend`.
///
/// # Errors
/// Same as [`print_path_output`].
pub fn print_path_output_with_backend(
    backend: &dyn SearchBackend,
    writer: &mut impl Write,
    paths: &[PathBuf],
    format: &Format,
    time_format: TimeFormat,
) -> Result<()> {
    match format {
        Format::Find => print_find_paths(backend, writer, paths, time_format)?,
        Format::Paths => print_paths_only(writer, paths)?,
        other @ (Format::Hunks
        | Format::Summary
        | Format::Diagnostics
        | Format::Matches
        | Format::Snippets
        | Format::Markdown
        | Format::Json
        | Format::Xml
        | Format::Pack
        | Format::Outline
        | Format::Cat) => {
            anyhow::bail!("path-only output does not support format {:?}", other)
        },
    }
    Ok(())
}

/// Renders contract `SearchItem::Path` items as path lists or `find` listings,
/// skipping non-path items.
///
/// # Errors
/// Returns an error for a format other than `paths`/`find` or a failed write to
/// `writer` (Rust-OE CLI-1).
pub fn print_contract_path_items(
    writer: &mut impl Write,
    items: &[SearchItem],
    format: &Format,
    time_format: TimeFormat,
) -> Result<()> {
    for item in items {
        let SearchItem::Path { path, metadata, .. } = item else {
            continue;
        };

        match format {
            // Names come from the searched tree: control characters are escaped so a name
            // cannot drive the terminal (Rust-OE INPUT-2). `--format json` keeps them exact.
            Format::Paths => {
                writeln!(writer, "{}", escape_human_text(path))?;
            },
            Format::Find => {
                let size_str = format_size(metadata.size_bytes);
                let time_str = metadata
                    .modified_unix_millis
                    .and_then(|millis| {
                        chrono::TimeZone::timestamp_millis_opt(&Local, millis).single()
                    })
                    .map(|modified| format_timestamp(modified, time_format))
                    .unwrap_or_else(|| "-".to_string());
                writeln!(
                    writer,
                    "{:<12} {:>8} {} {}",
                    metadata.permissions_display,
                    size_str,
                    time_str,
                    escape_human_text(path)
                )?;
            },
            other @ (Format::Hunks
            | Format::Summary
            | Format::Diagnostics
            | Format::Matches
            | Format::Snippets
            | Format::Markdown
            | Format::Json
            | Format::Xml
            | Format::Pack
            | Format::Outline
            | Format::Cat) => {
                anyhow::bail!("path-only output does not support format {:?}", other)
            },
        }
    }

    Ok(())
}

/// Renders a [`SearchReport`] in `format`, followed by a footer describing
/// suppressed files, discovery skips, and partial views.
///
/// `context_lines` applies to hunks/snippets; `show_suppressed_placeholders`
/// prints a notice for results whose content was not loaded.
///
/// Token counts in the output (summary, XML, pack) use `bytes_div_4`; the CLI's
/// `--token-estimator` uses a crate-internal variant that takes the counter.
///
/// # Errors
/// Returns an error if find-format metadata cannot be read, JSON serialization
/// fails, or a write to `writer` fails (Rust-OE CLI-1).
#[expect(
    clippy::too_many_arguments,
    reason = "published 0.1.x API; the signature is kept for compatibility"
)]
pub fn print_report_output(
    writer: &mut impl Write,
    report: &SearchReport,
    format: &Format,
    with_line_numbers: bool,
    no_headers: bool,
    use_color: bool,
    context_lines: usize,
    show_suppressed_placeholders: bool,
    time_format: TimeFormat,
) -> Result<()> {
    print_report_with(
        writer,
        report,
        format,
        &ReportRendering {
            with_line_numbers,
            no_headers,
            use_color,
            context_lines,
            show_suppressed_placeholders,
            time_format,
            tokens: TokenCounter::BYTES,
        },
    )
}

/// How [`print_report_with`] renders a report: [`print_report_output`]'s settings plus
/// the token counter.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReportRendering {
    pub(crate) with_line_numbers: bool,
    pub(crate) no_headers: bool,
    pub(crate) use_color: bool,
    pub(crate) context_lines: usize,
    pub(crate) show_suppressed_placeholders: bool,
    pub(crate) time_format: TimeFormat,
    pub(crate) tokens: TokenCounter,
}

/// [`print_report_output`] with an explicit token counter.
///
/// # Errors
/// As [`print_report_output`].
pub(crate) fn print_report_with(
    writer: &mut impl Write,
    report: &SearchReport,
    format: &Format,
    rendering: &ReportRendering,
) -> Result<()> {
    let ReportRendering {
        with_line_numbers,
        no_headers,
        use_color,
        context_lines,
        show_suppressed_placeholders,
        time_format,
        tokens,
    } = *rendering;
    let style = ContentStyle {
        with_line_numbers,
        use_color,
    };
    let layout = ExcerptLayout {
        style,
        with_headers: !no_headers,
        context_lines,
        show_suppressed_placeholders,
    };
    match format {
        Format::Find => print_find_results(writer, &report.results, time_format)?,
        Format::Paths => {
            let paths: Vec<_> = report
                .results
                .iter()
                .map(|result| result.path.clone())
                .collect();
            print_paths_only(writer, &paths)?
        },
        Format::Json => print_json_report(writer, report)?,
        Format::Cat => {
            print_cat_results(writer, &report.results, style, show_suppressed_placeholders)?
        },
        Format::Markdown => print_markdown_results(
            writer,
            &report.results,
            with_line_numbers,
            !no_headers,
            show_suppressed_placeholders,
        )?,
        Format::Hunks => print_hunks_results(writer, &report.results, layout)?,
        Format::Summary => print_summary_results(
            writer,
            &report.results,
            show_suppressed_placeholders,
            tokens,
        )?,
        Format::Diagnostics => print_diagnostics_results(
            writer,
            &report.results,
            !no_headers,
            show_suppressed_placeholders,
        )?,
        Format::Matches => print_matches_results(
            writer,
            &report.results,
            !no_headers,
            show_suppressed_placeholders,
        )?,
        Format::Snippets => print_snippets_results(writer, &report.results, layout)?,
        Format::Outline => {
            // Library callers get the default outline settings; the CLI passes its own.
            let outlines = super::outline::outline_report(
                report,
                &crate::predicates::code_aware::outline::OutlineSettings::default(),
            )?;
            print_outline_report(writer, report, &outlines, no_headers)?;
            return Ok(());
        },
        Format::Pack => {
            // Library callers get the default pack: XML, full content, the tree of matched
            // files, no query, root or instructions. The CLI builds its own plan.
            let options = super::pack::PackOptions {
                style: crate::PackStyle::Xml,
                content: crate::PackContent::Full,
                tree: crate::PackTree::Matched,
                with_line_numbers,
                context_lines,
                query: None,
                root: None,
                instructions: None,
                diffs: None,
                max_body_bytes: None,
                tokens,
            };
            let plan = super::pack::PackPlan::new(
                report,
                None,
                options,
                pack_notes(report, crate::PackContent::Full),
            )?;
            let _tokens = plan.write(
                writer,
                report.results.len(),
                &super::pack::PackStatus::of_report(report),
            )?;
            return Ok(());
        },
        Format::Xml => {
            // The footer goes inside `<documents>` so the output stays one XML document.
            let notes = report_footer_segments(report, format);
            super::xml::print_xml_results(
                writer,
                &report.results,
                with_line_numbers,
                &notes,
                tokens,
            )?;
            return Ok(());
        },
    }
    print_report_footer(writer, report, format)?;
    Ok(())
}

/// Layout options for the hunks and snippets views.
#[derive(Debug, Clone, Copy)]
struct ExcerptLayout {
    style: ContentStyle,
    with_headers: bool,
    context_lines: usize,
    show_suppressed_placeholders: bool,
}

/// Returns `lines[range]`, reporting an out-of-bounds range as an internal error
/// instead of panicking.
fn excerpt<'a>(
    lines: &'a [&'a str],
    range: &std::ops::Range<usize>,
    result: &SearchResult,
) -> Result<&'a [&'a str]> {
    lines.get(range.clone()).with_context(|| {
        format!(
            "internal error: excerpt lines {range:?} exceed {} lines of {}",
            lines.len(),
            result.path.display()
        )
    })
}

fn print_markdown_results(
    writer: &mut impl Write,
    results: &[SearchResult],
    with_line_numbers: bool,
    with_headers: bool,
    show_suppressed_placeholders: bool,
) -> Result<()> {
    for (index, result) in results.iter().enumerate() {
        if with_headers {
            if index > 0 {
                writeln!(writer, "\n---\n")?;
            }
            writeln!(writer, "File: {}", display_path_text(&result.path))?;
            writeln!(writer, "---")?;
        }

        if !result.content_available() {
            if !show_suppressed_placeholders {
                continue;
            }
            writeln!(writer, "{}", content_notice(result))?;
            continue;
        }

        let extension = result
            .path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        print_markdown_fenced_content(writer, &result.content, extension, with_line_numbers, 0)?;
    }
    Ok(())
}

fn print_cat_results(
    writer: &mut impl Write,
    results: &[SearchResult],
    style: ContentStyle,
    show_suppressed_placeholders: bool,
) -> Result<()> {
    for result in results {
        if !result.content_available() {
            if !show_suppressed_placeholders {
                continue;
            }
            writeln!(writer, "{}", content_notice(result))?;
            continue;
        }

        print_content_with_style(
            writer,
            &result.content,
            result
                .path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or(""),
            style,
            0,
        )?;
    }
    Ok(())
}

fn print_json_report(writer: &mut impl Write, report: &SearchReport) -> Result<()> {
    let output = JsonSearchOutput {
        schema_version: rdump_contracts::SCHEMA_VERSION,
        schema_reference: "rdump://docs/sdk",
        status: report.status(),
        coordinate_semantics: crate::request::coordinate_semantics(),
        results: &report.results,
        stats: &report.stats,
        diagnostics: &report.diagnostics,
    };
    serde_json::to_writer_pretty(writer, &output)?;
    Ok(())
}

fn print_paths_only(writer: &mut impl Write, paths: &[PathBuf]) -> Result<()> {
    for path in paths {
        writeln!(writer, "{}", display_path_text(path))?;
    }
    Ok(())
}

fn print_find_paths(
    backend: &dyn SearchBackend,
    writer: &mut impl Write,
    paths: &[PathBuf],
    time_format: TimeFormat,
) -> Result<()> {
    for path in paths {
        let metadata = backend
            .stat(path)
            .with_context(|| format!("failed to read metadata for {}", path.display()))?;
        let size_str = format_size(metadata.size_bytes);
        let time_str = metadata
            .modified_unix_millis
            .and_then(|millis| chrono::TimeZone::timestamp_millis_opt(&Local, millis).single())
            .map(|modified: DateTime<Local>| format_timestamp(modified, time_format))
            .unwrap_or_else(|| "-".to_string());

        writeln!(
            writer,
            "{:<12} {:>8} {} {}",
            metadata.permissions_display,
            size_str,
            time_str,
            display_path_text(path)
        )?;
    }
    Ok(())
}

fn print_find_results(
    writer: &mut impl Write,
    results: &[SearchResult],
    time_format: TimeFormat,
) -> Result<()> {
    for result in results {
        if let Some(snapshot) = result.metadata.snapshot.as_ref() {
            let size_str = format_size(snapshot.len);
            let time_str = snapshot
                .modified_unix_millis
                .and_then(|millis| chrono::TimeZone::timestamp_millis_opt(&Local, millis).single())
                .map(|modified| format_timestamp(modified, time_format))
                .unwrap_or_else(|| "-".to_string());

            writeln!(
                writer,
                "{:<12} {:>8} {} {}",
                snapshot.permissions_display,
                size_str,
                time_str,
                display_path_text(&result.path)
            )?;
            continue;
        }

        let path = std::slice::from_ref(&result.path);
        print_find_paths(&RealFsSearchBackend, writer, path, time_format)?;
    }
    Ok(())
}

fn print_hunks_results(
    writer: &mut impl Write,
    results: &[SearchResult],
    layout: ExcerptLayout,
) -> Result<()> {
    let ExcerptLayout {
        style,
        with_headers,
        context_lines,
        show_suppressed_placeholders,
    } = layout;
    for (index, result) in results.iter().enumerate() {
        if with_headers {
            if index > 0 {
                writeln!(writer, "\n---\n")?;
            }
            writeln!(writer, "File: {}", display_path_text(&result.path))?;
            writeln!(writer, "---")?;
        }

        if !result.content_available() {
            if !show_suppressed_placeholders {
                continue;
            }
            writeln!(writer, "{}", content_notice(result))?;
            continue;
        }

        let extension = result
            .path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("");

        if result.matches.is_empty() {
            print_content_with_style(writer, &result.content, extension, style, 0)?;
            continue;
        }

        let lines: Vec<&str> = LinesWithEndings::from(&result.content).collect();
        let line_ranges =
            get_contextual_line_ranges_from_matches(&result.matches, &lines, context_lines);

        for (range_index, range) in line_ranges.iter().enumerate() {
            if range_index > 0 {
                writeln!(writer, "...")?;
            }
            let hunk_content = excerpt(&lines, range, result)?.join("");
            print_content_with_style(writer, &hunk_content, extension, style, range.start)?;
        }
    }
    Ok(())
}

fn print_summary_results(
    writer: &mut impl Write,
    results: &[SearchResult],
    show_suppressed_placeholders: bool,
    tokens: TokenCounter,
) -> Result<()> {
    for result in results {
        if !show_suppressed_placeholders && !result.content_available() {
            continue;
        }
        writeln!(
            writer,
            "{}\tmatches={}\twhole_file_match={}\tcontent_state={}\tdiagnostics={}\ttokens_estimate={}",
            display_path_text(&result.path),
            result.match_count(),
            result.is_whole_file_match(),
            content_state_label(&result.content_state),
            result.diagnostics.len(),
            tokens.count(&result.content)
        )?;
    }
    Ok(())
}

fn print_matches_results(
    writer: &mut impl Write,
    results: &[SearchResult],
    with_headers: bool,
    show_suppressed_placeholders: bool,
) -> Result<()> {
    for (index, result) in results.iter().enumerate() {
        if with_headers {
            if index > 0 {
                writeln!(writer, "\n---\n")?;
            }
            writeln!(writer, "File: {}", display_path_text(&result.path))?;
            writeln!(writer, "---")?;
            writeln!(
                writer,
                "[partial output: match coordinates plus escaped text]"
            )?;
        }

        if result.matches.is_empty() {
            if !show_suppressed_placeholders && !result.content_available() {
                continue;
            }
            if with_headers {
                writeln!(
                    writer,
                    "[whole-file match; content_state={}]",
                    content_state_label(&result.content_state)
                )?;
            } else {
                writeln!(
                    writer,
                    "{}\twhole-file\tcontent_state={}",
                    display_path_text(&result.path),
                    content_state_label(&result.content_state)
                )?;
            }
            continue;
        }

        for matched in &result.matches {
            let text = escape_human_text(&matched.text);
            if with_headers {
                writeln!(
                    writer,
                    "{}:{}-{}:{} {}",
                    matched.start_line,
                    matched.start_column + 1,
                    matched.end_line,
                    matched.end_column + 1,
                    text
                )?;
            } else {
                writeln!(
                    writer,
                    "{}:{}:{}-{}:{} {}",
                    display_path_text(&result.path),
                    matched.start_line,
                    matched.start_column + 1,
                    matched.end_line,
                    matched.end_column + 1,
                    text
                )?;
            }
        }
    }
    Ok(())
}

fn print_diagnostics_results(
    writer: &mut impl Write,
    results: &[SearchResult],
    with_headers: bool,
    show_suppressed_placeholders: bool,
) -> Result<()> {
    for (index, result) in results.iter().enumerate() {
        if !show_suppressed_placeholders && !result.content_available() {
            continue;
        }
        if with_headers {
            if index > 0 {
                writeln!(writer, "\n---\n")?;
            }
            writeln!(writer, "File: {}", display_path_text(&result.path))?;
            writeln!(writer, "---")?;
        }
        writeln!(
            writer,
            "matches={}\twhole_file_match={}\tcontent_state={}",
            result.match_count(),
            result.is_whole_file_match(),
            content_state_label(&result.content_state)
        )?;
        if result.diagnostics.is_empty() {
            writeln!(writer, "diagnostics=0")?;
            continue;
        }
        writeln!(writer, "diagnostics={}", result.diagnostics.len())?;
        for diagnostic in &result.diagnostics {
            writeln!(
                writer,
                "- [{}:{}] {}",
                format!("{:?}", diagnostic.level).to_lowercase(),
                format!("{:?}", diagnostic.kind).to_lowercase(),
                escape_human_text(&diagnostic.message)
            )?;
        }
    }
    Ok(())
}

fn print_snippets_results(
    writer: &mut impl Write,
    results: &[SearchResult],
    layout: ExcerptLayout,
) -> Result<()> {
    let ExcerptLayout {
        style,
        with_headers,
        context_lines,
        show_suppressed_placeholders,
    } = layout;
    for (index, result) in results.iter().enumerate() {
        if with_headers {
            if index > 0 {
                writeln!(writer, "\n---\n")?;
            }
            writeln!(writer, "File: {}", display_path_text(&result.path))?;
            writeln!(writer, "---")?;
            writeln!(writer, "[partial output: contextual snippets only]")?;
        }

        if !result.content_available() {
            if !show_suppressed_placeholders {
                continue;
            }
            writeln!(writer, "{}", content_notice(result))?;
            continue;
        }

        let extension = result
            .path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("");

        if result.matches.is_empty() {
            print_content_with_style(writer, &result.content, extension, style, 0)?;
            continue;
        }

        let lines: Vec<&str> = LinesWithEndings::from(&result.content).collect();
        for (match_index, matched) in result.matches.iter().enumerate() {
            if match_index > 0 {
                writeln!(writer, "...")?;
            }

            let range = snippet_range_for_match(matched, lines.len(), context_lines);
            writeln!(writer, "@@ {}-{} @@", range.start + 1, range.end)?;
            let snippet_content = excerpt(&lines, &range, result)?.join("");
            print_content_with_style(writer, &snippet_content, extension, style, range.start)?;
        }
    }
    Ok(())
}

/// The snippet text `--format snippets` prints for `result`, without its header or color:
/// `@@ start-end @@` blocks separated by `...`, or the whole content for a whole-file match.
///
/// # Errors
///
/// Returns an internal error when a match range exceeds the content.
pub(super) fn snippet_body(
    result: &SearchResult,
    with_line_numbers: bool,
    context_lines: usize,
) -> Result<String> {
    let mut out = Vec::new();
    print_snippets_results(
        &mut out,
        std::slice::from_ref(result),
        ExcerptLayout {
            style: ContentStyle {
                with_line_numbers,
                use_color: false,
            },
            with_headers: false,
            context_lines,
            show_suppressed_placeholders: false,
        },
    )?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// The footer lines a pack of `content` shows as notes: the report's own, plus the
/// partial-view note of the snippet or outline view.
pub(crate) fn pack_notes(report: &SearchReport, content: crate::PackContent) -> Vec<String> {
    let view = match content {
        crate::PackContent::Full => Format::Pack,
        crate::PackContent::Snippets => Format::Snippets,
        crate::PackContent::Outline => Format::Outline,
    };
    report_footer_segments(report, &view)
}

/// Writes `outlines` (one per result in `report`) and the report footer.
///
/// # Errors
///
/// Returns write failures.
pub(crate) fn print_outline_report(
    writer: &mut impl Write,
    report: &SearchReport,
    outlines: &[super::outline::OutlinedResult],
    no_headers: bool,
) -> Result<()> {
    super::outline::print_outline_results(writer, outlines, no_headers)?;
    print_report_footer(writer, report, &Format::Outline)
}

fn print_report_footer(
    writer: &mut impl Write,
    report: &SearchReport,
    format: &Format,
) -> Result<()> {
    let segments = report_footer_segments(report, format);
    if segments.is_empty() {
        return Ok(());
    }
    writeln!(writer, "\n--")?;
    for segment in segments {
        writeln!(writer, "{segment}")?;
    }
    Ok(())
}

/// Footer lines for a non-empty report: suppressed content, skipped discovery, and partial views.
fn report_footer_segments(report: &SearchReport, format: &Format) -> Vec<String> {
    let mut segments = Vec::new();
    if report.results.is_empty() {
        return segments;
    }
    let suppressed_total = report.stats.suppressed_too_large
        + report.stats.suppressed_binary
        + report.stats.suppressed_secret_like;
    if suppressed_total > 0 {
        segments.push(format!(
            "suppressed too_large={} binary={} secret_like={}",
            report.stats.suppressed_too_large,
            report.stats.suppressed_binary,
            report.stats.suppressed_secret_like
        ));
    }
    if report.stats.hidden_skipped > 0
        || report.stats.ignore_skipped > 0
        || report.stats.max_depth_skipped > 0
        || report.stats.root_boundary_excluded > 0
    {
        segments.push(format!(
            "discovery hidden_skipped={} ignore_skipped={} max_depth_skipped={} root_boundary_excluded={}",
            report.stats.hidden_skipped,
            report.stats.ignore_skipped,
            report.stats.max_depth_skipped,
            report.stats.root_boundary_excluded
        ));
    }
    match format {
        Format::Matches => segments.push("output is partial: match-coordinate view".to_string()),
        Format::Snippets => segments.push("output is partial: contextual snippet view".to_string()),
        Format::Hunks => segments.push("output is partial: matching-hunks view".to_string()),
        Format::Outline => {
            segments.push("output is partial: definition signatures only".to_string());
        },
        Format::Summary
        | Format::Diagnostics
        | Format::Markdown
        | Format::Json
        | Format::Xml
        | Format::Pack
        | Format::Paths
        | Format::Cat
        | Format::Find => {},
    }
    segments
}
