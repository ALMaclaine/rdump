//! Replay the checked-in fuzz corpora (`fuzz/corpus/<target>/seed*` and `regression-*`)
//! through the same invariants as their harnesses, so every past fuzz finding stays fixed in
//! the ordinary test suite (stable toolchain, every push), not only in the manual/weekly
//! nightly fuzz lane:
//!
//! - `rql_parse` (`fuzz/fuzz_targets/rql_parse.rs`): keep `check` in sync;
//! - `preset_expansion` (`fuzz/fuzz_targets/preset_expansion.rs`): keep `check_presets` in
//!   sync. Each input must also finish within [`PRESET_INPUT_DEADLINE`], so a regression of
//!   the amplification bound fails here instead of exhausting memory only under libFuzzer;
//! - `prompt_output` (`fuzz/fuzz_targets/prompt_output.rs`): keep `check_prompt_output` in
//!   sync (the replay renders the report formats and a Full `XmlRenderer` response; the
//!   harness also covers the Snippets, Matches and Outline items).

#[path = "support/linked_deps.rs"]
mod linked_deps;

use rdump::contracts::ErrorCode;
use rdump::parser::{AstNode, LogicalOperator, PredicateKey, normalize_query, parse_query};
use std::path::{Path, PathBuf};

/// Production worker-thread stack size (matches the fuzz harness).
const WORKER_STACK_BYTES: usize = 2 << 20;

/// An expression tree with `&`/`|` chains flattened (equal up to associativity).
#[derive(Debug, PartialEq)]
enum Flat {
    Predicate(PredicateKey, String),
    Chain(LogicalOperator, Vec<Flat>),
    Not(Box<Flat>),
}

fn flatten(node: &AstNode) -> Flat {
    match node {
        AstNode::Predicate(key, value) => Flat::Predicate(key.clone(), value.clone()),
        AstNode::Not(inner) => Flat::Not(Box::new(flatten(inner))),
        AstNode::LogicalOp(op, left, right) => {
            let mut operands = Vec::new();
            for side in [left, right] {
                match flatten(side) {
                    Flat::Chain(inner_op, inner) if inner_op == *op => operands.extend(inner),
                    other @ (Flat::Predicate(..) | Flat::Chain(..) | Flat::Not(..)) => {
                        operands.push(other);
                    },
                }
            }
            Flat::Chain(*op, operands)
        },
    }
}

/// Collects every `changed:` value in `node`.
fn changed_values<'a>(node: &'a AstNode, values: &mut Vec<&'a str>) {
    match node {
        AstNode::Predicate(PredicateKey::Changed, value) => values.push(value),
        AstNode::Predicate(..) => {},
        AstNode::Not(inner) => changed_values(inner, values),
        AstNode::LogicalOp(_, left, right) => {
            changed_values(left, values);
            changed_values(right, values);
        },
    }
}

/// Whether git could take `value` as an option or as more than one argument.
fn unsafe_for_git(value: &str) -> bool {
    !matches!(value, "" | "worktree" | "staged")
        && (value.len() > 256
            || value.starts_with('-')
            || value
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace()))
}

