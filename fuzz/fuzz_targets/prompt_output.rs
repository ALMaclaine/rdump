//! Fuzz the prompt-ready output formats: the boundary where untrusted file text and file
//! names are written into documents an LLM reads (`--format xml`, `--format pack`,
//! `--format markdown`, and `rdump::render::XmlRenderer`).
//!
//! The input is split into a file name (up to the first NUL, at most 64 characters) and the
//! file text (the rest); both are decoded lossily so every byte string is exercised.
//!
//! Invariants (Rust-OE FUZZ target contract):
//! - no panic for any input;
//! - every XML output (`--format xml`, the default `--format pack`, `XmlRenderer` over
//!   Full, Snippets, Matches and Outline items) parses as well-formed XML;
//! - the number of `<document>` elements is exactly the number of results, so file text or
//!   a file name cannot close its element and inject a sibling;
//! - the loaded document's content round-trips: it equals the file text after the
//!   documented replacement of characters XML 1.0 forbids (U+FFFD) and XML's line-ending
//!   normalisation (CR LF and lone CR become LF);
//! - Markdown: the file text sits, unchanged, inside exactly one fence pair; the fence is
//!   longer than any backtick run in the text, no line of the text could close it, and the
//!   info string has no backtick.
//!
//! Only public entry points are used (`rdump::formatter::print_report_output`,
//! `rdump::render`); the one side effect is a temporary directory searched once to obtain
//! well-formed `SearchResponse` templates, removed before fuzzing starts.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rdump::contracts::{OutputMode, SearchItem, SearchRequest, SearchResponse};
use rdump::render::{Renderer, XmlRenderer};
use rdump::{
    ContentSkipReason, ContentState, Format, Match, SearchReport, SearchResult,
    SearchResultMetadata, SearchStats, TimeFormat,
};
use std::path::PathBuf;
use std::sync::OnceLock;

/// Response templates for the item kinds `XmlRenderer` writes with a body.
struct Templates {
    full: SearchResponse,
    snippets: SearchResponse,
    matches: SearchResponse,
    outline: SearchResponse,
}

fn templates() -> &'static Templates {
    static TEMPLATES: OnceLock<Templates> = OnceLock::new();
    TEMPLATES.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("rdump-fuzz-prompt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create template dir");
        std::fs::write(dir.join("a.rs"), "fn alpha() {\n    let marker = 1;\n}\n")
            .expect("write template file");
        let search = |output| {
            let request = SearchRequest {
                query: "contains:marker".to_string(),
                root: Some(dir.display().to_string()),
                output: Some(output),
                ..Default::default()
            };
            let response = rdump::execute_search_request(&request).expect("template search");
            assert_eq!(response.results.len(), 1, "template search finds one file");
            response
        };
        let templates = Templates {
            full: search(OutputMode::Full),
            snippets: search(OutputMode::Snippets),
            matches: search(OutputMode::Matches),
            outline: search(OutputMode::Outline),
        };
        let _ = std::fs::remove_dir_all(&dir);
        templates
    })
}

/// Whether XML 1.0 can represent `ch` (production `Char`).
fn is_xml_char(ch: char) -> bool {
    matches!(ch, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}

/// What a conforming parser reports for `text` written as XML content.
fn as_parsed(text: &str) -> String {
    let replaced: String = text
        .chars()
        .map(|ch| if is_xml_char(ch) { ch } else { '\u{FFFD}' })
        .collect();
    replaced.replace("\r\n", "\n").replace('\r', "\n")
}

/// The text of `node` and its descendants (CDATA sections split at `]]>` are adjacent).
fn element_text(node: roxmltree::Node<'_, '_>) -> String {
    node.descendants()
        .filter(|child| child.is_text())
        .filter_map(|child| child.text())
        .collect()
}

/// Parses `xml` and returns the `<document>` elements under `<documents>`.
fn documents<'a>(doc: &'a roxmltree::Document<'a>) -> Vec<roxmltree::Node<'a, 'a>> {
    doc.descendants()
        .filter(|node| node.has_tag_name("documents"))
        .flat_map(|node| node.children().filter(|child| child.has_tag_name("document")))
        .collect()
}

fn parse<'a>(label: &str, xml: &'a str) -> roxmltree::Document<'a> {
    roxmltree::Document::parse(xml).unwrap_or_else(|error| panic!("{label}: {error}\n{xml}"))
}

/// Checks that the loaded document of `xml` carries `text` and that there are `expected`
/// documents.
fn check_documents(label: &str, xml: &str, expected: usize, text: &str) {
    let doc = parse(label, xml);
    let docs = documents(&doc);
    assert_eq!(docs.len(), expected, "{label}: document count\n{xml}");
    let loaded = docs
        .iter()
        .find_map(|node| node.children().find(|child| child.has_tag_name("content")))
        .unwrap_or_else(|| panic!("{label}: no <content>\n{xml}"));
    assert_eq!(element_text(loaded), as_parsed(text), "{label}: content round trip");
}

