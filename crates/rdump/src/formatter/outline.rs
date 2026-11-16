//! `--format outline`: each result's definition signatures, one line per definition.

use anyhow::Result;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use crate::formatter::shared::{display_path_text, escape_human_text};
use crate::predicates::code_aware::outline::{FileOutline, OutlineSettings, outline_result};
use crate::{SearchReport, SemanticSkipReason};

/// A result's path with its outline.
#[derive(Debug, Clone)]
pub(crate) struct OutlinedResult {
    /// Path shown for the result.
    pub(crate) path: PathBuf,
    /// The result's definitions.
    pub(crate) outline: FileOutline,
}

/// Outlines every result in `report`, reading nothing again: each outline is parsed
/// from the result's loaded content.
///
/// # Errors
///
/// Returns an outline error (a strict semantic mode rejecting a parse, or a definition
/// query that does not compile).
pub(crate) fn outline_report(
    report: &SearchReport,
    settings: &OutlineSettings,
) -> Result<Vec<OutlinedResult>> {
    let backend: Arc<dyn crate::backend::SearchBackend> =
        Arc::new(crate::backend::RealFsSearchBackend);
    report
        .results
        .iter()
        .map(|result| {
            Ok(OutlinedResult {
                path: result.path.clone(),
                outline: outline_result(result, Arc::clone(&backend), settings)?,
            })
        })
        .collect()
}

/// Writes `outlined` results: a `File:` header per result (unless `no_headers`), then
/// `L<start>-<end>  <kind>  <signature>` per definition. Without headers each line is
/// `<path>\tL<start>-<end>\t<kind>\t<signature>`. Signatures are file text, so terminal
/// controls in them are escaped.
///
/// # Errors
///
/// Returns write failures.
pub(crate) fn print_outline_results(
    writer: &mut impl Write,
    outlined: &[OutlinedResult],
    no_headers: bool,
) -> Result<()> {
    for (index, item) in outlined.iter().enumerate() {
        let path = display_path_text(&item.path);
        if !no_headers {
            if index > 0 {
                writeln!(writer, "\n---\n")?;
            }
            writeln!(writer, "File: {path}")?;
            writeln!(writer, "---")?;
            if item.outline.definitions.is_empty() {
                writeln!(writer, "{}", empty_outline_notice(&item.outline))?;
            }
        }
        for definition in &item.outline.definitions {
            let lines = format!("L{}-{}", definition.start_line, definition.end_line);
            let kind = escape_human_text(&definition.kind);
            let mut signature = escape_human_text(&definition.signature);
            if definition.signature_truncated {
                signature.push_str(" …");
            }
            if no_headers {
                writeln!(writer, "{path}\t{lines}\t{kind}\t{signature}")?;
            } else {
                writeln!(writer, "{lines}  {kind}  {signature}")?;
            }
        }
        if !no_headers && item.outline.truncated {
            writeln!(writer, "[outline truncated]")?;
        }
    }
    Ok(())
}

/// The line shown under a result whose outline lists nothing.
fn empty_outline_notice(outline: &FileOutline) -> String {
    match outline.skip_reasons.first() {
        Some(SemanticSkipReason::UnsupportedLanguage) => {
            "[no outline: language not supported]".to_string()
        },
        Some(SemanticSkipReason::ContentUnavailable) => {
            "[no outline: content withheld]".to_string()
        },
        Some(SemanticSkipReason::BudgetExhausted) => {
            "[no outline: stopped at its time budget]".to_string()
        },
        Some(SemanticSkipReason::ParseFailed) => "[no outline: parse failed]".to_string(),
        None => "[no definitions]".to_string(),
    }
}
