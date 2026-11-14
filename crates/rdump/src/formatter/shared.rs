//! Rendering helpers shared by the raw and report formatters.

use anyhow::{Result, anyhow};
use chrono::{DateTime, Local, Utc};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::ops::Range as StdRange;
use std::path::Path;
use std::sync::LazyLock;
use syntect::easy::HighlightLines;
use syntect::highlighting::{Style, ThemeSet};
use syntect::parsing::SyntaxSet;
use syntect::util::{LinesWithEndings, as_24_bit_terminal_escaped};
use tree_sitter::Range;

use crate::{ContentState, SearchResult, TimeFormat};

pub(crate) static SYNTAX_SET: LazyLock<SyntaxSet> =
    LazyLock::new(SyntaxSet::load_defaults_newlines);
pub(crate) static THEME_SET: LazyLock<ThemeSet> = LazyLock::new(ThemeSet::load_defaults);

/// How file content is decorated when rendered.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ContentStyle {
    /// Prefix each line with its 1-based line number.
    pub(crate) with_line_numbers: bool,
    /// Emit 24-bit ANSI syntax highlighting.
    pub(crate) use_color: bool,
}

/// Writes `content` with the selected style; `start_line_number` is the 0-based
/// line index of the first line, used for line-number prefixes.
pub(crate) fn print_content_with_style(
    writer: &mut impl Write,
    content: &str,
    extension: &str,
    style: ContentStyle,
    start_line_number: usize,
) -> Result<()> {
    if style.use_color {
        print_highlighted_content(
            writer,
            content,
            extension,
            style.with_line_numbers,
            start_line_number,
        )
    } else {
        print_plain_content(writer, content, style.with_line_numbers, start_line_number)
    }
}

/// Reports a best-effort human diagnostic (for example a skipped file) on stderr.
///
/// Rust-OE CLI-1: stdout write failures propagate as errors; a failure to write this
/// advisory stderr note has nowhere else to be reported and must not abort output,
/// so it is explicitly discarded.
pub(crate) fn report_stderr_note(note: std::fmt::Arguments<'_>) {
    let mut stderr = io::stderr().lock();
    drop(writeln!(stderr, "{note}"));
}

pub(crate) fn content_notice(result: &SearchResult) -> String {
    match &result.content_state {
        ContentState::Loaded => String::new(),
        ContentState::LoadedLossy => "[content decoded with lossy UTF-8 replacement]".to_string(),
        ContentState::Skipped { reason } => format!("[content unavailable: {}]", reason.as_str()),
    }
}

pub(crate) fn escape_human_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                // Writing to a String cannot fail.
                let _infallible = write!(out, "\\u{{{:x}}}", u32::from(ch));
            },
            ch => out.push(ch),
        }
    }
    out
}

pub(crate) fn display_path_text(path: &Path) -> String {
    escape_human_text(&path.display().to_string())
}

pub(crate) fn content_state_label(state: &ContentState) -> String {
    match state {
        ContentState::Loaded => "loaded".to_string(),
        ContentState::LoadedLossy => "loaded_lossy".to_string(),
        ContentState::Skipped { reason } => format!("skipped:{}", reason.as_str()),
    }
}

pub(crate) fn get_contextual_line_ranges(
    hunks: &[Range],
    lines: &[&str],
    context_lines: usize,
) -> Vec<StdRange<usize>> {
    if hunks.is_empty() || lines.is_empty() {
        return vec![];
    }

    let mut line_ranges = Vec::new();
    for hunk in hunks {
        let start_line = hunk.start_point.row;
        let end_line = hunk.end_point.row;

        let context_start = start_line.saturating_sub(context_lines);
        let context_end = (end_line + context_lines).min(lines.len() - 1);

        if context_end >= context_start {
            line_ranges.push(context_start..context_end + 1);
        }
    }

    merge_line_ranges(line_ranges)
}

pub(crate) fn get_contextual_line_ranges_from_matches(
    matches: &[crate::Match],
    lines: &[&str],
    context_lines: usize,
) -> Vec<StdRange<usize>> {
    if matches.is_empty() || lines.is_empty() {
        return vec![];
    }

    let mut line_ranges = Vec::new();
    for matched in matches {
        let start_line = matched.start_line.saturating_sub(1);
        let end_line = matched.end_line.saturating_sub(1);

        let context_start = start_line.saturating_sub(context_lines);
        let context_end = (end_line + context_lines).min(lines.len() - 1);

        if context_end >= context_start {
            line_ranges.push(context_start..context_end + 1);
        }
    }

    merge_line_ranges(line_ranges)
}

pub(crate) fn snippet_range_for_match(
    matched: &crate::Match,
    total_lines: usize,
    context_lines: usize,
) -> StdRange<usize> {
    let start_line = matched.start_line.saturating_sub(1);
    let end_line = matched.end_line.saturating_sub(1);

    let context_start = start_line.saturating_sub(context_lines);
    let context_end = (end_line + context_lines).min(total_lines.saturating_sub(1));

    context_start..context_end + 1
}