#[expect(
    clippy::panic,
    clippy::expect_used,
    reason = "fuzz invariant oracle: a violation must fail the replay test"
)]
fn check(query: &str) {
    match parse_query(query) {
        Ok(ast) => {
            let mut values = Vec::new();
            changed_values(&ast, &mut values);
            for value in values {
                let accepted =
                    rdump::predicates::validate_predicate_value(&PredicateKey::Changed, value)
                        .is_ok();
                assert!(
                    !(accepted && unsafe_for_git(value)),
                    "changed: accepted a value git could read as an option: {value:?}"
                );
            }
            let normalized = match normalize_query(query) {
                Ok(normalized) => normalized,
                // The canonical form can outgrow the byte limit (aliases expand, values gain
                // quotes); normalization then refuses rather than return an invalid query.
                Err(err) if err.to_string().contains("normalized query is") => {
                    let code = rdump::request::classify_error(&err).code;
                    assert_eq!(
                        code,
                        ErrorCode::QueryValidation,
                        "oversized normalization not classified as query validation: {err:#}"
                    );
                    return;
                },
                Err(err) => panic!("accepted query failed to normalize: {err:#}"),
            };
            let reparsed = parse_query(&normalized).unwrap_or_else(|err| {
                panic!("normalized query must parse again: {normalized:?}: {err:#}")
            });
            assert_eq!(
                flatten(&reparsed),
                flatten(&ast),
                "normalization changed meaning: {query:?} -> {normalized:?}"
            );
            let twice = normalize_query(&normalized).expect("normalized query normalizes");
            assert_eq!(twice, normalized, "normalization is not idempotent");
        },
        Err(err) => {
            let code = rdump::request::classify_error(&err).code;
            assert_eq!(
                code,
                ErrorCode::QueryValidation,
                "parser rejection not classified as query validation: {err:#}"
            );
        },
    }
}

fn corpus_dir() -> PathBuf {
    corpus_dir_for("rql_parse")
}

fn corpus_dir_for(target: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/corpus")
        .join(target)
}

/// Upper bound on one `preset_expansion` input: the amplification regression resolved for
/// 31 s (12.4 GB) before the total-bytes cap; with it, the load fails in milliseconds.
const PRESET_INPUT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);

/// The `preset_expansion` harness's invariants, run against a temporary project with no
/// global layer.
#[expect(
    clippy::panic,
    clippy::expect_used,
    reason = "fuzz invariant oracle: a violation must fail the replay test"
)]
fn check_presets(text: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join(".rdump.toml"), text).expect("write config");
    let report = match rdump::config::load_config_report_for_dir_with_global(dir.path(), None) {
        Ok(report) => report,
        Err(err) => {
            let code = rdump::request::classify_error(&err).code;
            assert_eq!(
                code,
                ErrorCode::Config,
                "config load failure not classified as config: {err:#}"
            );
            return;
        },
    };
    for (name, resolved) in &report.resolved_presets {
        if let Err(err) = parse_query(&resolved.query) {
            panic!("resolved preset {name:?} query does not parse: {err:#}");
        }
    }
    let names: Vec<String> = report.resolved_presets.keys().cloned().collect();
    if !names.is_empty()
        && let Err(err) = rdump::config::join_report_presets(&names, &report)
    {
        let code = rdump::request::classify_error(&err).code;
        assert!(
            matches!(code, ErrorCode::Config | ErrorCode::QueryValidation),
            "joining presets failed with {code:?}: {err:#}"
        );
    }
}

/// Checked-in `rql_parse` corpus files: `seed*` and `regression-*` (generated inputs are
/// gitignored).
fn checked_in_inputs() -> Vec<PathBuf> {
    checked_in_inputs_for(&corpus_dir())
}

#[expect(
    clippy::expect_used,
    reason = "test fixture helper; an unreadable corpus should abort the test"
)]
fn checked_in_inputs_for(dir: &Path) -> Vec<PathBuf> {
    let mut inputs: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("read the fuzz corpus")
        .map(|entry| entry.expect("corpus entry").path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("seed") || name.starts_with("regression-"))
        })
        .collect();
    inputs.sort();
    inputs
}

#[test]
fn rql_parse_fuzz_corpus_upholds_harness_invariants() {
    let inputs = checked_in_inputs();
    assert!(
        inputs
            .iter()
            .filter(|path| path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("regression-")))
            .count()
            >= 12,
        "expected the checked-in regression seeds under {}",
        corpus_dir().display()
    );
    for path in inputs {
        let bytes = std::fs::read(&path).expect("read corpus input");
        // The harness ignores non-UTF-8 input.
        let Ok(query) = String::from_utf8(bytes) else {
            continue;
        };
        let label = path.display().to_string();
        let outcome = std::thread::Builder::new()
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || check(&query))
            .expect("spawn worker-sized thread")
            .join();
        assert!(outcome.is_ok(), "fuzz corpus input failed: {label}");
    }
}

