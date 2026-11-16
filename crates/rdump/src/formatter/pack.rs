//! `--format pack`: one prompt-ready document built from a search.
//!
//! A pack is a summary (query, root, file count, bytes, estimated tokens, status), a
//! directory tree of the matched files, one document per result, the report's notes, and
//! optional instructions, in that order. It reuses the XML and Markdown pieces: XML packs
//! write each result with the same `<document>` writer as `--format xml`, so they are
//! well-formed for any file text, file name, query or instructions. Each document holds the
//! whole file, contextual snippets, or definition signatures ([`PackContent`]).
//!
//! `--token-budget` covers the whole pack. Every document is rendered once; the fixed parts
//! (summary, wrappers, notes, instructions) are measured with the largest values the
//! summary can hold, and each document is charged its own tree lines as if it shared no
//! directory with another. Kept documents therefore never push the pack past the budget,
//! except that the first document is always kept.

use anyhow::{Context as _, Result};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Component, Path};

use super::outline::OutlinedResult;
use super::shared::{display_path_text, escape_human_text};
use super::xml::{self, LanguageCache};
use crate::{PackContent, PackStyle, PackTree, SearchReport, SearchResult};

/// Largest `--pack-instructions` file read.
pub(crate) const MAX_PACK_INSTRUCTIONS_BYTES: u64 = 1024 * 1024;

/// Bytes of slack added to the measured fixed parts, covering wrapper text that only
/// appears once a document or tree line exists.
const FIXED_PART_SLACK_BYTES: usize = 64;

/// How a pack is laid out and what it says about its search.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PackOptions<'a> {
    /// XML or Markdown.
    pub(crate) style: PackStyle,
    /// What each document holds.
    pub(crate) content: PackContent,
    /// Which tree to include.
    pub(crate) tree: PackTree,
    /// Number the lines of full and snippet bodies.
    pub(crate) with_line_numbers: bool,
    /// Context lines around each match in snippet bodies.
    pub(crate) context_lines: usize,
    /// The query, shown in the summary when known.
    pub(crate) query: Option<&'a str>,
    /// The search root, shown in the summary when known.
    pub(crate) root: Option<&'a Path>,
    /// Text appended as instructions.
    pub(crate) instructions: Option<&'a str>,
}

/// The search status shown in a pack's summary.
#[derive(Debug, Clone)]
pub(crate) struct PackStatus {
    /// The `SearchStatus` name (`full_success`, `truncated_success`, ...).
    pub(crate) status: String,
    /// Why results are missing, when they are.
    pub(crate) truncation_reason: Option<String>,
    /// Results dropped before the plan was built (a budget cut), shown with any the
    /// plan itself does not write.
    pub(crate) files_omitted: usize,
}

impl PackStatus {
    /// The status of `report` as rendered, with no truncation.
    pub(crate) fn of_report(report: &SearchReport) -> Self {
        Self {
            status: status_label(report.status()),
            truncation_reason: None,
            files_omitted: 0,
        }
    }
}

/// The `snake_case` name of `status`.
pub(crate) fn status_label(status: rdump_contracts::SearchStatus) -> String {
    serde_json::to_value(status)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{status:?}"))
}

/// A result rendered as a pack document.
#[derive(Debug)]
struct RenderedDocument {
    /// The document as written, separators included.
    bytes: Vec<u8>,
    /// Bytes of the text the document holds.
    text_bytes: usize,
    /// Upper bound of the bytes the result adds to the tree.
    tree_bytes: usize,
}

/// A pack with every document rendered, ready to be cut to a budget and written.
#[derive(Debug)]
pub(crate) struct PackPlan<'a> {
    report: &'a SearchReport,
    options: PackOptions<'a>,
    documents: Vec<RenderedDocument>,
    notes: Vec<String>,
}

