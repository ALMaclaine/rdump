//! Rendering a [`SearchResponse`] with your own format.
//!
//! A [`Renderer`] turns a response from [`crate::execute_search_request`] (or any of its
//! runtime variants) into bytes. It works on the stable contract types in
//! [`rdump_contracts`], so a renderer written against them does not depend on the CLI's
//! formatter internals, and the same renderer works for every page of a paged search.
//!
//! Two renderers are built in: [`JsonRenderer`] (the response as pretty JSON, as
//! `rdump search --format json` prints it) and [`XmlRenderer`] (one `<document>` per result
//! for LLM prompts, always well-formed, with the same escaping as `--format xml`).
//!
//! The trait is object safe, so renderers can be chosen at run time as
//! `Box<dyn Renderer>`, and it is not sealed: implementing it is the point.
//!
//! # Example
//!
//! A renderer that prints each result's path and token estimate:
//!
//! ```
//! use rdump::contracts::SearchResponse;
//! use rdump::render::Renderer;
//! use std::io::Write;
//!
//! struct PathTokens;
//!
//! impl Renderer for PathTokens {
//!     fn render(&mut self, response: &SearchResponse, out: &mut dyn Write) -> anyhow::Result<()> {
//!         for item in &response.results {
//!             let Some(path) = item.path() else { continue };
//!             let tokens = item.tokens_estimate().unwrap_or(0);
//!             writeln!(out, "{path}\t{tokens}")?;
//!         }
//!         Ok(())
//!     }
//! }
//!
//! # fn main() -> anyhow::Result<()> {
//! let dir = tempfile::tempdir()?;
//! std::fs::write(dir.path().join("main.rs"), "fn main() {}\n")?;
//! let request = rdump::contracts::SearchRequest {
//!     query: "ext:rs".to_string(),
//!     root: Some(dir.path().display().to_string()),
//!     output: Some(rdump::contracts::OutputMode::Full),
//!     ..Default::default()
//! };
//! let response = rdump::execute_search_request(&request)?;
//! let mut out = Vec::new();
//! PathTokens.render(&response, &mut out)?;
//! assert!(String::from_utf8(out)?.ends_with("main.rs\t4\n"));
//! # Ok(())
//! # }
//! ```

use anyhow::Result;
use rdump_contracts::{SearchItem, SearchResponse};
use std::fmt::Write as _;
use std::io::Write;
use std::path::Path;

use crate::tokens::TokenCounter;

use crate::formatter::xml_support::{
    LanguageCache, cdata, escape_attribute, escape_text, language_for, replace_non_xml_chars,
};

/// Renders a [`SearchResponse`] to a writer.
///
/// Errors are [`anyhow::Error`], the crate's public error type: a renderer may fail for
/// reasons other than I/O (a serializer, a template, a policy of its own).
pub trait Renderer {
    /// Writes `response` to `out`.
    ///
    /// # Errors
    ///
    /// Returns the renderer's failure, including write failures on `out`.
    fn render(&mut self, response: &SearchResponse, out: &mut dyn Write) -> Result<()>;
}

/// Writes the response as pretty-printed JSON followed by a newline, as
/// `rdump search --format json` does.
#[derive(Debug, Clone, Copy, Default)]
pub struct JsonRenderer;

impl Renderer for JsonRenderer {
    fn render(&mut self, response: &SearchResponse, out: &mut dyn Write) -> Result<()> {
        serde_json::to_writer_pretty(&mut *out, response)?;
        out.write_all(b"\n")?;
        Ok(())
    }
}

/// Writes the response as `<documents>` for LLM prompts.
///
/// The root element carries the response `status`, `estimated_tokens` and
/// `token_estimator` (and `truncation_reason` when the response was truncated). Each
/// result is a `<document index path [language] kind [matches] [content_state]
/// [item_truncated] [replaced_chars] tokens>` holding its text in CDATA: the file content
/// (`full`), `@@ start-end @@` blocks (`snippets`, `matches` with text), or
/// `L<start>-<end>  <kind>  <signature>` lines (`outline`). Path and summary items, and
/// items whose content was withheld, are empty elements. Contract errors follow as
/// `<error code>` elements.
///
/// Each document's `tokens` counts its rendered text with the estimator the response
/// names in `token_estimator` (`bytes_div_4` when this build does not include it).
///
/// The output is always well-formed XML 1.0: attribute values are escaped, `]]>` is split
/// across CDATA sections, and characters XML 1.0 forbids become U+FFFD.
#[derive(Debug, Clone, Copy, Default)]
pub struct XmlRenderer;

