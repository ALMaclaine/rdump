//! Rendering helpers shared by the raw and report formatters.

use anyhow::{Result, anyhow};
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

/// Longest line (in bytes) that is syntax-highlighted.
///
/// syntect's regex-driven highlighter is superlinear in line length on untrusted input (a
/// single 20 KB string literal took about 6 s), so content containing a longer line is
/// rendered without color. Real source lines are far shorter; minified bundles are not.
pub(crate) const HIGHLIGHT_MAX_LINE_BYTES: usize = 4 * 1024;

/// Largest content (in bytes) that is syntax-highlighted in one call.
///
/// Highlighting runs at roughly a few MB/s on ordinary source, so 1 MiB keeps one file's
/// color pass well under a second while covering all but generated files, which are
/// rendered without color.
pub(crate) const HIGHLIGHT_MAX_CONTENT_BYTES: usize = 1024 * 1024;

/// Whether `content` is small and regular enough to syntax-highlight within budget.
pub(crate) fn highlighting_is_bounded(content: &str) -> bool {
    content.len() <= HIGHLIGHT_MAX_CONTENT_BYTES
        && content
            .split('\n')
            .all(|line| line.len() <= HIGHLIGHT_MAX_LINE_BYTES)
}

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
    if style.use_color && highlighting_is_bounded(content) {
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
///
/// Notes often name files from the searched tree, so terminal control characters are
/// escaped (Rust-OE INPUT-2): a file name cannot retitle, clear, or rewrite the terminal.
pub(crate) fn report_stderr_note(note: std::fmt::Arguments<'_>) {
    let text = escape_terminal_controls(&note.to_string());
    let mut stderr = io::stderr().lock();
    drop(writeln!(stderr, "{text}"));
}

/// Whether `ch` reorders or breaks displayed text without being a control character: the
/// Unicode `Bidi_Control` set (an embedded U+202E RIGHT-TO-LEFT OVERRIDE shows `txt.exe` as
/// `exe.txt`) and the line/paragraph separators U+2028/U+2029.
pub(crate) const fn is_display_spoofing(ch: char) -> bool {
    matches!(
        ch,
        '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// Escapes terminal control characters other than newline and tab, and display-spoofing
/// characters ([`is_display_spoofing`]), as `\u{..}`, for diagnostics that may embed
/// untrusted names but legitimately span lines.
pub(crate) fn escape_terminal_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if (ch.is_control() && ch != '\n' && ch != '\t') || is_display_spoofing(ch) {
            // Writing to a String cannot fail.
            let _infallible = write!(out, "\\u{{{:x}}}", u32::from(ch));
        } else {
            out.push(ch);
        }
    }
    out
}

/// Replaces terminal control characters in untrusted content with `?` while keeping every
/// byte offset valid: each byte of a hostile character becomes `?` (a C0 control or DEL is
/// one, a C1 control two, a display-spoofing character such as U+202E three). Tab, newline,
/// and a carriage return that ends a `\r\n` line are kept; a lone carriage return (which
/// lets a later part of the line overwrite an earlier one) is replaced.
///
/// Used for human output on a terminal, where an embedded `ESC ]0;…` or `ESC [2J` would
/// otherwise retitle or clear the user's terminal (Rust-OE INPUT-2).
pub(crate) fn neutralize_terminal_controls(text: &str) -> std::borrow::Cow<'_, str> {
    let is_hostile = |ch: char, next: Option<char>| match ch {
        '\t' | '\n' => false,
        '\r' => next != Some('\n'),
        ch => ch.is_control() || is_display_spoofing(ch),
    };
    let hostile_at = |(index, ch): (usize, char)| {
        let next = text
            .get(index + ch.len_utf8()..)
            .and_then(|rest| rest.chars().next());
        is_hostile(ch, next)
    };
    if !text.char_indices().any(hostile_at) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for (index, ch) in text.char_indices() {
        if hostile_at((index, ch)) {
            for _ in 0..ch.len_utf8() {
                out.push('?');
            }
        } else {
            out.push(ch);
        }
    }
    std::borrow::Cow::Owned(out)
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
            ch if ch.is_control() || is_display_spoofing(ch) => {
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
        let context_end = end_line.saturating_add(context_lines).min(lines.len() - 1);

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
        let context_end = end_line.saturating_add(context_lines).min(lines.len() - 1);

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
    let context_end = end_line
        .saturating_add(context_lines)
        .min(total_lines.saturating_sub(1));

    context_start..context_end + 1
}

pub(crate) fn print_highlighted_content(
    writer: &mut impl Write,
    content: &str,
    extension: &str,
    with_line_numbers: bool,
    start_line_number: usize,
) -> Result<()> {
    if !highlighting_is_bounded(content) {
        return print_plain_content(writer, content, with_line_numbers, start_line_number);
    }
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
    let fence = markdown_fence(content);
    writeln!(writer, "{fence}{}", markdown_info_string(extension))?;
    print_plain_content(writer, content, with_line_numbers, start_line_number)?;
    if !content.is_empty() && !content.ends_with('\n') && !content.ends_with('\r') {
        writeln!(writer)?;
    }
    writeln!(writer, "{fence}")?;
    Ok(())
}

/// A backtick fence longer than any backtick run in `text` (at least three), so the text
/// cannot close it.
pub(crate) fn markdown_fence(text: &str) -> String {
    let longest_run = text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(longest_run.max(2) + 1)
}

/// `extension` reduced to plain characters (`[A-Za-z0-9_+-]`): an info string containing a
/// backtick is not a fence in CommonMark, and other characters could start a new line.
pub(crate) fn markdown_info_string(extension: &str) -> String {
    extension
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '+' | '-'))
        .collect()
}