impl<'a> PackPlan<'a> {
    /// Renders every result of `report` as a document. `outlines` (one per result, in
    /// order) is required for [`PackContent::Outline`]; `notes` are the report's footer
    /// lines.
    ///
    /// # Errors
    ///
    /// Returns rendering failures, or an internal error when outline content is asked for
    /// without outlines.
    pub(crate) fn new(
        report: &'a SearchReport,
        outlines: Option<&[OutlinedResult]>,
        options: PackOptions<'a>,
        notes: Vec<String>,
    ) -> Result<Self> {
        let mut languages = LanguageCache::default();
        let mut documents = Vec::with_capacity(report.results.len());
        for (index, result) in report.results.iter().enumerate() {
            let body = match options.content {
                PackContent::Full => xml::full_body(result, options.with_line_numbers)?,
                PackContent::Snippets if result.content_available() => {
                    Some(super::report::snippet_body(
                        result,
                        options.with_line_numbers,
                        options.context_lines,
                    )?)
                },
                PackContent::Outline if result.content_available() => {
                    let outlined = outlines.and_then(|outlines| outlines.get(index)).context(
                        "internal error: outline pack content requires one outline per result",
                    )?;
                    Some(super::outline::outline_body(outlined))
                },
                PackContent::Snippets | PackContent::Outline => None,
            };
            let mut bytes = Vec::new();
            match options.style {
                PackStyle::Xml => xml::write_document(
                    &mut bytes,
                    index + 1,
                    result,
                    body.as_deref(),
                    &mut languages,
                )?,
                PackStyle::Markdown => {
                    write_markdown_document(
                        &mut bytes,
                        result,
                        body.as_deref(),
                        options.content,
                        &mut languages,
                    )?;
                },
            }
            documents.push(RenderedDocument {
                bytes,
                text_bytes: body.as_ref().map_or(0, String::len),
                tree_bytes: match options.tree {
                    PackTree::Matched => tree_cost_bytes(&result.path),
                    PackTree::None => 0,
                },
            });
        }
        Ok(Self {
            report,
            options,
            documents,
            notes,
        })
    }

    /// How many leading documents fit `budget` estimated tokens for the whole pack. The
    /// first document is always kept.
    ///
    /// # Errors
    ///
    /// Returns rendering failures of the fixed parts.
    pub(crate) fn kept_within(&self, budget: usize, status: &PackStatus) -> Result<usize> {
        let placeholder = Summary {
            files: usize::MAX,
            files_omitted: usize::MAX,
            bytes: usize::MAX,
            estimated_tokens: usize::MAX,
            status: if status.status.len() > "truncated_success".len() {
                status.status.clone()
            } else {
                "truncated_success".to_string()
            },
            truncation_reason: Some(
                match status.truncation_reason.as_deref() {
                    Some(reason) if reason.len() > crate::request::TOKEN_BUDGET_REASON.len() => {
                        reason
                    },
                    _ => crate::request::TOKEN_BUDGET_REASON,
                }
                .to_string(),
            ),
        };
        let fixed = self.render(0, &placeholder)?.len() + FIXED_PART_SLACK_BYTES;
        let fixed_tokens = crate::tokens::estimate_tokens_for_len(fixed);
        let budget = budget.saturating_sub(fixed_tokens);
        let mut tokens = 0usize;
        for (index, document) in self.documents.iter().enumerate() {
            let cost = crate::tokens::estimate_tokens_for_len(
                document.bytes.len().saturating_add(document.tree_bytes),
            );
            let next = tokens.saturating_add(cost);
            if index > 0 && next > budget {
                return Ok(index);
            }
            tokens = next;
        }
        Ok(self.documents.len())
    }