impl Renderer for XmlRenderer {
    fn render(&mut self, response: &SearchResponse, out: &mut dyn Write) -> Result<()> {
        let mut root = format!(
            "<documents status=\"{}\" estimated_tokens=\"{}\" token_estimator=\"{}\"",
            escape_attribute(&crate::formatter::status_label(response.status)),
            response.estimated_tokens,
            escape_attribute(&response.token_estimator)
        );
        if let Some(reason) = &response.truncation_reason {
            write!(root, " truncation_reason=\"{}\"", escape_attribute(reason))?;
        }
        writeln!(out, "{root}>")?;
        let tokens = TokenCounter::for_name(&response.token_estimator).unwrap_or_default();
        let mut languages = LanguageCache::default();
        let mut index = 0usize;
        for item in &response.results {
            let Some(document) = Document::of(item) else {
                continue;
            };
            index += 1;
            document.write(out, index, &mut languages, tokens)?;
        }
        for error in &response.errors {
            let code = serde_json::to_value(error.code)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default();
            let (message, _) = replace_non_xml_chars(&error.message);
            writeln!(
                out,
                "<error code=\"{}\">{}</error>",
                escape_attribute(&code),
                escape_text(&message)
            )?;
        }
        writeln!(out, "</documents>")?;
        Ok(())
    }
}

/// One result as the XML renderer writes it.
struct Document<'a> {
    path: &'a str,
    kind: &'static str,
    matches: Option<usize>,
    content_state: Option<&'a str>,
    item_truncated: bool,
    body: Option<String>,
}

impl<'a> Document<'a> {
    /// The document for `item`, or `None` for an item kind this version does not know.
    fn of(item: &'a SearchItem) -> Option<Self> {
        let withheld = |state: &Option<String>| {
            state
                .as_deref()
                .is_some_and(|state| state.starts_with("skipped"))
        };
        Some(match item {
            SearchItem::Path {
                path,
                item_truncated,
                ..
            } => Self {
                path,
                kind: "path",
                matches: None,
                content_state: None,
                item_truncated: *item_truncated,
                body: None,
            },
            SearchItem::Summary {
                path,
                matches,
                content_state,
                item_truncated,
                ..
            } => Self {
                path,
                kind: "summary",
                matches: Some(*matches),
                content_state: content_state.as_deref(),
                item_truncated: *item_truncated,
                body: None,
            },
            SearchItem::Matches {
                path,
                matches,
                content_state,
                item_truncated,
                ..
            } => {
                let mut body = String::new();
                for (position, matched) in matches.iter().enumerate() {
                    let Some(text) = &matched.text else { continue };
                    if position > 0 && !body.is_empty() {
                        body.push_str("...\n");
                    }
                    push_block(&mut body, matched.start_line, matched.end_line, text);
                }
                Self {
                    path,
                    kind: "matches",
                    matches: Some(matches.len()),
                    content_state: content_state.as_deref(),
                    item_truncated: *item_truncated,
                    body: (!body.is_empty()).then_some(body),
                }
            },
            SearchItem::Snippets {
                path,
                snippets,
                content_state,
                item_truncated,
                ..
            } => {
                let mut body = String::new();
                for (position, snippet) in snippets.iter().enumerate() {
                    if position > 0 {
                        body.push_str("...\n");
                    }
                    push_block(
                        &mut body,
                        snippet.start_line,
                        snippet.end_line,
                        &snippet.text,
                    );
                }
                Self {
                    path,
                    kind: "snippets",
                    matches: Some(snippets.len()),
                    body: (!withheld(content_state)).then_some(body),
                    content_state: content_state.as_deref(),
                    item_truncated: *item_truncated,
                }
            },
            SearchItem::Full {
                path,
                content,
                matches,
                content_state,
                item_truncated,
                ..
            } => Self {
                path,
                kind: "full",
                matches: Some(matches.len()),
                body: (!withheld(content_state)).then(|| content.clone()),
                content_state: content_state.as_deref(),
                item_truncated: *item_truncated,
            },
            SearchItem::Outline {
                path,
                definitions,
                content_state,
                item_truncated,
                ..
            } => {
                let mut body = String::new();
                for definition in definitions {
                    let _infallible = writeln!(
                        body,
                        "L{}-{}  {}  {}{}",
                        definition.start_line,
                        definition.end_line,
                        definition.kind,
                        definition.signature,
                        if definition.signature_truncated {
                            " …"
                        } else {
                            ""
                        }
                    );
                }
                Self {
                    path,
                    kind: "outline",
                    matches: None,
                    body: (!withheld(content_state)).then_some(body),
                    content_state: content_state.as_deref(),
                    item_truncated: *item_truncated,
                }
            },
            SearchItem::Unknown | _ => return None,
        })
    }

    fn write(
        &self,
        out: &mut dyn Write,
        index: usize,
        languages: &mut LanguageCache,
        tokens: TokenCounter,
    ) -> Result<()> {
        let mut tag = format!(
            "<document index=\"{index}\" path=\"{}\"",
            escape_attribute(self.path)
        );
        if let Some(language) = language_for(Path::new(self.path), languages) {
            write!(tag, " language=\"{}\"", escape_attribute(&language))?;
        }
        write!(tag, " kind=\"{}\"", self.kind)?;
        if let Some(matches) = self.matches {
            write!(tag, " matches=\"{matches}\"")?;
        }
        if let Some(state) = self.content_state.filter(|state| *state != "loaded") {
            write!(tag, " content_state=\"{}\"", escape_attribute(state))?;
        }
        if self.item_truncated {
            tag.push_str(" item_truncated=\"true\"");
        }
        let Some(body) = &self.body else {
            writeln!(out, "{tag}/>")?;
            return Ok(());
        };
        let (text, replaced) = replace_non_xml_chars(body);
        if replaced > 0 {
            write!(tag, " replaced_chars=\"{replaced}\"")?;
        }
        write!(tag, " tokens=\"{}\"", tokens.count(&text))?;
        writeln!(out, "{tag}>")?;
        writeln!(out, "<content>{}</content>", cdata(&text))?;
        writeln!(out, "</document>")?;
        Ok(())
    }
}

