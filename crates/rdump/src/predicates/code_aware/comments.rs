//! Comment removal (`--remove-comments`, [`crate::content::strip_comments`]).
//!
//! A file's language profile is selected the same way as for semantic predicates and
//! outlines (override, SQL dialect, extension, shebang), its parse goes through the parse
//! gate and stops at the semantic deadline or on cancellation, and every node whose kind is
//! one of [`COMMENT_KINDS`] is removed. Strings are separate nodes, so text such as `"//"`
//! inside a string literal is never touched. Removal keeps every line break, so line
//! numbers and match lines stay true; an inline comment between two tokens becomes a
//! space, and whitespace left at the end of a line by a removed comment is trimmed. A
//! leading `#!` line is kept. When the parse cannot run (unsupported language, budget,
//! failure) the text is returned unchanged with the reason, never dropped.

use super::{CodeAwareSettings, execution, selection};
use crate::SearchDiagnostic;
use crate::content::{CommentRemoval, LoadedContent};
use crate::evaluator::FileContext;
use crate::predicates::code_aware::outline::OutlineSource;
use anyhow::Result;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;
use tree_sitter::Tree;

/// Node kinds that are comments in the bundled grammars: `comment` (most), Rust's, Java's
/// and Scala's `line_comment`/`block_comment`, Swift's `multiline_comment`, the
/// JavaScript family's `html_comment` (`<!--` lines), CSS's `js_comment` (`//` lines), and
/// SQL's `marginalia` (`/* */` blocks; SQL `--` lines are `comment`). Child kinds (`doc_comment`, Lua's `comment_content`) are inside these and removed with
/// them; SQL's `comment_statement`/`keyword_comment` are `COMMENT ON` code, not comments.
pub(crate) const COMMENT_KINDS: [&str; 7] = [
    "comment",
    "line_comment",
    "block_comment",
    "multiline_comment",
    "html_comment",
    "js_comment",
    "marginalia",
];

/// How often (in visited nodes) the walk checks the deadline and cancellation.
const STOP_CHECK_INTERVAL: usize = 1024;

/// A file's text with its comments removed, or unchanged with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StrippedFile {
    /// The text after removal (the original text when nothing was removed).
    pub(crate) text: String,
    /// What happened.
    pub(crate) removal: CommentRemoval,
    /// Diagnostics recorded while selecting the profile or parsing.
    pub(crate) diagnostics: Vec<SearchDiagnostic>,
}

/// Removes the comments of `source`'s loaded content.
///
/// # Errors
///
/// Returns an error when a strict semantic mode rejects the file's parse, as a semantic
/// predicate would.
pub(crate) fn strip_file(
    source: OutlineSource<'_>,
    settings: &CodeAwareSettings,
) -> Result<StrippedFile> {
    let OutlineSource {
        display_path,
        resolved_path,
        backend,
        content,
        ..
    } = source;
    let original = Arc::clone(&content.content);
    let extension = resolved_path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_lowercase();
    let mut context =
        FileContext::with_loaded_content(display_path, resolved_path, backend, content);
    let unchanged = |removal, file: &mut FileContext| StrippedFile {
        text: original.to_string(),
        removal,
        diagnostics: file.take_diagnostics(),
    };
    if !context.content_state()?.is_loaded() {
        return Ok(unchanged(CommentRemoval::ContentUnavailable, &mut context));
    }
    let Some((profile_key, profile)) =
        selection::select_language_profile(settings, &extension, &mut context)?
    else {
        return Ok(unchanged(CommentRemoval::UnsupportedLanguage, &mut context));
    };
    let Some(plan) =
        execution::resolve_execution_plan(&mut context, profile_key, profile, settings)?
    else {
        let removal = if context
            .take_semantic_skip_reasons()
            .contains(&crate::SemanticSkipReason::BudgetExhausted)
        {
            CommentRemoval::BudgetExhausted
        } else {
            CommentRemoval::NotParsed
        };
        return Ok(unchanged(removal, &mut context));
    };
    let deadline = settings.semantic_deadline();
    let stop =
        || deadline.is_some_and(|deadline| Instant::now() >= deadline) || settings.is_cancelled();
    let Some(ranges) = comment_ranges(&plan.tree, original.as_bytes(), stop) else {
        return Ok(unchanged(CommentRemoval::BudgetExhausted, &mut context));
    };
    let _skips = context.take_semantic_skip_reasons();
    Ok(StrippedFile {
        text: remove_ranges(&original, &ranges),
        removal: CommentRemoval::Removed {
            comments: ranges.len(),
        },
        diagnostics: context.take_diagnostics(),
    })
}