    /// Writes the pack with its first `kept` documents and returns the estimated tokens of
    /// everything written.
    ///
    /// # Errors
    ///
    /// Returns write failures.
    pub(crate) fn write(
        &self,
        writer: &mut impl Write,
        kept: usize,
        status: &PackStatus,
    ) -> Result<usize> {
        let kept = kept.min(self.documents.len());
        let bytes = self
            .documents
            .get(..kept)
            .unwrap_or_default()
            .iter()
            .map(|document| document.text_bytes)
            .sum();
        let mut summary = Summary {
            files: kept,
            files_omitted: status
                .files_omitted
                .saturating_add(self.documents.len() - kept),
            bytes,
            estimated_tokens: 0,
            status: status.status.clone(),
            truncation_reason: status.truncation_reason.clone(),
        };
        // The summary states the estimate of the whole pack, itself included: measure the
        // pack once with the estimate of the rest, then state the total.
        let first = self.render(kept, &summary)?;
        summary.estimated_tokens = crate::tokens::estimate_tokens_for_len(first.len());
        let rendered = self.render(kept, &summary)?;
        writer.write_all(&rendered)?;
        Ok(crate::tokens::estimate_tokens_for_len(rendered.len()))
    }

    /// The whole pack with the first `kept` documents and `summary`.
    fn render(&self, kept: usize, summary: &Summary) -> Result<Vec<u8>> {
        let kept_results = self.report.results.get(..kept).unwrap_or_default();
        let documents = self.documents.get(..kept).unwrap_or_default();
        let tree = match self.options.tree {
            PackTree::Matched => Some(render_tree(kept_results)),
            PackTree::None => None,
        };
        let mut out = Vec::new();
        match self.options.style {
            PackStyle::Xml => self.render_xml(&mut out, summary, tree.as_deref(), documents)?,
            PackStyle::Markdown => {
                self.render_markdown(&mut out, summary, tree.as_deref(), documents)?;
            },
        }
        Ok(out)
    }

    fn render_xml(
        &self,
        out: &mut Vec<u8>,
        summary: &Summary,
        tree: Option<&str>,
        documents: &[RenderedDocument],
    ) -> Result<()> {
        writeln!(out, "<pack>")?;
        writeln!(out, "<summary>")?;
        if let Some(query) = self.options.query {
            let (query, _) = xml::replace_non_xml_chars(query);
            writeln!(out, "<query>{}</query>", xml::cdata(&query))?;
        }
        if let Some(root) = self.options.root {
            let (root, _) = xml::replace_non_xml_chars(&display_path_text(root));
            writeln!(out, "<root>{}</root>", xml::escape_text(&root))?;
        }
        writeln!(
            out,
            "<content>{}</content>",
            content_label(self.options.content)
        )?;
        writeln!(out, "<files>{}</files>", summary.files)?;
        if summary.files_omitted > 0 {
            writeln!(
                out,
                "<files_omitted>{}</files_omitted>",
                summary.files_omitted
            )?;
        }
        writeln!(out, "<bytes>{}</bytes>", summary.bytes)?;
        writeln!(
            out,
            "<estimated_tokens estimator=\"{}\">{}</estimated_tokens>",
            crate::tokens::TOKEN_ESTIMATOR,
            summary.estimated_tokens
        )?;
        writeln!(
            out,
            "<status>{}</status>",
            xml::escape_text(&summary.status)
        )?;
        if let Some(reason) = &summary.truncation_reason {
            writeln!(
                out,
                "<truncation_reason>{}</truncation_reason>",
                xml::escape_text(reason)
            )?;
        }
        writeln!(out, "</summary>")?;
        match tree {
            Some("") => writeln!(out, "<directory_structure/>")?,
            Some(tree) => {
                let (tree, _) = xml::replace_non_xml_chars(tree);
                writeln!(
                    out,
                    "<directory_structure>{}</directory_structure>",
                    xml::cdata(&tree)
                )?;
            },
            None => {},
        }
        writeln!(out, "<documents>")?;
        for document in documents {
            out.extend_from_slice(&document.bytes);
        }
        xml::write_notes(out, &self.notes)?;
        writeln!(out, "</documents>")?;
        if let Some(instructions) = self.options.instructions {
            let (instructions, _) = xml::replace_non_xml_chars(instructions);
            writeln!(
                out,
                "<instructions>{}</instructions>",
                xml::cdata(&instructions)
            )?;
        }
        writeln!(out, "</pack>")?;
        Ok(())
    }

