//! Contract tests for `rdump::pack::render_pack`, the library form of `--format pack`:
//! the same bytes as the CLI for the same inputs, limits that cut the pack and report the
//! next offset, per-document body cuts, and the options it rejects.
#![cfg(test)]

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

use rdump::contracts::{ErrorCode, SearchStatus};
use rdump::pack::{PackRequest, render_pack};
use rdump::{PackContent, PackStyle, SearchOptions, SearchRuntime};
use std::fs;
use std::path::Path;
use std::time::Duration;
use tempfile::tempdir;

fn three_files() -> tempfile::TempDir {
    let dir = tempdir().expect("create temp dir");
    fs::create_dir(dir.path().join("src")).expect("mkdir src");
    fs::write(dir.path().join("src/a.rs"), "// a comment\nfn a() {}\n").expect("write a.rs");
    fs::write(dir.path().join("src/b.rs"), "fn b() {}\n").expect("write b.rs");
    fs::write(dir.path().join("src/c.rs"), "fn c() {}\n").expect("write c.rs");
    dir
}

fn request(root: &Path, query: &str) -> PackRequest {
    PackRequest {
        query: query.to_string(),
        options: SearchOptions {
            root: root.to_path_buf(),
            ..SearchOptions::default()
        },
        ..PackRequest::default()
    }
}

fn pack(request: &PackRequest) -> rdump::pack::PackOutput {
    render_pack(&SearchRuntime::real_fs(), request, None).expect("render pack")
}

fn error_code(request: &PackRequest) -> Option<ErrorCode> {
    let error =
        render_pack(&SearchRuntime::real_fs(), request, None).expect_err("the request is rejected");
    rdump::request::explicit_error_code(&error)
}

/// Runs `rdump search --format pack ARGS --root ROOT` and returns its stdout.
fn cli_pack(root: &Path, args: &[&str]) -> String {
    let output = isolated::rdump()
        .arg("search")
        .args(args)
        .arg("--root")
        .arg(root)
        .env_remove("RDUMP_LOG_DIAGNOSTICS")
        .env_remove("RDUMP_MAX_SEARCH_MILLIS")
        .timeout(Duration::from_secs(60))
        .output()
        .expect("run rdump");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8 stdout")
}

/// CLI arguments and the library request that must render the same pack.
type Case = (&'static [&'static str], PackRequest);

#[test]
fn the_library_pack_is_byte_identical_to_the_cli_pack() {
    let dir = three_files();
    let root = dir.path();
    let cases: [Case; 3] = [
        (&["--format", "pack", "ext:rs"], request(root, "ext:rs")),
        (
            &["--format", "pack", "--pack-style", "markdown", "ext:rs"],
            PackRequest {
                style: PackStyle::Markdown,
                ..request(root, "ext:rs")
            },
        ),
        (
            &[
                "--format",
                "pack",
                "--remove-comments",
                "--token-budget",
                "60",
                "ext:rs",
            ],
            PackRequest {
                remove_comments: true,
                max_total_tokens: Some(60),
                ..request(root, "ext:rs")
            },
        ),
    ];
    for (args, request) in cases {
        let library = pack(&request).text;
        assert_eq!(library, cli_pack(root, args), "args {args:?}");
    }
}

#[test]
fn max_documents_cuts_the_pack_and_the_next_offset_continues_it() {
    let dir = three_files();
    let first = pack(&PackRequest {
        max_documents: Some(2),
        ..request(dir.path(), "ext:rs")
    });
    assert_eq!(first.summary.files, 2);
    assert_eq!(first.summary.total_files, 3);
    assert_eq!(first.summary.files_omitted, 1);
    assert_eq!(first.summary.next_offset, Some(2));
    assert_eq!(first.summary.status, SearchStatus::TruncatedSuccess);
    assert_eq!(
        first.summary.truncation_reason.as_deref(),
        Some("max_results")
    );
    assert!(first.text.contains("a.rs") && first.text.contains("b.rs"));
    assert!(!first.text.contains("c.rs"), "{}", first.text);

    let second = pack(&PackRequest {
        max_documents: Some(2),
        offset: 2,
        ..request(dir.path(), "ext:rs")
    });
    assert_eq!(second.summary.files, 1);
    assert_eq!(second.summary.offset, 2);
    assert_eq!(second.summary.next_offset, None);
    assert_eq!(second.summary.status, SearchStatus::FullSuccess);
    assert!(second.text.contains("c.rs") && !second.text.contains("a.rs"));
    assert!(
        second.text.contains("<document index=\"1\" path="),
        "each pack numbers its own documents: {}",
        second.text
    );
}