#[test]
fn preset_expansion_fuzz_corpus_upholds_harness_invariants() {
    let inputs = checked_in_inputs_for(&corpus_dir_for("preset_expansion"));
    assert!(
        inputs.iter().any(|path| path
            .file_name()
            .is_some_and(|name| name == "regression-metadata-amplification")),
        "expected the amplification regression seed"
    );
    for path in inputs {
        let bytes = std::fs::read(&path).expect("read corpus input");
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let label = path.display().to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        let _worker = std::thread::Builder::new()
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || {
                let outcome = std::panic::catch_unwind(|| check_presets(&text));
                let _sent = tx.send(outcome.is_ok());
            })
            .expect("spawn worker-sized thread");
        match rx.recv_timeout(PRESET_INPUT_DEADLINE) {
            Ok(passed) => assert!(passed, "fuzz corpus input failed: {label}"),
            Err(_) => panic!("fuzz corpus input exceeded {PRESET_INPUT_DEADLINE:?}: {label}"),
        }
    }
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

/// The `<document>` elements under `<documents>`, and the text of the first `<content>`.
#[expect(
    clippy::panic,
    reason = "fuzz invariant oracle: a violation must fail the replay test"
)]
fn xml_documents(label: &str, xml: &str) -> (usize, Option<String>) {
    let doc = roxmltree::Document::parse(xml)
        .unwrap_or_else(|error| panic!("{label}: not well-formed: {error}\n{xml}"));
    let documents: Vec<_> = doc
        .descendants()
        .filter(|node| node.has_tag_name("documents"))
        .flat_map(|node| {
            node.children()
                .filter(|child| child.has_tag_name("document"))
        })
        .collect();
    let content = documents.iter().find_map(|node| {
        node.children()
            .find(|child| child.has_tag_name("content"))
            .map(|content| {
                content
                    .descendants()
                    .filter(|child| child.is_text())
                    .filter_map(|child| child.text())
                    .collect::<String>()
            })
    });
    (documents.len(), content)
}

fn prompt_report(name: &str, text: &str, with_withheld: bool) -> rdump::SearchReport {
    let mut results = vec![rdump::SearchResult {
        path: PathBuf::from(name),
        matches: Vec::new(),
        content: text.to_string(),
        content_state: rdump::ContentState::Loaded,
        diagnostics: Vec::new(),
        metadata: rdump::SearchResultMetadata::default(),
    }];
    if with_withheld {
        results.push(rdump::SearchResult {
            path: PathBuf::from(format!("{name}.bin")),
            matches: Vec::new(),
            content: String::new(),
            content_state: rdump::ContentState::Skipped {
                reason: rdump::ContentSkipReason::Binary,
            },
            diagnostics: Vec::new(),
            metadata: rdump::SearchResultMetadata::default(),
        });
    }
    rdump::SearchReport {
        results,
        stats: rdump::SearchStats::default(),
        diagnostics: Vec::new(),
    }
}

#[expect(
    clippy::expect_used,
    reason = "fuzz invariant oracle: a violation must fail the replay test"
)]
fn render_prompt_report(report: &rdump::SearchReport, format: &rdump::Format) -> String {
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
        rdump::TimeFormat::default(),
    )
    .expect("render report");
    String::from_utf8(out).expect("rendered output is UTF-8")
}

