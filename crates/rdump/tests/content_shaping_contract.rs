//! Contract tests for `--remove-comments` and `--remove-empty-lines`: which formats accept
//! them, what they do to file text in `xml`, `markdown` and `pack`, how a file whose
//! comments could not be removed is marked, and that the token budget sees the shaped text.

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

use std::fs;
use std::path::Path;
use std::process::Output;
use std::time::Duration;
use tempfile::TempDir;

const RUST: &str = "// header comment\nfn main() {\n    let url = \"https://example.com\"; // trailing\n\n    /* block\n       comment */\n    println!(\"{url}\");\n}\n";

/// Runs `rdump search ARGS` in `dir`.
#[expect(
    clippy::expect_used,
    reason = "test helper; a spawn failure should abort the test"
)]
fn search(dir: &Path, args: &[&str]) -> Output {
    isolated::rdump()
        .arg("search")
        .args(args)
        .current_dir(dir)
        .env_remove("RDUMP_LOG_DIAGNOSTICS")
        .env_remove("RDUMP_MAX_SEARCH_MILLIS")
        .timeout(Duration::from_secs(60))
        .output()
        .expect("run rdump")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Runs a search that must succeed and returns its stdout.
#[expect(
    clippy::expect_used,
    reason = "test helper; non-UTF-8 output should abort the test"
)]
fn run(dir: &Path, args: &[&str]) -> String {
    let output = search(dir, args);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    String::from_utf8(output.stdout).expect("utf-8 stdout")
}

#[expect(
    clippy::expect_used,
    reason = "test fixture helper; a setup failure should abort the test"
)]
fn fixture(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().expect("create temp dir");
    for (name, text) in files {
        fs::write(dir.path().join(name), text).expect("write fixture");
    }
    dir
}

/// The `<content>` text and `comments` attribute of the one XML document for `path`.
#[expect(
    clippy::expect_used,
    reason = "test helper; a malformed or missing document should abort the test"
)]
fn xml_document(xml: &str, path: &str) -> (String, Option<String>) {
    let doc = roxmltree::Document::parse(xml).expect("well-formed XML");
    let document = doc
        .descendants()
        .find(|node| {
            node.has_tag_name("document")
                && node
                    .attribute("path")
                    .is_some_and(|shown| shown.trim_start_matches("./") == path)
        })
        .expect("document");
    let content = document
        .descendants()
        .find(|node| node.has_tag_name("content"))
        .map(|node| {
            node.children()
                .filter(roxmltree::Node::is_text)
                .filter_map(|text| text.text())
                .collect()
        })
        .unwrap_or_default();
    (content, document.attribute("comments").map(str::to_string))
}

#[test]
fn xml_output_drops_comments_and_keeps_strings_and_line_numbers() {
    let dir = fixture(&[("main.rs", RUST)]);
    let xml = run(
        dir.path(),
        &["--format", "xml", "--remove-comments", "ext:rs"],
    );
    let (content, comments) = xml_document(&xml, "main.rs");
    assert_eq!(comments.as_deref(), Some("removed"));
    assert_eq!(
        content,
        "\nfn main() {\n    let url = \"https://example.com\";\n\n\n\n    println!(\"{url}\");\n}\n"
    );
    assert_eq!(content.lines().count(), RUST.lines().count());
}

#[test]
fn empty_lines_go_too_when_asked() {
    let dir = fixture(&[("main.rs", RUST)]);
    let xml = run(
        dir.path(),
        &[
            "--format",
            "xml",
            "--remove-comments",
            "--remove-empty-lines",
            "ext:rs",
        ],
    );
    let (content, _) = xml_document(&xml, "main.rs");
    assert_eq!(
        content,
        "fn main() {\n    let url = \"https://example.com\";\n    println!(\"{url}\");\n}\n"
    );
}

#[test]
fn markdown_and_pack_output_are_shaped_the_same_way() {
    let dir = fixture(&[("main.rs", RUST)]);
    let markdown = run(
        dir.path(),
        &["--format", "markdown", "--remove-comments", "ext:rs"],
    );
    assert!(!markdown.contains("comment"), "{markdown}");
    assert!(
        markdown.contains("\"https://example.com\";\n"),
        "{markdown}"
    );

    let pack = run(
        dir.path(),
        &[
            "--format",
            "pack",
            "--pack-style",
            "markdown",
            "--remove-comments",
            "ext:rs",
        ],
    );
    assert!(pack.contains(", comments: removed)"), "{pack}");
    assert!(!pack.contains("// trailing"), "{pack}");
}

#[test]
fn a_file_without_a_grammar_keeps_its_comments_and_says_so() {
    let dir = fixture(&[
        ("notes.txt", "# not a comment to rdump\n"),
        ("main.rs", RUST),
    ]);
    let output = search(
        dir.path(),
        &["--format", "xml", "--remove-comments", "ext:txt | ext:rs"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let xml = String::from_utf8_lossy(&output.stdout).into_owned();
    let (content, comments) = xml_document(&xml, "notes.txt");
    assert_eq!(content, "# not a comment to rdump\n");
    assert_eq!(comments.as_deref(), Some("kept"));
    assert!(
        stderr(&output).contains(
            "Warning: --remove-comments kept the comments of 1 file(s) (1 unsupported_language)"
        ),
        "{}",
        stderr(&output)
    );
}

#[test]
fn the_token_budget_sees_the_text_without_comments() {
    let long_comment = format!("// {}\n", "x".repeat(4_000));
    let dir = fixture(&[
        ("a.rs", &format!("{long_comment}fn a() {{}}\n")),
        ("b.rs", "fn b() {}\n"),
    ]);
    let count = |xml: &str| xml.matches("<document ").count();
    let plain = run(
        dir.path(),
        &["--format", "xml", "--token-budget", "200", "ext:rs"],
    );
    let stripped = run(
        dir.path(),
        &[
            "--format",
            "xml",
            "--remove-comments",
            "--token-budget",
            "200",
            "ext:rs",
        ],
    );
    assert_eq!(count(&plain), 1, "{plain}");
    assert_eq!(count(&stripped), 2, "{stripped}");
}

#[test]
fn the_flags_are_rejected_where_they_would_not_apply() {
    let dir = fixture(&[("main.rs", RUST)]);
    for (args, message) in [
        (
            vec!["--format", "cat", "--remove-comments", "ext:rs"],
            "--remove-comments applies to --format xml, markdown, or pack with full content",
        ),
        (
            vec!["--format", "json", "--remove-empty-lines", "ext:rs"],
            "--remove-empty-lines applies to --format xml, markdown, or pack with full content",
        ),
        (
            vec!["--remove-comments", "ext:rs"],
            "--remove-comments applies to",
        ),
        (
            vec![
                "--format",
                "pack",
                "--pack-content",
                "snippets",
                "--remove-comments",
                "ext:rs",
            ],
            "--remove-comments applies to",
        ),
        (
            vec![
                "--format",
                "xml",
                "--remove-empty-lines",
                "--line-numbers",
                "ext:rs",
            ],
            "--remove-empty-lines cannot be combined with --line-numbers",
        ),
    ] {
        let output = search(dir.path(), &args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(
            stderr(&output).contains(message),
            "{args:?}: {}",
            stderr(&output)
        );
    }
}