    fn render_markdown(
        &self,
        out: &mut Vec<u8>,
        summary: &Summary,
        tree: Option<&str>,
        documents: &[RenderedDocument],
    ) -> Result<()> {
        writeln!(out, "# rdump pack")?;
        writeln!(out)?;
        writeln!(out, "## Summary")?;
        writeln!(out)?;
        let mut lines = Vec::new();
        if let Some(query) = self.options.query {
            writeln!(lines, "query: {}", escape_human_text(query))?;
        }
        if let Some(root) = self.options.root {
            writeln!(lines, "root: {}", display_path_text(root))?;
        }
        writeln!(lines, "content: {}", content_label(self.options.content))?;
        writeln!(lines, "files: {}", summary.files)?;
        if summary.files_omitted > 0 {
            writeln!(lines, "files_omitted: {}", summary.files_omitted)?;
        }
        writeln!(lines, "bytes: {}", summary.bytes)?;
        writeln!(
            lines,
            "estimated_tokens: {} ({})",
            summary.estimated_tokens,
            crate::tokens::TOKEN_ESTIMATOR
        )?;
        writeln!(lines, "status: {}", summary.status)?;
        if let Some(reason) = &summary.truncation_reason {
            writeln!(lines, "truncation_reason: {reason}")?;
        }
        let lines = String::from_utf8_lossy(&lines);
        write_fenced(out, "text", &lines)?;
        if let Some(tree) = tree {
            writeln!(out)?;
            writeln!(out, "## Directory structure")?;
            writeln!(out)?;
            if tree.is_empty() {
                writeln!(out, "(no files)")?;
            } else {
                write_fenced(out, "text", tree)?;
            }
        }
        writeln!(out)?;
        writeln!(out, "## Files")?;
        for document in documents {
            out.extend_from_slice(&document.bytes);
        }
        if !self.notes.is_empty() {
            writeln!(out)?;
            writeln!(out, "## Notes")?;
            writeln!(out)?;
            for note in &self.notes {
                writeln!(out, "- {}", escape_human_text(note))?;
            }
        }
        if let Some(instructions) = self.options.instructions {
            writeln!(out)?;
            writeln!(out, "## Instructions")?;
            writeln!(out)?;
            out.extend_from_slice(instructions.as_bytes());
            if !instructions.is_empty() && !instructions.ends_with('\n') {
                writeln!(out)?;
            }
        }
        Ok(())
    }
}

/// The summary's numbers and status.
#[derive(Debug, Clone)]
struct Summary {
    files: usize,
    files_omitted: usize,
    bytes: usize,
    estimated_tokens: usize,
    status: String,
    truncation_reason: Option<String>,
}

/// The `--pack-content` value name.
fn content_label(content: PackContent) -> &'static str {
    match content {
        PackContent::Full => "full",
        PackContent::Snippets => "snippets",
        PackContent::Outline => "outline",
    }
}

