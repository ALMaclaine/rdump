use anyhow::{Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use tree_sitter::Range;

/// A matched file and the tree-sitter ranges that matched inside it.
type MatchedFile = (PathBuf, Vec<Range>);

use crate::backend::{RealFsSearchBackend, SearchBackend};
use crate::formatter::shared::{
    ContentStyle, display_path_text, format_size, format_timestamp, get_contextual_line_ranges,
    print_content_with_style, print_markdown_fenced_content, print_plain_content,
    report_stderr_note,
};
use crate::limits::{BINARY_SNIFF_BYTES, MAX_FILE_SIZE, is_probably_binary, maybe_contains_secret};
use crate::{Format, TimeFormat};

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct FileOutput {
    path: String,
    content: String,
}

/// Renders matched files by re-reading their content from the real filesystem.
///
/// `context_lines` applies to [`Format::Hunks`]; `time_format` to [`Format::Find`].
/// Files that are too large, binary, or look secret-bearing are skipped with a note
/// on stderr.
///
/// # Errors
/// Returns an error for a format this renderer does not support (summary,
/// diagnostics, matches, snippets), an unreadable file, or a failed write to
/// `writer` (Rust-OE CLI-1).
#[expect(
    clippy::too_many_arguments,
    reason = "published 0.1.x API; the signature is kept for compatibility"
)]
pub fn print_output(
    writer: &mut impl Write,
    matching_files: &[MatchedFile],
    format: &Format,
    with_line_numbers: bool,
    no_headers: bool,
    use_color: bool,
    context_lines: usize,
    time_format: TimeFormat,
) -> Result<()> {
    print_output_with_backend(
        &RealFsSearchBackend,
        writer,
        matching_files,
        format,
        with_line_numbers,
        no_headers,
        use_color,
        context_lines,
        time_format,
    )
}

/// Like [`print_output`], but reads file metadata and content through `backend`.
///
/// # Errors
/// Same as [`print_output`].
#[expect(
    clippy::too_many_arguments,
    reason = "published 0.1.x API; the signature is kept for compatibility"
)]
pub fn print_output_with_backend(
    backend: &dyn SearchBackend,
    writer: &mut impl Write,
    matching_files: &[MatchedFile],
    format: &Format,
    with_line_numbers: bool,
    no_headers: bool,
    use_color: bool,
    context_lines: usize,
    time_format: TimeFormat,
) -> Result<()> {
    let style = ContentStyle {
        with_line_numbers,
        use_color,
    };
    match format {
        Format::Find => print_find_format(backend, writer, matching_files, time_format)?,
        Format::Paths => print_paths_format(writer, matching_files)?,
        Format::Json => print_json_format(backend, writer, matching_files)?,
        Format::Cat => print_cat_format(backend, writer, matching_files, style)?,
        Format::Markdown => print_markdown_format(
            backend,
            writer,
            matching_files,
            with_line_numbers,
            !no_headers,
        )?,
        Format::Hunks => print_hunks_format(
            backend,
            writer,
            matching_files,
            HunkLayout {
                style,
                with_headers: !no_headers,
                context_lines,
            },
        )?,
        other @ (Format::Summary | Format::Diagnostics | Format::Matches | Format::Snippets) => {
            anyhow::bail!("raw formatter does not support format {:?}", other)
        },
    }
    Ok(())
}

/// Reads `path` under the same content policy as [`crate::content`]: the size limit is
/// checked against metadata and again against the bytes read (a backend may return more than
/// it reported), and only the first [`BINARY_SNIFF_BYTES`] bytes decide whether it is binary.
fn read_file_content(backend: &dyn SearchBackend, path: &Path) -> Result<Option<String>> {
    let metadata = backend
        .stat(path)
        .with_context(|| format!("Failed to read metadata for {}", path.display()))?;

    let too_large = || {
        report_stderr_note(format_args!(
            "Skipping {} (exceeds max file size of {} bytes)",
            path.display(),
            MAX_FILE_SIZE
        ));
        Ok(None)
    };
    if metadata.size_bytes > MAX_FILE_SIZE {
        return too_large();
    }

    let bytes = backend
        .read_bytes(path)
        .with_context(|| format!("Failed to read file {}", path.display()))?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_FILE_SIZE) {
        return too_large();
    }

    if is_probably_binary(bytes.get(..BINARY_SNIFF_BYTES).unwrap_or(&bytes)) {
        report_stderr_note(format_args!("Skipping binary file {}", path.display()));
        return Ok(None);
    }

    let content = String::from_utf8_lossy(&bytes).into_owned();

    if maybe_contains_secret(&content) {
        report_stderr_note(format_args!(
            "Skipping possible secret-containing file {}",
            path.display()
        ));
        return Ok(None);
    }

    Ok(Some(content))
}

