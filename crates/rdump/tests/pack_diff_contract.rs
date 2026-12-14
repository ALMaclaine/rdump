//! Contract tests for `rdump search --format pack --pack-diff`: which base is used, which
//! files carry a diff or an untracked status, hostile file names and repository config,
//! the per-file cap, the token budget, and the errors.
//!
//! Each test builds a throwaway git repository. When `git` is not on `PATH` the tests print
//! why and pass without checking anything; CI has git, so they run there.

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
use std::process::{Command, Output};
use std::time::Duration;
use tempfile::TempDir;

/// Whether a usable `git` is on `PATH`.
fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Returns from the test, saying why, when git is not on `PATH`.
macro_rules! require_git {
    () => {
        if !git_available() {
            eprintln!("skipping: git is not on PATH");
            return;
        }
    };
}

/// Runs `git args` in `dir` with a fixed identity and no user or system config.
#[expect(
    clippy::expect_used,
    reason = "test fixture helper; a setup failure should abort the test"
)]
fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[expect(
    clippy::expect_used,
    reason = "test fixture helper; a setup failure should abort the test"
)]
fn write(dir: &Path, path: &str, content: &str) {
    let path = dir.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture dir");
    }
    fs::write(path, content).expect("write fixture");
}

/// A repository with two commits and then, uncommitted:
/// - `modified.rs` changed in the working tree (`+worktree change`),
/// - `staged.rs` changed in the index (`+staged change`),
/// - `untracked.rs` new and not ignored,
/// - `clean.rs` untouched since the first commit,
/// - `history.rs` changed by the second commit (`+second commit`).
#[expect(
    clippy::expect_used,
    reason = "test fixture helper; a setup failure should abort the test"
)]
fn fixture() -> TempDir {
    let dir = tempfile::tempdir().expect("create temp dir");
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    for path in ["modified.rs", "staged.rs", "clean.rs", "history.rs"] {
        write(root, path, "fn original() {}\n");
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "first"]);
    write(root, "history.rs", "fn original() {}\n// second commit\n");
    git(root, &["commit", "-q", "-am", "second"]);
    write(
        root,
        "modified.rs",
        "fn original() {}\n// worktree change\n",
    );
    write(root, "staged.rs", "fn original() {}\n// staged change\n");
    git(root, &["add", "staged.rs"]);
    write(root, "untracked.rs", "fn new() {}\n");
    dir
}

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

/// Runs a pack search that must succeed and returns its stdout.
#[expect(
    clippy::expect_used,
    reason = "test helper; non-UTF-8 output should abort the test"
)]
fn pack(dir: &Path, args: &[&str]) -> String {
    let output = search(dir, args);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    String::from_utf8(output.stdout).expect("utf-8 stdout")
}

/// One parsed `<document>`: its path, status, and diff text (`None` without a diff).
#[derive(Debug, PartialEq, Eq)]
struct Doc {
    path: String,
    status: Option<String>,
    diff: Option<String>,
    truncated: bool,
}

/// The documents of an XML pack, sorted by path.
#[expect(
    clippy::expect_used,
    reason = "test helper; a malformed pack should abort the test"
)]
fn documents(xml: &str) -> Vec<Doc> {
    let doc = roxmltree::Document::parse(xml).expect("well-formed pack");
    let mut docs: Vec<Doc> = doc
        .descendants()
        .filter(|node| node.has_tag_name("document"))
        .map(|node| {
            let diff = node.children().find(|child| child.has_tag_name("diff"));
            Doc {
                path: node
                    .attribute("path")
                    .unwrap_or_default()
                    .trim_start_matches("./")
                    .to_string(),
                status: node.attribute("status").map(str::to_string),
                diff: diff.map(|diff| {
                    diff.children()
                        .filter(roxmltree::Node::is_text)
                        .filter_map(|text| text.text())
                        .collect()
                }),
                truncated: diff.is_some_and(|diff| diff.attribute("truncated") == Some("true")),
            }
        })
        .collect();
    docs.sort_by(|left, right| left.path.cmp(&right.path));
    docs
}