/// Removes the comments of a materialized `result`'s loaded content.
///
/// # Errors
///
/// Same as [`strip_file`].
pub(crate) fn strip_result(
    result: &crate::SearchResult,
    backend: Arc<dyn crate::backend::SearchBackend>,
    settings: &CodeAwareSettings,
) -> Result<StrippedFile> {
    strip_file(
        OutlineSource {
            display_path: result.path.clone(),
            resolved_path: result.file_identity().resolved_path.clone(),
            backend,
            content: LoadedContent {
                content: Arc::from(result.content.as_str()),
                state: result.content_state,
                diagnostics: Vec::new(),
            },
            matches: &[],
        },
        settings,
    )
}

/// Whether `node` is a literal: a string, an attribute value or raw text. Some grammars
/// (tree-sitter-html) lex `<!-- -->` inside a quoted attribute value as a comment; such
/// text is the literal's, so it is kept.
fn is_literal(node: tree_sitter::Node<'_>) -> bool {
    let kind = node.kind();
    kind.contains("string") || kind.contains("attribute_value") || kind == "raw_text"
}

/// The byte ranges of `tree`'s comments in document order (a comment's children are not
/// visited), skipping a leading `#!` line and comment nodes inside literals. `None` when
/// `stop` fired before or during the walk.
fn comment_ranges(
    tree: &Tree,
    source: &[u8],
    stop: impl Fn() -> bool,
) -> Option<Vec<Range<usize>>> {
    if stop() {
        return None;
    }
    let mut ranges = Vec::new();
    let mut cursor = tree.walk();
    let mut visited = 0usize;
    // Whether each ancestor of the cursor's node, or one above it, is a literal: tracked
    // along the walk because `Node::parent` costs the node's depth, which made a nested
    // file with a comment at every level cubic.
    let mut in_literal: Vec<bool> = Vec::new();
    loop {
        let node = cursor.node();
        visited += 1;
        if visited.is_multiple_of(STOP_CHECK_INTERVAL) && stop() {
            return None;
        }
        let inside_literal = in_literal.last().copied().unwrap_or(false);
        let is_comment = node.is_named() && COMMENT_KINDS.contains(&node.kind());
        if is_comment && !inside_literal {
            let range = node.byte_range();
            let shebang = range.start == 0 && source.starts_with(b"#!");
            if !shebang && !range.is_empty() {
                ranges.push(range);
            }
        }
        if !is_comment && cursor.goto_first_child() {
            in_literal.push(inside_literal || is_literal(node));
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return Some(ranges);
            }
            let _ = in_literal.pop();
        }
    }
}

/// `text` without `ranges` (sorted, non-overlapping): each removed range keeps its line
/// breaks; an inline one between two non-space characters becomes a space; spaces and
/// tabs left at the end of a line by a removal are trimmed. A range that does not fall on
/// character boundaries is kept.
fn remove_ranges(text: &str, ranges: &[Range<usize>]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for range in ranges {
        let (Some(before), Some(comment)) = (text.get(last..range.start), text.get(range.clone()))
        else {
            continue;
        };
        out.push_str(before);
        let breaks: String = comment
            .chars()
            .filter(|ch| matches!(ch, '\n' | '\r'))
            .collect();
        let next = text.get(range.end..).and_then(|rest| rest.chars().next());
        let ends_line = !breaks.is_empty() || next.is_none_or(|ch| matches!(ch, '\n' | '\r'));
        if ends_line {
            let trimmed = out.trim_end_matches([' ', '\t']).len();
            out.truncate(trimmed);
        } else if out
            .chars()
            .next_back()
            .is_some_and(|ch| !ch.is_whitespace())
            && next.is_some_and(|ch| !ch.is_whitespace())
        {
            out.push(' ');
        }
        out.push_str(&breaks);
        last = range.end;
    }
    out.push_str(text.get(last..).unwrap_or_default());
    out
}