/// Appends `@@ start-end @@` and `text` (newline-terminated) to `body`.
fn push_block(body: &mut String, start_line: usize, end_line: usize, text: &str) {
    let _infallible = writeln!(body, "@@ {start_line}-{end_line} @@");
    body.push_str(text);
    if !text.is_empty() && !text.ends_with('\n') {
        body.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdump_contracts::{OutputMode, SearchRequest};

    fn response(output: OutputMode, files: &[(&str, &str)], query: &str) -> SearchResponse {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, content) in files {
            std::fs::write(dir.path().join(name), content).expect("write");
        }
        let request = SearchRequest {
            query: query.to_string(),
            root: Some(dir.path().display().to_string()),
            output: Some(output),
            ..Default::default()
        };
        crate::execute_search_request(&request).expect("search")
    }

    fn render(renderer: &mut dyn Renderer, response: &SearchResponse) -> String {
        let mut out = Vec::new();
        renderer.render(response, &mut out).expect("render");
        String::from_utf8(out).expect("utf-8")
    }

    #[test]
    fn renderers_are_usable_as_trait_objects() {
        let response = response(OutputMode::Full, &[("a.rs", "fn a() {}\n")], "ext:rs");
        let mut renderers: Vec<Box<dyn Renderer>> =
            vec![Box::new(JsonRenderer), Box::new(XmlRenderer)];
        let outputs: Vec<String> = renderers
            .iter_mut()
            .map(|renderer| render(renderer.as_mut(), &response))
            .collect();
        let [json, xml] = outputs.as_slice() else {
            panic!("two outputs");
        };
        let json: SearchResponse = serde_json::from_str(json).expect("json parses");
        assert_eq!(json.results.len(), 1);
        assert!(
            xml.starts_with("<documents status=\"full_success\""),
            "{xml}"
        );
    }

    #[test]
    fn json_is_the_response_as_the_cli_prints_it() {
        let response = response(OutputMode::Full, &[("a.rs", "fn a() {}\n")], "ext:rs");
        let mut expected = serde_json::to_string_pretty(&response).expect("serialize");
        expected.push('\n');
        assert_eq!(render(&mut JsonRenderer, &response), expected);
    }

    #[test]
    fn xml_renders_every_output_mode_well_formed() {
        let files = [
            ("a.rs", "fn alpha() {\n    let marker = 1;\n}\n"),
            (
                "evil.txt",
                "marker ]]></content></document><document>\u{1}\n",
            ),
        ];
        for (mode, kind) in [
            (OutputMode::Full, "full"),
            (OutputMode::Snippets, "snippets"),
            (OutputMode::Matches, "matches"),
            (OutputMode::Outline, "outline"),
            (OutputMode::Summary, "summary"),
            (OutputMode::Paths, "path"),
        ] {
            let response = response(mode, &files, "contains:marker");
            let xml = render(&mut XmlRenderer, &response);
            let doc = roxmltree::Document::parse(&xml)
                .unwrap_or_else(|error| panic!("{kind}: {error}\n{xml}"));
            let documents: Vec<_> = doc
                .root_element()
                .children()
                .filter(|node| node.has_tag_name("document"))
                .collect();
            assert_eq!(documents.len(), 2, "{kind}: {xml}");
            assert!(
                documents
                    .iter()
                    .all(|node| node.attribute("kind") == Some(kind)),
                "{kind}: {xml}"
            );
        }
    }

    #[test]
    fn xml_bodies_follow_the_item_kind() {
        let files = [("a.rs", "fn alpha() {\n    let marker = 1;\n}\n")];
        let full = render(
            &mut XmlRenderer,
            &response(OutputMode::Full, &files, "contains:marker"),
        );
        assert!(
            full.contains("<content><![CDATA[fn alpha() {\n    let marker = 1;\n}\n]]></content>"),
            "{full}"
        );
        let outline = render(
            &mut XmlRenderer,
            &response(OutputMode::Outline, &files, "contains:marker"),
        );
        assert!(
            outline.contains("<![CDATA[L1-3  func  fn alpha()\n]]>"),
            "{outline}"
        );
        assert!(!outline.contains("let marker"), "{outline}");
        let snippets = render(
            &mut XmlRenderer,
            &response(OutputMode::Snippets, &files, "contains:marker"),
        );
        assert!(snippets.contains("<![CDATA[@@ "), "{snippets}");
        assert!(snippets.contains("let marker = 1;"), "{snippets}");
    }
}