#[expect(
    clippy::panic,
    reason = "test helper; a missing document should abort the test"
)]
fn doc<'a>(docs: &'a [Doc], path: &str) -> &'a Doc {
    docs.iter()
        .find(|doc| doc.path == path)
        .unwrap_or_else(|| panic!("no document for {path}: {docs:?}"))
}

/// The `<diff_base>` of an XML pack.
#[expect(
    clippy::expect_used,
    reason = "test helper; a malformed pack should abort the test"
)]
fn diff_base(xml: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).expect("well-formed pack");
    doc.descendants()
        .find(|node| node.has_tag_name("diff_base"))
        .and_then(|node| node.text())
        .map(str::to_string)
}

/// Each `<diff>`'s `tokens` and the pack's estimator follow `--token-estimator`.
#[cfg(feature = "tokenizer")]
#[test]
fn diff_tokens_are_counted_with_the_selected_estimator() {
    require_git!();
    let repo = fixture();
    let xml = pack(
        repo.path(),
        &[
            "--format",
            "pack",
            "--pack-diff",
            "--token-estimator",
            "o200k",
            "ext:rs",
        ],
    );
    let counter = rdump::tokens::TokenCounter::new(rdump::tokens::TokenEstimatorKind::O200kBase)
        .expect("tokenizer feature");
    let parsed = roxmltree::Document::parse(&xml).expect("well-formed pack");
    let mut diffs = 0;
    for node in parsed
        .descendants()
        .filter(|node| node.has_tag_name("diff"))
    {
        let text: String = node
            .children()
            .filter(roxmltree::Node::is_text)
            .filter_map(|text| text.text())
            .collect();
        let tokens: Option<usize> = node
            .attribute("tokens")
            .and_then(|value| value.parse().ok());
        assert_eq!(tokens, Some(counter.count(&text)), "{text}");
        assert_ne!(
            tokens,
            Some(rdump::tokens::estimate_tokens(&text)),
            "{text}"
        );
        diffs += 1;
    }
    assert!(diffs >= 2, "{xml}");
    assert!(
        xml.contains("<estimated_tokens estimator=\"o200k_base\">"),
        "{xml}"
    );
}

#[test]
fn worktree_diffs_cover_the_index_and_working_tree_and_mark_untracked_files() {
    require_git!();
    let repo = fixture();
    let xml = pack(repo.path(), &["--format", "pack", "--pack-diff", "ext:rs"]);
    assert_eq!(diff_base(&xml).as_deref(), Some("worktree"));
    let docs = documents(&xml);
    let modified = doc(&docs, "modified.rs");
    assert_eq!(modified.status.as_deref(), Some("modified"));
    let diff = modified.diff.as_deref().unwrap_or_default();
    assert!(
        diff.starts_with("diff --git a/modified.rs b/modified.rs\n"),
        "{diff}"
    );
    assert!(diff.contains("+// worktree change\n"), "{diff}");
    assert!(!modified.truncated);
    let staged = doc(&docs, "staged.rs");
    assert!(
        staged
            .diff
            .as_deref()
            .is_some_and(|text| text.contains("+// staged change")),
        "{staged:?}"
    );
    assert_eq!(
        doc(&docs, "untracked.rs"),
        &Doc {
            path: "untracked.rs".to_string(),
            status: Some("untracked".to_string()),
            diff: None,
            truncated: false,
        }
    );
    for clean in ["clean.rs", "history.rs"] {
        let clean = doc(&docs, clean);
        assert_eq!(
            (clean.status.as_deref(), clean.diff.as_deref()),
            (None, None)
        );
    }
}