fn report(name: &str, text: &str, with_withheld: bool) -> SearchReport {
    let end = text.char_indices().nth(8).map_or(text.len(), |(index, _)| index);
    let loaded = SearchResult {
        path: PathBuf::from(name),
        matches: vec![Match {
            start_line: 1,
            end_line: 1,
            start_column: 0,
            end_column: end,
            byte_range: 0..end,
            text: text[..end].to_string(),
        }],
        content: text.to_string(),
        content_state: ContentState::Loaded,
        diagnostics: Vec::new(),
        metadata: SearchResultMetadata::default(),
    };
    let mut results = vec![loaded];
    if with_withheld {
        results.push(SearchResult {
            path: PathBuf::from(format!("{name}.bin")),
            matches: Vec::new(),
            content: String::new(),
            content_state: ContentState::Skipped {
                reason: ContentSkipReason::Binary,
            },
            diagnostics: Vec::new(),
            metadata: SearchResultMetadata::default(),
        });
    }
    SearchReport {
        results,
        stats: SearchStats::default(),
        diagnostics: Vec::new(),
    }
}

fn render_report(report: &SearchReport, format: &Format) -> String {
    let mut out = Vec::new();
    rdump::formatter::print_report_output(
        &mut out,
        report,
        format,
        false,
        false,
        false,
        0,
        false,
        TimeFormat::default(),
    )
    .expect("render report");
    String::from_utf8(out).expect("rendered output is UTF-8")
}

fn check_markdown(name: &str, text: &str) {
    let out = render_report(&report(name, text, false), &Format::Markdown);
    let (_, rest) = out
        .split_once("\n---\n")
        .unwrap_or_else(|| panic!("markdown: no header\n{out}"));
    let fence_len = rest.chars().take_while(|&ch| ch == '`').count();
    assert!(fence_len >= 3, "markdown: no opening fence\n{out}");
    let fence = "`".repeat(fence_len);
    let (opening, body) = rest
        .split_once('\n')
        .unwrap_or_else(|| panic!("markdown: unterminated opening fence\n{out}"));
    let info = &opening[fence_len..];
    assert!(!info.contains('`'), "markdown: backtick in info string {info:?}");
    let closing = format!("{fence}\n");
    let inner = body
        .strip_suffix(&closing)
        .unwrap_or_else(|| panic!("markdown: text not followed by its closing fence\n{out}"));
    let mut expected = text.to_string();
    if !text.is_empty() && !text.ends_with('\n') && !text.ends_with('\r') {
        expected.push('\n');
    }
    assert_eq!(inner, expected, "markdown: text changed inside its fence");
    let longest_run = text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
    assert!(fence_len > longest_run, "markdown: fence not longer than a backtick run");
    for line in inner.split(['\n', '\r']) {
        let indent = line.len() - line.trim_start_matches(' ').len();
        let candidate = line.trim_start_matches(' ').trim_end_matches([' ', '\t']);
        let could_close = indent <= 3
            && candidate.len() >= fence_len
            && candidate.chars().all(|ch| ch == '`');
        assert!(!could_close, "markdown: a text line could close the fence: {line:?}");
    }
}

/// Fills the first item of `template` from `name` and `text`.
fn response_from(template: &SearchResponse, name: &str, text: &str) -> SearchResponse {
    let mut response = template.clone();
    response.truncation_reason = Some(name.to_string());
    let Some(item) = response.results.first_mut() else {
        return response;
    };
    match item {
        SearchItem::Full { path, content, .. } => {
            *path = name.to_string();
            *content = text.to_string();
        }
        SearchItem::Snippets { path, snippets, .. } => {
            *path = name.to_string();
            for snippet in snippets {
                snippet.text = text.to_string();
            }
        }
        SearchItem::Matches { path, matches, .. } => {
            *path = name.to_string();
            for matched in matches {
                matched.text = Some(text.to_string());
            }
        }
        SearchItem::Outline {
            path, definitions, ..
        } => {
            *path = name.to_string();
            for definition in definitions {
                definition.kind = name.to_string();
                definition.name = text.to_string();
                definition.signature = text.to_string();
            }
        }
        _ => {}
    }
    response
}

fn check(name: &str, text: &str) {
    // --format xml: one document per result, withheld files as empty documents.
    let xml = render_report(&report(name, text, true), &Format::Xml);
    check_documents("xml", &xml, 2, text);

    // --format pack (library default: XML, full content, tree of matched files).
    let pack = render_report(&report(name, text, true), &Format::Pack);
    check_documents("pack", &pack, 2, text);

    check_markdown(name, text);

    let templates = templates();
    for (label, template) in [
        ("renderer full", &templates.full),
        ("renderer snippets", &templates.snippets),
        ("renderer matches", &templates.matches),
        ("renderer outline", &templates.outline),
    ] {
        let response = response_from(template, name, text);
        let mut out = Vec::new();
        XmlRenderer
            .render(&response, &mut out)
            .expect("XmlRenderer writes to a Vec");
        let rendered = String::from_utf8(out).expect("rendered output is UTF-8");
        let doc = parse(label, &rendered);
        assert_eq!(documents(&doc).len(), 1, "{label}: document count\n{rendered}");
        if label == "renderer full" {
            check_documents(label, &rendered, 1, text);
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let (name_bytes, text_bytes) = match data.iter().position(|&byte| byte == 0) {
        Some(index) => (&data[..index], &data[index + 1..]),
        None => (&b"a.rs"[..], data),
    };
    let name: String = String::from_utf8_lossy(name_bytes).chars().take(64).collect();
    // An empty or `.`-only name is not a file path rdump reports.
    if name.trim_matches(['.', '/']).is_empty() {
        return;
    }
    let text = String::from_utf8_lossy(text_bytes);
    check(&name, &text);
});