/// `ls -l`-style permission string; Unix only (other platforms report read-only state in
/// `backend_metadata_from_std` instead).
#[cfg(unix)]
pub(crate) fn format_mode(mode: u32) -> String {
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

/// Formats a modification time given as Unix milliseconds for `--format find`, or `None` when
/// it is outside the representable range (years beyond ±9999).
///
/// The output matches what rdump printed with chrono: `local` is `%b %d %H:%M` in the system
/// time zone, `utc` is `%Y-%m-%d %H:%M:%S UTC`, `iso` is RFC 3339 in the system time zone with
/// milliseconds only when non-zero and the offset rounded to whole minutes, and `unix` is whole
/// seconds rounded down. Years outside 0-9999 carry an explicit sign.
pub(crate) fn format_unix_millis(millis: i64, format: TimeFormat) -> Option<String> {
    format_unix_millis_in(millis, format, &jiff::tz::TimeZone::system())
}

/// [`format_unix_millis`] with `local` as the local time zone.
fn format_unix_millis_in(
    millis: i64,
    format: TimeFormat,
    local: &jiff::tz::TimeZone,
) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let timestamp = jiff::Timestamp::from_millisecond(millis).ok()?;
    let zone = if matches!(format, TimeFormat::Utc) {
        jiff::tz::TimeZone::UTC
    } else {
        local.clone()
    };
    let zoned = timestamp.to_zoned(zone);
    let year = i32::from(zoned.year());
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{year:+05}")
    };
    let (month, day) = (zoned.month(), zoned.day());
    let (hour, minute, second) = (zoned.hour(), zoned.minute(), zoned.second());
    Some(match format {
        TimeFormat::Local => {
            let name = usize::try_from(month - 1)
                .ok()
                .and_then(|index| MONTHS.get(index))?;
            format!("{name} {day:02} {hour:02}:{minute:02}")
        },
        TimeFormat::Utc => {
            format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
        },
        TimeFormat::Iso => {
            let millisecond = millis.rem_euclid(1000);
            let fraction = if millisecond == 0 {
                String::new()
            } else {
                format!(".{millisecond:03}")
            };
            let offset = zoned.offset().seconds();
            let sign = if offset < 0 { '-' } else { '+' };
            let minutes = (offset.unsigned_abs() + 30) / 60;
            format!(
                "{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{fraction}{sign}{:02}:{:02}",
                minutes / 60,
                minutes % 60
            )
        },
        TimeFormat::Unix => millis.div_euclid(1000).to_string(),
    })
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

#[cfg(test)]
mod bounds_tests {
    use super::{
        ContentStyle, HIGHLIGHT_MAX_CONTENT_BYTES, HIGHLIGHT_MAX_LINE_BYTES, escape_human_text,
        escape_terminal_controls, get_contextual_line_ranges_from_matches, highlighting_is_bounded,
        neutralize_terminal_controls, print_content_with_style, print_highlighted_content,
        snippet_range_for_match,
    };
    use std::time::{Duration, Instant};