#[test]
fn the_byte_budget_bounds_the_whole_pack() {
    let dir = tempdir().expect("create temp dir");
    for name in ["a", "b", "c", "d"] {
        fs::write(
            dir.path().join(format!("{name}.rs")),
            "x".repeat(2_000) + "\n",
        )
        .expect("write file");
    }
    let budget = 5_000;
    let packed = pack(&PackRequest {
        max_total_bytes: Some(budget),
        ..request(dir.path(), "ext:rs")
    });
    assert!(
        packed.summary.files >= 1 && packed.summary.files < 4,
        "{:?}",
        packed.summary
    );
    assert!(
        packed.text.len() <= budget,
        "a pack of {} bytes exceeds its {budget}-byte budget",
        packed.text.len()
    );
    assert_eq!(packed.summary.pack_bytes, packed.text.len());
    assert_eq!(
        packed.summary.truncation_reason.as_deref(),
        Some("max_total_bytes")
    );
    assert_eq!(packed.summary.next_offset, Some(packed.summary.files));
}

#[test]
fn a_body_over_the_per_document_limit_is_cut_at_a_line_and_marked() {
    let dir = tempdir().expect("create temp dir");
    let text: String = (0..100).map(|line| format!("line {line:03}\n")).collect();
    fs::write(dir.path().join("long.rs"), &text).expect("write long.rs");
    for style in [PackStyle::Xml, PackStyle::Markdown] {
        let packed = pack(&PackRequest {
            style,
            max_body_bytes: Some(100),
            ..request(dir.path(), "ext:rs")
        });
        // Lines are 9 bytes: 11 whole lines (99 bytes) fit in 100.
        assert!(packed.text.contains("line 010\n"), "{}", packed.text);
        assert!(
            !packed.text.contains("line 011"),
            "cut at the last whole line within 100 bytes"
        );
        let marker = match style {
            PackStyle::Xml => " truncated=\"true\"",
            PackStyle::Markdown => ", truncated)",
        };
        assert!(packed.text.contains(marker), "{style:?}: {}", packed.text);
    }
    let whole = pack(&request(dir.path(), "ext:rs"));
    assert!(whole.text.contains("line 099") && !whole.text.contains("truncated"));
}

#[test]
fn contradictory_options_are_invalid_requests() {
    let dir = three_files();
    let base = request(dir.path(), "ext:rs");
    for (what, request) in [
        (
            "diff_base without diff",
            PackRequest {
                diff_base: Some("staged".to_string()),
                ..base.clone()
            },
        ),
        (
            "comment removal with snippets",
            PackRequest {
                remove_comments: true,
                content: PackContent::Snippets,
                ..base.clone()
            },
        ),
        (
            "empty-line removal with line numbers",
            PackRequest {
                remove_empty_lines: true,
                line_numbers: true,
                ..base.clone()
            },
        ),
    ] {
        assert_eq!(
            error_code(&request),
            Some(ErrorCode::InvalidRequest),
            "{what}"
        );
    }
}