/// The `prompt_output` harness's invariants for one input.
#[expect(
    clippy::panic,
    clippy::expect_used,
    reason = "fuzz invariant oracle: a violation must fail the replay test"
)]
fn check_prompt_output(name: &str, text: &str, full_template: &rdump::contracts::SearchResponse) {
    for (label, format) in [("xml", rdump::Format::Xml), ("pack", rdump::Format::Pack)] {
        let xml = render_prompt_report(&prompt_report(name, text, true), &format);
        let (count, content) = xml_documents(label, &xml);
        assert_eq!(count, 2, "{label}: document count\n{xml}");
        assert_eq!(
            content.as_deref(),
            Some(as_parsed(text).as_str()),
            "{label}: round trip"
        );
    }

    let markdown =
        render_prompt_report(&prompt_report(name, text, false), &rdump::Format::Markdown);
    let (_, rest) = markdown
        .split_once("\n---\n")
        .unwrap_or_else(|| panic!("markdown: no header\n{markdown}"));
    let fence_len = rest.chars().take_while(|&ch| ch == '`').count();
    let fence = "`".repeat(fence_len);
    let (opening, body) = rest
        .split_once('\n')
        .unwrap_or_else(|| panic!("markdown: unterminated opening fence\n{markdown}"));
    assert!(
        !opening.get(fence_len..).unwrap_or("").contains('`'),
        "markdown: backtick in info string"
    );
    let inner = body
        .strip_suffix(&format!("{fence}\n"))
        .unwrap_or_else(|| panic!("markdown: text not followed by its closing fence\n{markdown}"));
    let mut expected = text.to_string();
    if !text.is_empty() && !text.ends_with('\n') && !text.ends_with('\r') {
        expected.push('\n');
    }
    assert_eq!(inner, expected, "markdown: text changed inside its fence");
    let longest_run = text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
    assert!(
        fence_len > longest_run.max(2),
        "markdown: fence not longer than a backtick run"
    );

    let mut response = full_template.clone();
    if let Some(rdump::contracts::SearchItem::Full { path, content, .. }) =
        response.results.first_mut()
    {
        *path = name.to_string();
        *content = text.to_string();
    }
    let mut out = Vec::new();
    rdump::render::Renderer::render(&mut rdump::render::XmlRenderer, &response, &mut out)
        .expect("XmlRenderer writes to a Vec");
    let xml = String::from_utf8(out).expect("rendered output is UTF-8");
    let (count, content) = xml_documents("renderer", &xml);
    assert_eq!(count, 1, "renderer: document count\n{xml}");
    assert_eq!(
        content.as_deref(),
        Some(as_parsed(text).as_str()),
        "renderer: round trip"
    );
}

#[test]
fn prompt_output_fuzz_corpus_upholds_harness_invariants() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("a.rs"),
        "fn alpha() {\n    let marker = 1;\n}\n",
    )
    .expect("write template file");
    let request = rdump::contracts::SearchRequest {
        query: "contains:marker".to_string(),
        root: Some(dir.path().display().to_string()),
        output: Some(rdump::contracts::OutputMode::Full),
        ..Default::default()
    };
    let template = rdump::execute_search_request(&request).expect("template search");

    let inputs = checked_in_inputs_for(&corpus_dir_for("prompt_output"));
    assert!(
        inputs.len() >= 7,
        "expected the checked-in prompt_output seeds"
    );
    for path in inputs {
        let bytes = std::fs::read(&path).expect("read corpus input");
        let (name_bytes, text_bytes) = match bytes.iter().position(|&byte| byte == 0) {
            Some(index) => (bytes.get(..index), bytes.get(index + 1..)),
            None => (Some(&b"a.rs"[..]), Some(bytes.as_slice())),
        };
        let name: String = String::from_utf8_lossy(name_bytes.unwrap_or_default())
            .chars()
            .take(64)
            .collect();
        if name.trim_matches(['.', '/']).is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(text_bytes.unwrap_or_default()).into_owned();
        let label = path.display().to_string();
        let outcome = std::panic::catch_unwind(|| check_prompt_output(&name, &text, &template));
        assert!(outcome.is_ok(), "fuzz corpus input failed: {label}");
    }
}