#[test]
fn the_query_s_changed_scope_is_the_diff_base() {
    require_git!();
    let repo = fixture();
    let xml = pack(
        repo.path(),
        &["--format", "pack", "--pack-diff", "changed:staged"],
    );
    assert_eq!(diff_base(&xml).as_deref(), Some("staged"));
    let docs = documents(&xml);
    assert_eq!(
        docs.iter().map(|doc| doc.path.as_str()).collect::<Vec<_>>(),
        ["staged.rs"]
    );
    assert!(
        doc(&docs, "staged.rs")
            .diff
            .as_deref()
            .is_some_and(|diff| diff.contains("+// staged change"))
    );
}

#[test]
fn an_explicit_base_overrides_the_query() {
    require_git!();
    let repo = fixture();
    let xml = pack(
        repo.path(),
        &[
            "--format",
            "pack",
            "--pack-diff",
            "--pack-diff-base",
            "HEAD~1",
            "changed:staged | ext:rs",
        ],
    );
    assert_eq!(diff_base(&xml).as_deref(), Some("HEAD~1"));
    let docs = documents(&xml);
    // Against the first commit, the second commit's change is part of the diff.
    assert!(
        doc(&docs, "history.rs")
            .diff
            .as_deref()
            .is_some_and(|text| text.contains("+// second commit")),
        "{docs:?}"
    );
    assert_eq!(doc(&docs, "clean.rs").diff, None);
}

#[test]
fn markdown_packs_put_the_diff_in_a_diff_fence() {
    require_git!();
    let repo = fixture();
    let markdown = pack(
        repo.path(),
        &[
            "--format",
            "pack",
            "--pack-style",
            "markdown",
            "--pack-diff",
            "path:modified.rs",
        ],
    );
    assert!(markdown.contains("diff_base: worktree\n"), "{markdown}");
    assert!(markdown.contains(", status: modified)"), "{markdown}");
    assert!(
        markdown.contains(
            "Diff against worktree:\n\n```diff\ndiff --git a/modified.rs b/modified.rs\n"
        ),
        "{markdown}"
    );
}

#[test]
fn a_diff_over_the_per_file_limit_is_cut_and_marked() {
    require_git!();
    let repo = fixture();
    let big = "// line of a large change\n".repeat(20_000);
    write(
        repo.path(),
        "modified.rs",
        &format!("fn original() {{}}\n{big}"),
    );
    let xml = pack(
        repo.path(),
        &["--format", "pack", "--pack-diff", "path:modified.rs"],
    );
    let docs = documents(&xml);
    let modified = doc(&docs, "modified.rs");
    assert!(modified.truncated, "{modified:?}");
    let diff = modified.diff.as_deref().unwrap_or_default();
    assert!(diff.len() <= 256 * 1024, "{} bytes", diff.len());
    assert!(diff.ends_with('\n'));
}

#[test]
fn the_token_budget_counts_diff_text() {
    require_git!();
    let repo = fixture();
    let big = "// line of a large change\n".repeat(400);
    write(
        repo.path(),
        "modified.rs",
        &format!("fn original() {{}}\n{big}"),
    );
    let without = pack(
        repo.path(),
        &["--format", "pack", "--token-budget", "4000", "ext:rs"],
    );
    let with = pack(
        repo.path(),
        &[
            "--format",
            "pack",
            "--pack-diff",
            "--token-budget",
            "4000",
            "ext:rs",
        ],
    );
    let kept = |xml: &str| documents(xml).len();
    assert!(
        kept(&with) < kept(&without),
        "with diffs {} documents, without {}",
        kept(&with),
        kept(&without)
    );
}

#[cfg(unix)]
#[test]
fn diffs_of_files_with_quoted_names_reach_their_own_documents() {
    require_git!();
    let repo = fixture();
    let odd = ["tab\there.rs", "quote\"d.rs", "space d.rs"];
    for name in odd {
        write(repo.path(), name, "fn original() {}\n");
    }
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "odd names"]);
    for name in odd {
        write(
            repo.path(),
            name,
            &format!("fn original() {{}}\n// {name}\n"),
        );
    }
    let xml = pack(repo.path(), &["--format", "pack", "--pack-diff", "ext:rs"]);
    let docs = documents(&xml);
    for name in odd {
        let matching: Vec<&Doc> = docs
            .iter()
            .filter(|doc| {
                doc.diff
                    .as_deref()
                    .is_some_and(|diff| diff.contains(&format!("+// {name}\n")))
            })
            .collect();
        assert_eq!(matching.len(), 1, "{name}: {docs:?}");
        let single = matching.first().map(|doc| doc.truncated);
        assert_eq!(single, Some(false), "{name}: {docs:?}");
    }
}