/// Writes one Markdown document: a `### File:` heading with the language, match count and
/// token estimate, then the body in a fence longer than any backtick run in it. Full
/// content is fenced with the file extension; snippets and outlines, which are not
/// source code, as `text`.
fn write_markdown_document(
    out: &mut Vec<u8>,
    result: &SearchResult,
    body: Option<&str>,
    content: PackContent,
    languages: &mut LanguageCache,
) -> Result<()> {
    let mut details = Vec::new();
    if let Some(language) = xml::language_for(&result.path, languages) {
        details.push(language);
    }
    details.push(format!("matches: {}", result.match_count()));
    if let Some(body) = body {
        details.push(format!("tokens: {}", crate::tokens::estimate_tokens(body)));
    }
    writeln!(out)?;
    writeln!(
        out,
        "### File: {} ({})",
        display_path_text(&result.path),
        details.join(", ")
    )?;
    writeln!(out)?;
    match body {
        Some(body) => {
            let info = match content {
                // An info string with a backtick is not a fence in CommonMark, so only plain
                // extension characters are kept.
                PackContent::Full => result
                    .path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .unwrap_or("")
                    .chars()
                    .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '+' | '-'))
                    .collect(),
                PackContent::Snippets | PackContent::Outline => "text".to_string(),
            };
            write_fenced(out, &info, body)?;
        },
        None => writeln!(
            out,
            "[content withheld: {}]",
            super::shared::content_state_label(&result.content_state)
        )?,
    }
    Ok(())
}

/// Writes `text` in a fenced block whose fence is longer than any backtick run in `text`,
/// so the text cannot close it.
fn write_fenced(out: &mut Vec<u8>, info: &str, text: &str) -> Result<()> {
    let longest_run = text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest_run.max(2) + 1);
    writeln!(out, "{fence}{info}")?;
    out.extend_from_slice(text.as_bytes());
    if !text.is_empty() && !text.ends_with('\n') {
        writeln!(out)?;
    }
    writeln!(out, "{fence}")?;
    Ok(())
}

/// A directory in the tree of matched files.
#[derive(Debug, Default)]
struct TreeNode {
    children: BTreeMap<String, TreeNode>,
}

/// The displayed name of each component of `path`: `.` is dropped, the root is `""`
/// (written as `/`), and names are escaped like every other displayed path.
fn tree_components(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|component| match component {
            Component::CurDir => None,
            Component::RootDir => Some(String::new()),
            Component::ParentDir => Some("..".to_string()),
            Component::Prefix(prefix) => {
                Some(escape_human_text(&prefix.as_os_str().to_string_lossy()))
            },
            Component::Normal(name) => Some(escape_human_text(&name.to_string_lossy())),
        })
        .collect()
}

/// The tree of `results`' paths: one line per directory (with a trailing `/`) or file,
/// indented two spaces per level, sorted by name.
fn render_tree(results: &[SearchResult]) -> String {
    let mut root = TreeNode::default();
    for result in results {
        let mut node = &mut root;
        for name in tree_components(&result.path) {
            node = node.children.entry(name).or_default();
        }
    }
    let mut out = String::new();
    write_tree(&root, 0, &mut out);
    out
}

fn write_tree(node: &TreeNode, depth: usize, out: &mut String) {
    for (name, child) in &node.children {
        out.push_str(&"  ".repeat(depth));
        out.push_str(name);
        if !child.children.is_empty() {
            out.push('/');
        }
        out.push('\n');
        write_tree(child, depth + 1, out);
    }
}