/// `text` without its lines that are empty or hold only whitespace.
pub(crate) fn remove_blank_lines(text: &str) -> String {
    text.split_inclusive('\n')
        .filter(|line| !line.trim().is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Strips `text` as a file named `name`.
    fn strip(name: &str, text: &str) -> StrippedFile {
        strip_file(
            OutlineSource {
                display_path: PathBuf::from(name),
                resolved_path: PathBuf::from(name),
                backend: Arc::new(crate::backend::RealFsSearchBackend),
                content: LoadedContent {
                    content: Arc::from(text),
                    state: crate::ContentState::Loaded,
                    diagnostics: Vec::new(),
                },
                matches: &[],
            },
            &CodeAwareSettings::default(),
        )
        .expect("strip")
    }

    /// One file per supported language: `COMMENT` sentinels must disappear, `KEEP`
    /// sentinels (code and strings, including `//`, `#` and `--` inside strings) must stay.
    const CASES: &[(&str, &str)] = &[
        (
            "a.rs",
            "// COMMENT1\nfn keep() { let s = \"// KEEP1\"; } /* COMMENT2 */\n/// COMMENT3\nfn KEEP2() {}\n",
        ),
        (
            "a.py",
            "# COMMENT1\ndef KEEP1():\n    s = \"# KEEP2\"  # COMMENT2\n",
        ),
        (
            "a.js",
            "// COMMENT1\nconst KEEP1 = \"// KEEP2\"; /* COMMENT2 */\n",
        ),
        (
            "a.ts",
            "// COMMENT1\nconst KEEP1: string = \"/* KEEP2 */\"; // COMMENT2\n",
        ),
        (
            "a.jsx",
            "// COMMENT1\nconst KEEP1 = <div>{/* COMMENT2 */}KEEP2</div>;\n",
        ),
        ("a.tsx", "// COMMENT1\nconst KEEP1 = \"// KEEP2\";\n"),
        (
            "a.go",
            "// COMMENT1\npackage main\nvar KEEP1 = \"// KEEP2\" /* COMMENT2 */\n",
        ),
        (
            "A.java",
            "// COMMENT1\nclass KEEP1 { String s = \"/* KEEP2 */\"; /* COMMENT2 */ }\n",
        ),
        (
            "a.c",
            "// COMMENT1\nint KEEP1 = 1; /* COMMENT2 */ char *s = \"// KEEP2\";\n",
        ),
        (
            "a.cpp",
            "// COMMENT1\nint KEEP1() { return 0; } /* COMMENT2 */ auto s = \"// KEEP2\";\n",
        ),
        (
            "a.cs",
            "// COMMENT1\nclass KEEP1 { string s = \"// KEEP2\"; /* COMMENT2 */ }\n",
        ),
        (
            "a.php",
            "<?php\n// COMMENT1\n$KEEP1 = \"# KEEP2\"; # COMMENT2\n/* COMMENT3 */\n",
        ),
        ("a.rb", "# COMMENT1\nKEEP1 = \"# KEEP2\" # COMMENT2\n"),
        (
            "a.sh",
            "#!/bin/sh\n# COMMENT1\necho \"# KEEP1\" # COMMENT2\nKEEP2=1\n",
        ),
        (
            "a.lua",
            "-- COMMENT1\nlocal KEEP1 = \"-- KEEP2\" --[[ COMMENT2 ]]\n",
        ),
        ("a.ml", "(* COMMENT1 *)\nlet keep1 = \"(* KEEP2 *)\"\n"),
        (
            "a.scala",
            "// COMMENT1\nobject KEEP1 { val s = \"// KEEP2\" /* COMMENT2 */ }\n",
        ),
        (
            "a.swift",
            "// COMMENT1\nlet KEEP1 = \"// KEEP2\" /* COMMENT2 */\n",
        ),
        ("a.hs", "-- COMMENT1\nkeep1 = \"-- KEEP2\" {- COMMENT2 -}\n"),
        (
            "a.ex",
            "# COMMENT1\ndefmodule KEEP1 do\n  @s \"# KEEP2\" # COMMENT2\nend\n",
        ),
        ("a.zig", "// COMMENT1\nconst KEEP1 = \"// KEEP2\";\n"),
        (
            "a.html",
            "<!-- COMMENT1 -->\n<p title=\"<!-- KEEP1 -->\">KEEP2</p>\n",
        ),
        (
            "a.css",
            "/* COMMENT1 */\n.KEEP1 { content: \"/* KEEP2 */\"; }\n",
        ),
        (
            "a.sql",
            "-- COMMENT1\nSELECT 'KEEP1 -- KEEP2' FROM t; /* COMMENT2 */\n",
        ),
    ];

    #[test]
    fn comments_go_and_code_and_strings_stay_in_every_language() {
        for (name, text) in CASES {
            let stripped = strip(name, text);
            assert!(
                matches!(stripped.removal, CommentRemoval::Removed { comments } if comments > 0),
                "{name}: {:?}",
                stripped.removal
            );
            assert!(
                !stripped.text.contains("COMMENT"),
                "{name}: {}",
                stripped.text
            );
            for keep in ["KEEP1", "KEEP2"] {
                assert_eq!(
                    stripped.text.matches(keep).count(),
                    text.matches(keep).count(),
                    "{name}: {keep} in {}",
                    stripped.text
                );
            }
            assert_eq!(
                stripped.text.lines().count(),
                text.lines().count(),
                "{name}: line count changed: {}",
                stripped.text
            );
        }
    }

    #[test]
    fn line_breaks_stay_inline_comments_become_spaces_and_tails_are_trimmed() {
        let text = "fn a() {}   // tail\n/* one\ntwo */ fn b() {}\nlet x = 1/*gap*/+2;\n";
        let stripped = strip("a.rs", text);
        assert_eq!(stripped.text, "fn a() {}\n\n fn b() {}\nlet x = 1 +2;\n");
    }

    /// A comment at every level of deep nesting: finding whether each sits in a literal
    /// once climbed the tree from the comment (cubic; depth 1000 took 35 s).
    #[test]
    fn deeply_nested_comments_are_removed_in_one_walk() {
        let depth = 3000;
        let text = format!(
            "{}f(\"/* kept */\");{}\n",
            "function a() { /* c */ ".repeat(depth),
            "}".repeat(depth)
        );
        let stripped = strip("a.js", &text);
        assert_eq!(
            stripped.removal,
            CommentRemoval::Removed { comments: depth }
        );
        assert!(stripped.text.contains("\"/* kept */\""));
    }

    #[test]
    fn a_shebang_line_is_kept() {
        let stripped = strip("run.py", "#!/usr/bin/env python3\n# gone\nprint(1)\n");
        assert_eq!(stripped.text, "#!/usr/bin/env python3\n\nprint(1)\n");
    }

    #[test]
    fn text_without_a_profile_is_returned_unchanged() {
        let stripped = strip("notes.txt", "// not code\n");
        assert_eq!(stripped.text, "// not code\n");
        assert_eq!(stripped.removal, CommentRemoval::UnsupportedLanguage);
    }

    #[test]
    fn an_expired_budget_returns_the_text_unchanged_and_says_so() {
        let settings = CodeAwareSettings {
            semantic_budget_ms: Some(0),
            ..CodeAwareSettings::default()
        };
        let text = "// kept\nfn a() {}\n";
        let stripped = strip_file(
            OutlineSource {
                display_path: PathBuf::from("a.rs"),
                resolved_path: PathBuf::from("a.rs"),
                backend: Arc::new(crate::backend::RealFsSearchBackend),
                content: LoadedContent {
                    content: Arc::from(text),
                    state: crate::ContentState::Loaded,
                    diagnostics: Vec::new(),
                },
                matches: &[],
            },
            &settings,
        )
        .expect("strip");
        assert_eq!(stripped.text, text);
        assert_eq!(stripped.removal, CommentRemoval::BudgetExhausted);
    }

    #[test]
    fn blank_lines_are_removed_and_other_lines_keep_their_endings() {
        assert_eq!(remove_blank_lines("a\n\n  \t\nb\r\n\r\nc"), "a\nb\r\nc");
    }
}