#[test]
fn repository_diff_config_does_not_change_paths_or_headers() {
    require_git!();
    let repo = fixture();
    git(repo.path(), &["config", "diff.noprefix", "true"]);
    git(repo.path(), &["config", "diff.mnemonicPrefix", "true"]);
    git(repo.path(), &["config", "diff.relative", "true"]);
    git(repo.path(), &["config", "diff.external", "false"]);
    git(repo.path(), &["config", "color.diff", "always"]);
    write(repo.path(), "sub/inner.rs", "fn inner() {}\n");
    git(repo.path(), &["add", "sub/inner.rs"]);
    git(repo.path(), &["commit", "-q", "-m", "sub"]);
    write(
        repo.path(),
        "sub/inner.rs",
        "fn inner() {}\n// inner change\n",
    );
    let xml = pack(
        repo.path(),
        &["--format", "pack", "--pack-diff", "--root", "sub", "ext:rs"],
    );
    let docs = documents(&xml);
    let inner = doc(&docs, "sub/inner.rs");
    let diff = inner.diff.as_deref().unwrap_or_default();
    assert!(
        diff.starts_with("diff --git a/sub/inner.rs b/sub/inner.rs\n"),
        "{docs:?}"
    );
    assert!(diff.contains("+// inner change\n"), "{diff}");
    assert!(!diff.contains('\u{1b}'), "{diff}");
}

#[test]
fn option_shaped_bases_are_rejected_before_git_runs() {
    require_git!();
    let repo = fixture();
    let target = repo.path().join("injected");
    let base = format!("--output={}", target.display());
    let output = search(
        repo.path(),
        &[
            "--format",
            "pack",
            "--pack-diff",
            &format!("--pack-diff-base={base}"),
            "ext:rs",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("must not start with '-'"),
        "{}",
        stderr(&output)
    );
    assert!(!target.exists());
}

#[test]
fn an_unknown_base_or_a_missing_repository_is_a_query_error() {
    require_git!();
    let repo = fixture();
    let unknown = search(
        repo.path(),
        &[
            "--format",
            "pack",
            "--pack-diff",
            "--pack-diff-base",
            "no-such-branch",
            "ext:rs",
        ],
    );
    assert_eq!(unknown.status.code(), Some(2), "{}", stderr(&unknown));
    assert!(
        stderr(&unknown).contains("--pack-diff 'no-such-branch' does not name a commit"),
        "{}",
        stderr(&unknown)
    );

    let plain = tempfile::tempdir().expect("create temp dir");
    write(plain.path(), "a.rs", "fn a() {}\n");
    let outside = search(plain.path(), &["--format", "pack", "--pack-diff", "ext:rs"]);
    assert_eq!(outside.status.code(), Some(2), "{}", stderr(&outside));
    assert!(
        stderr(&outside).contains("--pack-diff needs a git work tree"),
        "{}",
        stderr(&outside)
    );
}

#[test]
fn pack_diff_flags_need_the_pack_format_and_each_other() {
    let dir = tempfile::tempdir().expect("create temp dir");
    write(dir.path(), "a.rs", "fn a() {}\n");
    for (args, message) in [
        (
            vec!["--format", "xml", "--pack-diff", "ext:rs"],
            "--pack-diff requires --format pack",
        ),
        (
            vec!["--pack-diff-base", "HEAD", "ext:rs"],
            "--pack-diff-base requires --format pack",
        ),
        (
            vec!["--format", "pack", "--pack-diff-base", "HEAD", "ext:rs"],
            "--pack-diff-base requires --pack-diff",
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