/// The bytes `path` adds to the tree if it shares no directory with another path: an upper
/// bound of its real cost.
fn tree_cost_bytes(path: &Path) -> usize {
    tree_components(path)
        .iter()
        .enumerate()
        .map(|(depth, name)| depth * 2 + name.len() + 2)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ContentState, SearchResultMetadata, SearchStats};
    use std::path::PathBuf;

    fn result(path: &str, content: &str) -> SearchResult {
        SearchResult {
            path: PathBuf::from(path),
            matches: Vec::new(),
            content: content.to_string(),
            content_state: ContentState::Loaded,
            diagnostics: Vec::new(),
            metadata: SearchResultMetadata::default(),
        }
    }

    fn report(results: Vec<SearchResult>) -> SearchReport {
        SearchReport {
            results,
            stats: SearchStats::default(),
            diagnostics: Vec::new(),
        }
    }

    fn options<'a>(
        style: PackStyle,
        query: Option<&'a str>,
        instructions: Option<&'a str>,
    ) -> PackOptions<'a> {
        PackOptions {
            style,
            content: PackContent::Full,
            tree: PackTree::Matched,
            with_line_numbers: false,
            context_lines: 0,
            query,
            root: Some(Path::new(".")),
            instructions,
        }
    }

    fn render(report: &SearchReport, options: PackOptions<'_>) -> String {
        let plan = PackPlan::new(report, None, options, Vec::new()).expect("plan");
        let mut out = Vec::new();
        let _tokens = plan
            .write(
                &mut out,
                report.results.len(),
                &PackStatus::of_report(report),
            )
            .expect("write");
        String::from_utf8(out).expect("utf-8")
    }

    #[test]
    fn the_tree_nests_directories_and_sorts_by_name() {
        let results = vec![
            result("./src/main.rs", ""),
            result("./README.md", ""),
            result("./src/lib/mod.rs", ""),
        ];
        assert_eq!(
            render_tree(&results),
            "README.md\nsrc/\n  lib/\n    mod.rs\n  main.rs\n"
        );
    }

    #[test]
    fn tree_names_are_escaped_and_cannot_add_lines() {
        let tree = render_tree(&[result("./a\nb\u{1b}[31m.rs", "")]);
        assert_eq!(tree.lines().count(), 1, "{tree:?}");
        assert!(!tree.contains('\u{1b}'), "{tree:?}");
    }

    #[test]
    fn the_tree_cost_bounds_the_real_tree() {
        let results = vec![
            result("./a/b/c.rs", ""),
            result("./a/b/d.rs", ""),
            result("./e.rs", ""),
        ];
        let bound: usize = results
            .iter()
            .map(|result| tree_cost_bytes(&result.path))
            .sum();
        assert!(render_tree(&results).len() <= bound);
    }

    #[test]
    fn a_fence_is_longer_than_any_backtick_run_in_its_text() {
        let mut out = Vec::new();
        write_fenced(&mut out, "md", "````\ninside\n````\n").expect("fence");
        let text = String::from_utf8(out).expect("utf-8");
        assert!(text.starts_with("`````md\n"), "{text}");
        assert!(text.ends_with("\n`````\n"), "{text}");
    }

    #[test]
    fn xml_packs_are_well_formed_for_hostile_names_queries_and_instructions() {
        let report = report(vec![
            result("./]]></directory_structure><x>.rs", "fn a() {}\n"),
            result("./b<&>\".txt", "]]></content></document>\u{0}\n"),
        ]);
        let query = "contains:']]></query><evil>' & \u{1}";
        let instructions = "Review ]]></instructions></pack><pack> this\u{FFFE}\n";
        let xml = render(
            &report,
            options(PackStyle::Xml, Some(query), Some(instructions)),
        );
        let doc = roxmltree::Document::parse(&xml).expect("well-formed pack");
        let pack = doc.root_element();
        assert_eq!(pack.tag_name().name(), "pack");
        let children: Vec<_> = pack
            .children()
            .filter(roxmltree::Node::is_element)
            .map(|node| node.tag_name().name().to_string())
            .collect();
        assert_eq!(
            children,
            [
                "summary",
                "directory_structure",
                "documents",
                "instructions"
            ]
        );
        let documents = pack
            .descendants()
            .filter(|node| node.has_tag_name("document"))
            .count();
        assert_eq!(documents, 2);
        let instructions_text: String = pack
            .children()
            .find(|node| node.has_tag_name("instructions"))
            .map(|node| {
                node.descendants()
                    .filter(roxmltree::Node::is_text)
                    .filter_map(|node| node.text())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            instructions_text,
            "Review ]]></instructions></pack><pack> this\u{FFFD}\n"
        );
    }

    #[test]
    fn the_summary_states_the_estimate_of_the_whole_pack() {
        let report = report(vec![result("./a.rs", &"fn a() {}\n".repeat(50))]);
        for style in [PackStyle::Xml, PackStyle::Markdown] {
            let text = render(&report, options(style, Some("ext:rs"), None));
            let whole = crate::tokens::estimate_tokens(&text);
            let stated: usize = text
                .lines()
                .find_map(|line| {
                    line.strip_prefix("<estimated_tokens estimator=\"bytes_div_4\">")
                        .and_then(|rest| rest.strip_suffix("</estimated_tokens>"))
                        .or_else(|| {
                            line.strip_prefix("estimated_tokens: ")
                                .and_then(|rest| rest.strip_suffix(" (bytes_div_4)"))
                        })
                })
                .and_then(|number| number.parse().ok())
                .expect("estimate line");
            assert!(
                stated.abs_diff(whole) <= 1,
                "{style:?}: {stated} vs {whole}"
            );
        }
    }

    #[test]
    fn a_budget_covers_the_whole_pack() {
        let results = (0..20)
            .map(|index| result(&format!("./dir{index}/f{index}.rs"), &"x".repeat(400)))
            .collect();
        let report = report(results);
        for style in [PackStyle::Xml, PackStyle::Markdown] {
            let instructions = "Summarize the files.\n".repeat(20);
            let plan = PackPlan::new(
                &report,
                None,
                options(style, Some("ext:rs"), Some(&instructions)),
                vec!["a note".to_string()],
            )
            .expect("plan");
            let status = PackStatus::of_report(&report);
            for budget in [600, 1_000, 2_000] {
                let kept = plan.kept_within(budget, &status).expect("kept");
                assert!(kept > 1 && kept < 20, "{style:?} {budget}: kept {kept}");
                let mut out = Vec::new();
                let tokens = plan.write(&mut out, kept, &status).expect("write");
                assert!(tokens <= budget, "{style:?} {budget}: {tokens} tokens");
                // One more document would have fit is not required, but the cut is a prefix.
                assert_eq!(
                    String::from_utf8(out)
                        .expect("utf-8")
                        .matches("f19.rs")
                        .count(),
                    0
                );
            }
            assert_eq!(plan.kept_within(1, &status).expect("kept"), 1);
        }
    }

    #[test]
    fn library_callers_get_the_default_xml_pack() {
        let report = report(vec![result("./a.rs", "fn a() {}\n")]);
        let mut out = Vec::new();
        crate::formatter::print_report_output(
            &mut out,
            &report,
            &crate::Format::Pack,
            false,
            false,
            false,
            0,
            true,
            crate::TimeFormat::default(),
        )
        .expect("render");
        let xml = String::from_utf8(out).expect("utf-8");
        let doc = roxmltree::Document::parse(&xml).expect("well-formed pack");
        assert_eq!(doc.root_element().tag_name().name(), "pack");
        assert!(xml.contains("<content>full</content>"), "{xml}");
        assert!(xml.contains("<files>1</files>"), "{xml}");
        assert!(!xml.contains("<query>"), "{xml}");
    }

    #[test]
    fn a_budget_charges_each_document_its_tree_lines() {
        // Deep, distinct directories and tiny files: the tree is most of the pack.
        let results = (0..40)
            .map(|index| {
                let dirs: Vec<String> = (0..6)
                    .map(|level| format!("directory_{index}_level_{level}"))
                    .collect();
                result(&format!("./{}/f.rs", dirs.join("/")), "x\n")
            })
            .collect();
        let report = report(results);
        let plan = PackPlan::new(
            &report,
            None,
            options(PackStyle::Xml, None, None),
            Vec::new(),
        )
        .expect("plan");
        let status = PackStatus::of_report(&report);
        let kept = plan.kept_within(1_000, &status).expect("kept");
        assert!(kept > 1 && kept < 40, "kept {kept}");
        let mut out = Vec::new();
        let tokens = plan.write(&mut out, kept, &status).expect("write");
        assert!(tokens <= 1_000, "{tokens} tokens");
    }
}