    fn render(content: &str, use_color: bool) -> String {
        let mut out = Vec::new();
        print_content_with_style(
            &mut out,
            content,
            "rs",
            ContentStyle {
                with_line_numbers: false,
                use_color,
            },
            0,
        )
        .unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn small_content_is_highlighted() {
        let rendered = render("fn main() {}\n", true);
        assert!(rendered.contains("\x1b["), "colored: {rendered:?}");
        let mut direct = Vec::new();
        print_highlighted_content(&mut direct, "fn main() {}\n", "rs", false, 0).unwrap();
        assert!(String::from_utf8(direct).unwrap().contains("\x1b["));
    }

    #[test]
    fn content_bound_accepts_the_limit_and_rejects_one_more_byte() {
        let line = format!("{}\n", "a".repeat(63));
        let at_limit = line.repeat(HIGHLIGHT_MAX_CONTENT_BYTES / line.len());
        assert_eq!(at_limit.len(), HIGHLIGHT_MAX_CONTENT_BYTES);
        assert!(highlighting_is_bounded(&at_limit));
        assert!(!highlighting_is_bounded(&format!("{at_limit}b")));
    }

    #[test]
    fn oversized_content_with_short_lines_renders_plain() {
        let content = "let x = 1;\n".repeat(HIGHLIGHT_MAX_CONTENT_BYTES / 11 + 1);
        assert!(content.len() > HIGHLIGHT_MAX_CONTENT_BYTES);
        assert_eq!(render(&content, true), content, "rendered without escapes");
    }

    #[test]
    fn terminal_controls_are_neutralized_without_moving_offsets() {
        let hostile = "a\u{1b}]0;PWNED\u{7}\u{1b}[2J\u{9b}b\tc\r\n";
        let safe = neutralize_terminal_controls(hostile);
        assert_eq!(safe.len(), hostile.len(), "byte offsets stay valid");
        assert!(
            !safe
                .chars()
                .any(|ch| ch.is_control() && !"\t\r\n".contains(ch))
        );
        assert_eq!(safe, "a?]0;PWNED??[2J??b\tc\r\n");
        // Display-spoofing characters and a lone carriage return are replaced byte for byte.
        let spoof = "x\u{202e}txt.exe\u{2028}y\rz";
        let spoof_safe = neutralize_terminal_controls(spoof);
        assert_eq!(spoof_safe.len(), spoof.len());
        assert_eq!(spoof_safe, "x???txt.exe???y?z");
        assert!(matches!(
            neutralize_terminal_controls("plain\n"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn stderr_text_escapes_controls_but_keeps_lines() {
        assert_eq!(
            escape_terminal_controls("x\u{1b}]0;T\u{7}.txt\n  --> 1:1"),
            "x\\u{1b}]0;T\\u{7}.txt\n  --> 1:1"
        );
    }

    /// Fifth-pass audit: a file named `c\u{202e}txt.exe` displayed as `cexe.txt`.
    #[test]
    fn names_escape_bidi_and_line_separators() {
        assert_eq!(
            escape_human_text("c\u{202e}txt.exe\u{2028}\u{2066}"),
            "c\\u{202e}txt.exe\\u{2028}\\u{2066}"
        );
        assert_eq!(
            escape_terminal_controls("c\u{202e}txt.exe\n"),
            "c\\u{202e}txt.exe\n"
        );
        assert_eq!(escape_human_text("plain é name"), "plain é name");
    }

    fn matched(line: usize) -> crate::Match {
        crate::Match {
            start_line: line,
            end_line: line,
            start_column: 0,
            end_column: 1,
            byte_range: 0..1,
            text: String::from("x"),
        }
    }

    #[test]
    fn huge_context_clamps_to_the_file_instead_of_overflowing() {
        let lines = ["a", "b", "c", "d"];
        assert_eq!(
            get_contextual_line_ranges_from_matches(&[matched(2)], &lines, usize::MAX),
            vec![0..4]
        );
        assert_eq!(snippet_range_for_match(&matched(2), 4, usize::MAX), 0..4);
        assert_eq!(snippet_range_for_match(&matched(2), 4, 1), 0..3);
    }

    #[test]
    fn highlight_bound_rejects_long_lines_only() {
        let at_limit = "a".repeat(HIGHLIGHT_MAX_LINE_BYTES);
        assert!(highlighting_is_bounded(&format!("{at_limit}\nshort\n")));
        let over = "a".repeat(HIGHLIGHT_MAX_LINE_BYTES + 1);
        assert!(!highlighting_is_bounded(&format!("short\n{over}\n")));
    }

    #[test]
    fn long_single_line_renders_promptly_and_uncolored() {
        let content = format!("const s = \"{}\";\n", "x".repeat(200 * 1024));
        let mut out = Vec::new();
        let started = Instant::now();
        print_highlighted_content(&mut out, &content, "js", false, 0).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "took {:?}",
            started.elapsed()
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            content,
            "rendered without escapes"
        );
    }
}

#[cfg(test)]
mod markdown_fence_tests {
    use super::print_markdown_fenced_content;

    fn fenced(content: &str, extension: &str) -> String {
        let mut out = Vec::new();
        print_markdown_fenced_content(&mut out, content, extension, false, 0).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn file_text_cannot_close_its_markdown_fence() {
        let out = fenced("a\n```\n# injected heading\n", "rs");
        let fence = out.lines().next().unwrap().trim_end_matches("rs");
        assert!(
            fence.len() > 3,
            "fence must outgrow the text's backtick run: {out}"
        );
        assert_eq!(out.lines().last(), Some(fence), "{out}");
        assert_eq!(out.matches(fence).count(), 2, "{out}");
    }

    #[test]
    fn an_extension_cannot_break_its_fence_info_string() {
        let out = fenced("x\n", "r`s x");
        assert_eq!(out.lines().next(), Some("```rsx"), "{out}");
    }
}

#[cfg(test)]
mod time_format_tests {
    use super::format_unix_millis_in;
    use crate::TimeFormat;
    use jiff::tz::TimeZone;

    fn all(millis: i64, local: &TimeZone) -> [Option<String>; 4] {
        [
            TimeFormat::Local,
            TimeFormat::Utc,
            TimeFormat::Iso,
            TimeFormat::Unix,
        ]
        .map(|format| format_unix_millis_in(millis, format, local))
    }

    fn some(texts: [&str; 4]) -> [Option<String>; 4] {
        texts.map(|text| Some(text.to_string()))
    }

    fn new_york() -> TimeZone {
        TimeZone::get("America/New_York").unwrap()
    }

    #[test]
    fn every_format_matches_the_chrono_output() {
        // 2024-03-10T07:00:00.123Z, the first second of EDT in New York.
        assert_eq!(
            all(1_710_054_000_123, &TimeZone::UTC),
            some([
                "Mar 10 07:00",
                "2024-03-10 07:00:00 UTC",
                "2024-03-10T07:00:00.123+00:00",
                "1710054000",
            ])
        );
        assert_eq!(
            all(1_710_054_000_000, &new_york()),
            some([
                "Mar 10 03:00",
                "2024-03-10 07:00:00 UTC",
                "2024-03-10T03:00:00-04:00",
                "1710054000",
            ])
        );
        // One millisecond earlier is still EST.
        assert_eq!(
            format_unix_millis_in(1_710_053_999_999, TimeFormat::Iso, &new_york()).as_deref(),
            Some("2024-03-10T01:59:59.999-05:00")
        );
    }

    #[test]
    fn times_before_the_epoch_round_down_to_whole_seconds() {
        assert_eq!(
            all(-1, &TimeZone::UTC),
            some([
                "Dec 31 23:59",
                "1969-12-31 23:59:59 UTC",
                "1969-12-31T23:59:59.999+00:00",
                "-1",
            ])
        );
        assert_eq!(
            format_unix_millis_in(-1_000, TimeFormat::Unix, &TimeZone::UTC).as_deref(),
            Some("-1")
        );
        assert_eq!(
            format_unix_millis_in(-1_001, TimeFormat::Unix, &TimeZone::UTC).as_deref(),
            Some("-2")
        );
    }

    #[test]
    fn a_local_mean_time_offset_is_rounded_to_whole_minutes() {
        // New York kept local mean time (-04:56:02) until 1883.
        assert_eq!(
            all(-3_786_782_400_000, &new_york()),
            some([
                "Jan 01 07:03",
                "1850-01-01 12:00:00 UTC",
                "1850-01-01T07:03:58-04:56",
                "-3786782400",
            ])
        );
    }

    #[test]
    fn years_are_padded_and_signed_like_chrono() {
        // 0500-01-01T00:00:00Z and -0001-01-01T00:00:00Z.
        assert_eq!(
            format_unix_millis_in(-46_388_678_400_000, TimeFormat::Utc, &TimeZone::UTC).as_deref(),
            Some("0500-01-01 00:00:00 UTC")
        );
        assert_eq!(
            format_unix_millis_in(-62_198_755_200_000, TimeFormat::Iso, &TimeZone::UTC).as_deref(),
            Some("-0001-01-01T00:00:00+00:00")
        );
    }

    #[test]
    fn times_outside_the_representable_range_are_not_formatted() {
        // 9999-06-01 is representable; 10000-01-01 is not (chrono printed `+10000-…`).
        assert_eq!(
            format_unix_millis_in(253_383_811_200_000, TimeFormat::Utc, &TimeZone::UTC).as_deref(),
            Some("9999-06-01 00:00:00 UTC")
        );
        assert_eq!(
            all(253_402_300_800_000, &TimeZone::UTC),
            [None, None, None, None]
        );
        assert_eq!(all(i64::MIN, &TimeZone::UTC), [None, None, None, None]);
    }
}