#[test]
fn a_cancelled_pack_is_an_error_not_a_partial_pack() {
    let dir = three_files();
    let token = rdump::SearchCancellationToken::new();
    token.cancel();
    let error = render_pack(
        &SearchRuntime::real_fs(),
        &request(dir.path(), "ext:rs"),
        Some(token),
    )
    .expect_err("cancelled");
    assert_eq!(
        rdump::request::explicit_error_code(&error),
        Some(ErrorCode::SearchCancelled)
    );
}

#[test]
fn comment_removal_is_counted_in_the_summary() {
    let dir = tempdir().expect("create temp dir");
    fs::write(dir.path().join("a.rs"), "// gone\nfn a() {}\n").expect("write a.rs");
    fs::write(dir.path().join("b.unknownext"), "# kept\n").expect("write b");
    let packed = pack(&PackRequest {
        remove_comments: true,
        ..request(dir.path(), "name:a.rs | name:b.unknownext")
    });
    assert!(!packed.text.contains("// gone"), "{}", packed.text);
    assert_eq!(packed.summary.comments_kept, 1, "{:?}", packed.summary);
}

/// Five files of 2,000 `a`s: 500 tokens each under `bytes_div_4`, 250 under `o200k_base`.
fn five_runs_of_a() -> tempfile::TempDir {
    let dir = tempdir().expect("create temp dir");
    for name in ["a", "b", "c", "d", "e"] {
        fs::write(dir.path().join(format!("{name}.txt")), "a".repeat(2_000)).expect("write");
    }
    dir
}

#[cfg(not(feature = "tokenizer"))]
#[test]
fn o200k_is_an_invalid_request_without_the_tokenizer_feature() {
    let dir = five_runs_of_a();
    assert_eq!(
        error_code(&PackRequest {
            token_estimator: Some(rdump::contracts::TokenEstimatorKind::O200kBase),
            ..request(dir.path(), "ext:txt")
        }),
        Some(ErrorCode::InvalidRequest)
    );
}

#[cfg(feature = "tokenizer")]
#[test]
fn the_pack_counts_and_budgets_with_the_selected_estimator() {
    let dir = five_runs_of_a();
    let o200k = Some(rdump::contracts::TokenEstimatorKind::O200kBase);
    let counter = rdump::tokens::TokenCounter::new(rdump::contracts::TokenEstimatorKind::O200kBase)
        .expect("tokenizer feature");

    let bytes = pack(&request(dir.path(), "ext:txt"));
    assert_eq!(bytes.summary.token_estimator, "bytes_div_4");
    let exact = pack(&PackRequest {
        token_estimator: o200k,
        ..request(dir.path(), "ext:txt")
    });
    assert_eq!(exact.summary.token_estimator, "o200k_base");
    assert_eq!(exact.summary.estimated_tokens, counter.count(&exact.text));
    assert!(
        exact
            .text
            .contains("<estimated_tokens estimator=\"o200k_base\">"),
        "{}",
        exact.text
    );
    assert_eq!(
        exact.text.matches(" tokens=\"250\">").count(),
        5,
        "{}",
        exact.text
    );

    // A budget with room for every document counted exactly (the budget charges each
    // document its tree lines as if no directory were shared, hence the margin), but
    // well under the bytes estimate of the same pack, keeps everything only when
    // counting exactly.
    let budget = exact.summary.estimated_tokens + 600;
    assert!(
        bytes.summary.estimated_tokens > budget + 300,
        "{:?}",
        bytes.summary
    );
    let cut = pack(&PackRequest {
        max_total_tokens: Some(budget),
        ..request(dir.path(), "ext:txt")
    });
    assert!(cut.summary.files < 5, "{:?}", cut.summary);
    assert_eq!(
        cut.summary.truncation_reason.as_deref(),
        Some("token_budget")
    );
    let kept = pack(&PackRequest {
        max_total_tokens: Some(budget),
        token_estimator: o200k,
        ..request(dir.path(), "ext:txt")
    });
    assert_eq!(kept.summary.files, 5, "{:?}", kept.summary);
    assert!(
        kept.summary.estimated_tokens <= budget,
        "{:?}",
        kept.summary
    );
}