pub(crate) fn print_highlighted_content(
    writer: &mut impl Write,
    content: &str,
    extension: &str,
    with_line_numbers: bool,
    start_line_number: usize,
) -> Result<()> {
    let syntax = SYNTAX_SET
        .find_syntax_by_extension(extension)
        .unwrap_or_else(|| SYNTAX_SET.find_syntax_plain_text());

    let theme = THEME_SET
        .themes
        .get("base16-ocean.dark")
        .ok_or_else(|| anyhow!("built-in syntax theme base16-ocean.dark is missing"))?;
    let mut highlighter = HighlightLines::new(syntax, theme);

    for (i, line) in LinesWithEndings::from(content).enumerate() {
        if with_line_numbers {
            write!(writer, "{: >5} | ", start_line_number + i + 1)?;
        }
        let ranges: Vec<(Style, &str)> = highlighter.highlight_line(line, &SYNTAX_SET)?;
        let escaped = as_24_bit_terminal_escaped(&ranges[..], false);
        write!(writer, "{escaped}")?;
    }
    write!(writer, "\x1b[0m")?;
    Ok(())
}

pub(crate) fn print_plain_content(
    writer: &mut impl Write,
    content: &str,
    with_line_numbers: bool,
    start_line_number: usize,
) -> Result<()> {
    for (i, line) in LinesWithEndings::from(content).enumerate() {
        if with_line_numbers {
            write!(writer, "{: >5} | {}", start_line_number + i + 1, line)?;
        } else {
            write!(writer, "{line}")?;
        }
    }
    Ok(())
}

pub(crate) fn print_markdown_fenced_content(
    writer: &mut impl Write,
    content: &str,
    extension: &str,
    with_line_numbers: bool,
    start_line_number: usize,
) -> Result<()> {
    writeln!(writer, "```{extension}")?;
    print_plain_content(writer, content, with_line_numbers, start_line_number)?;
    if !content.is_empty() && !content.ends_with('\n') && !content.ends_with('\r') {
        writeln!(writer)?;
    }
    writeln!(writer, "```")?;
    Ok(())
}

pub(crate) fn format_mode(mode: u32) -> String {
    #[cfg(unix)]
    {
        let user_r = if mode & 0o400 != 0 { 'r' } else { '-' };
        let user_w = if mode & 0o200 != 0 { 'w' } else { '-' };
        let user_x = if mode & 0o100 != 0 { 'x' } else { '-' };
        let group_r = if mode & 0o040 != 0 { 'r' } else { '-' };
        let group_w = if mode & 0o020 != 0 { 'w' } else { '-' };
        let group_x = if mode & 0o010 != 0 { 'x' } else { '-' };
        let other_r = if mode & 0o004 != 0 { 'r' } else { '-' };
        let other_w = if mode & 0o002 != 0 { 'w' } else { '-' };
        let other_x = if mode & 0o001 != 0 { 'x' } else { '-' };
        format!("-{user_r}{user_w}{user_x}{group_r}{group_w}{group_x}{other_r}{other_w}{other_x}")
    }
    #[cfg(not(unix))]
    {
        if mode & 0o200 != 0 {
            "-rw-------"
        } else {
            "-r--------"
        }
        .to_string()
    }
}

pub(crate) fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;

    if bytes >= GB {
        format!("{:.1}G", approx_f64(bytes) / approx_f64(GB))
    } else if bytes >= MB {
        format!("{:.1}M", approx_f64(bytes) / approx_f64(MB))
    } else if bytes >= KB {
        format!("{:.1}K", approx_f64(bytes) / approx_f64(KB))
    } else {
        format!("{bytes}B")
    }
}

/// Converts a byte count to `f64` for human-readable display.
///
/// Exact for values below 2^53 (identical to an `as` cast); larger values are
/// rounded, which is irrelevant for a one-decimal size label.
fn approx_f64(value: u64) -> f64 {
    let (high, low) = (value >> 32, value & 0xFFFF_FFFF);
    // Both halves fit in 32 bits by construction, so the fallbacks are unreachable.
    let high = f64::from(u32::try_from(high).unwrap_or(u32::MAX));
    let low = f64::from(u32::try_from(low).unwrap_or(u32::MAX));
    high * 4_294_967_296.0 + low
}

pub(crate) fn format_timestamp(timestamp: DateTime<Local>, format: TimeFormat) -> String {
    match format {
        TimeFormat::Local => timestamp.format("%b %d %H:%M").to_string(),
        TimeFormat::Utc => timestamp
            .with_timezone(&Utc)
            .format("%Y-%m-%d %H:%M:%S UTC")
            .to_string(),
        TimeFormat::Iso => timestamp.to_rfc3339(),
        TimeFormat::Unix => timestamp.timestamp().to_string(),
    }
}

fn merge_line_ranges(mut line_ranges: Vec<StdRange<usize>>) -> Vec<StdRange<usize>> {
    line_ranges.sort_by_key(|range| range.start);

    let mut merged_ranges = Vec::new();
    let mut iter = line_ranges.into_iter();
    if let Some(mut current) = iter.next() {
        for next in iter {
            if next.start <= current.end {
                current.end = current.end.max(next.end);
            } else {
                merged_ranges.push(current);
                current = next;
            }
        }
        merged_ranges.push(current);
    }

    merged_ranges
}