fn print_markdown_format(
    backend: &dyn SearchBackend,
    writer: &mut impl Write,
    matching_files: &[MatchedFile],
    with_line_numbers: bool,
    with_headers: bool,
) -> Result<()> {
    for (index, (path, _)) in matching_files.iter().enumerate() {
        if with_headers {
            if index > 0 {
                writeln!(writer, "\n---\n")?;
            }
            writeln!(writer, "File: {}", display_path_text(path))?;
            writeln!(writer, "---")?;
        }
        let Some(content) = read_file_content(backend, path)? else {
            continue;
        };
        let extension = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        print_markdown_fenced_content(writer, &content, extension, with_line_numbers, 0)?;
    }
    Ok(())
}

fn print_cat_format(
    backend: &dyn SearchBackend,
    writer: &mut impl Write,
    matching_files: &[MatchedFile],
    style: ContentStyle,
) -> Result<()> {
    for (path, _) in matching_files {
        let Some(content) = read_file_content(backend, path)? else {
            continue;
        };
        if style.use_color {
            print_content_with_style(
                writer,
                &content,
                path.extension().and_then(|s| s.to_str()).unwrap_or(""),
                style,
                0,
            )?;
        } else {
            print_plain_content(writer, &content, style.with_line_numbers, 0)?;
        }
    }
    Ok(())
}

fn print_json_format(
    backend: &dyn SearchBackend,
    writer: &mut impl Write,
    matching_files: &[MatchedFile],
) -> Result<()> {
    let mut outputs = Vec::new();
    for (path, _) in matching_files {
        let Some(content) = read_file_content(backend, path)
            .with_context(|| format!("Failed to read file for final output: {}", path.display()))?
        else {
            continue;
        };
        outputs.push(FileOutput {
            path: display_path_text(path),
            content,
        });
    }
    serde_json::to_writer_pretty(writer, &outputs)?;
    Ok(())
}

fn print_paths_format(writer: &mut impl Write, matching_files: &[MatchedFile]) -> Result<()> {
    for (path, _) in matching_files {
        writeln!(writer, "{}", display_path_text(path))?;
    }
    Ok(())
}

fn print_find_format(
    backend: &dyn SearchBackend,
    writer: &mut impl Write,
    matching_files: &[MatchedFile],
    time_format: TimeFormat,
) -> Result<()> {
    for (path, _) in matching_files {
        let metadata = backend
            .stat(path)
            .with_context(|| format!("Failed to read metadata for {}", path.display()))?;
        let size_str = format_size(metadata.size_bytes);
        let time_str = metadata
            .modified_unix_millis
            .and_then(|millis| chrono::TimeZone::timestamp_millis_opt(&Local, millis).single())
            .map(|modified| format_timestamp(modified, time_format))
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

/// Layout options for the hunks view.
#[derive(Debug, Clone, Copy)]
struct HunkLayout {
    style: ContentStyle,
    with_headers: bool,
    context_lines: usize,
}

fn print_hunks_format(
    backend: &dyn SearchBackend,
    writer: &mut impl Write,
    matching_files: &[MatchedFile],
    layout: HunkLayout,
) -> Result<()> {
    let HunkLayout {
        style,
        with_headers,
        context_lines,
    } = layout;
    for (index, (path, hunks)) in matching_files.iter().enumerate() {
        if with_headers {
            if index > 0 {
                writeln!(writer, "\n---\n")?;
            }
            writeln!(writer, "File: {}", display_path_text(path))?;
            writeln!(writer, "---")?;
        }
        let Some(content) = read_file_content(backend, path)? else {
            continue;
        };
        let extension = path.extension().and_then(|s| s.to_str()).unwrap_or("");

        if hunks.is_empty() {
            print_content_with_style(writer, &content, extension, style, 0)?;
        } else {
            let lines: Vec<&str> = syntect::util::LinesWithEndings::from(&content).collect();
            let line_ranges = get_contextual_line_ranges(hunks, &lines, context_lines);

            for (range_index, range) in line_ranges.iter().enumerate() {
                if range_index > 0 {
                    writeln!(writer, "...")?;
                }
                let hunk_content = lines
                    .get(range.clone())
                    .with_context(|| {
                        format!(
                            "internal error: hunk lines {range:?} exceed {} lines of {}",
                            lines.len(),
                            path.display()
                        )
                    })?
                    .join("");
                print_content_with_style(writer, &hunk_content, extension, style, range.start)?;
            }
        }
    }
    Ok(())
}
