//! CLI integration tests for the `changed:` git predicate.
//!
//! Each test builds a throwaway git repository. When `git` is not on `PATH` the tests
//! print why and pass without checking anything; CI has git, so they run there.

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
use std::process::Command;
use tempfile::TempDir;

/// Whether a usable `git` is on `PATH`.
fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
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

/// A repository with one commit and then, uncommitted:
/// - `modified.rs` changed in the working tree,
/// - `sub/nested.rs` changed in the working tree,
/// - `staged.rs` added to the index,
/// - `untracked.rs` new and not ignored, `ignored.rs` new and ignored,
/// - `deleted.rs` removed, `old_name.rs` renamed to `new_name.rs` (staged),
/// - `clean.rs` and `sub/clean.txt` untouched.
#[expect(
    clippy::expect_used,
    reason = "test fixture helper; a setup failure should abort the test"
)]
fn fixture() -> TempDir {
    let dir = tempfile::tempdir().expect("create temp dir");
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    for path in [
        "modified.rs",
        "clean.rs",
        "deleted.rs",
        "old_name.rs",
        "sub/nested.rs",
        "sub/clean.txt",
    ] {
        write(root, path, "original\n");
    }
    write(root, ".gitignore", "ignored.rs\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "init"]);

    write(root, "modified.rs", "original\nchanged\n");
    write(root, "sub/nested.rs", "original\nchanged\n");
    write(root, "staged.rs", "staged\n");
    git(root, &["add", "staged.rs"]);
    write(root, "untracked.rs", "untracked\n");
    write(root, "ignored.rs", "ignored\n");
    fs::remove_file(root.join("deleted.rs")).expect("delete fixture");
    git(root, &["mv", "old_name.rs", "new_name.rs"]);
    dir
}

/// Exit code, sorted stdout lines, and stderr of one `rdump search`.
type Outcome = (Option<i32>, Vec<String>, String);

/// Runs `rdump search --format paths <query>` in `root`.
#[expect(
    clippy::expect_used,
    reason = "test helper; a spawn failure should abort the test"
)]
fn search(root: &Path, query: &str) -> Outcome {
    let output = isolated::rdump()
        .current_dir(root)
        .args(["search", "--format", "paths", query])
        .output()
        .expect("run rdump");
    let mut paths: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim_start_matches("./").replace('\\', "/"))
        .collect();
    paths.sort();
    (
        output.status.code(),
        paths,
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

macro_rules! require_git {
    () => {
        if !git_available() {
            eprintln!("skipping: git is not on PATH");
            return;
        }
    };
}

#[test]
fn worktree_lists_modified_staged_renamed_and_untracked_files() {
    require_git!();
    let dir = fixture();
    for query in ["changed:worktree", "changed:\"\""] {
        let (code, paths, stderr) = search(dir.path(), query);
        assert_eq!(code, Some(0), "{query}: {stderr}");
        assert_eq!(
            paths,
            [
                "modified.rs",
                "new_name.rs",
                "staged.rs",
                "sub/nested.rs",
                "untracked.rs"
            ],
            "{query}: ignored, deleted and clean files are not listed"
        );
    }
}

#[test]
fn staged_lists_only_the_index() {
    require_git!();
    let dir = fixture();
    let (code, paths, stderr) = search(dir.path(), "changed:staged");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(paths, ["new_name.rs", "staged.rs"]);
}

#[test]
fn a_revision_compares_the_working_tree_with_that_commit() {
    require_git!();
    let dir = fixture();
    // Commit everything; then only files changed after `main~0` show up.
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-q", "-m", "second"]);
    write(dir.path(), "clean.rs", "now changed\n");
    let since_first = search(dir.path(), "changed:HEAD~1");
    assert_eq!(since_first.0, Some(0), "{}", since_first.2);
    assert_eq!(
        since_first.1,
        [
            "clean.rs",
            "modified.rs",
            "new_name.rs",
            "staged.rs",
            "sub/nested.rs",
            "untracked.rs"
        ]
    );
    let since_head = search(dir.path(), "changed:HEAD");
    assert_eq!(since_head.0, Some(0), "{}", since_head.2);
    assert_eq!(since_head.1, ["clean.rs"]);
}

#[test]
fn changed_combines_with_other_predicates() {
    require_git!();
    let dir = fixture();
    let in_sub = search(dir.path(), "changed:worktree & path:sub");
    assert_eq!(in_sub.0, Some(0), "{}", in_sub.2);
    assert_eq!(in_sub.1, ["sub/nested.rs"]);
    let unchanged = search(dir.path(), "ext:rs & !changed:worktree");
    assert_eq!(unchanged.0, Some(0), "{}", unchanged.2);
    // `ignored.rs` is skipped by discovery (it is git-ignored), and `deleted.rs` is gone.
    assert_eq!(unchanged.1, ["clean.rs"]);
}

#[test]
fn a_subdirectory_root_sees_its_own_changed_files() {
    require_git!();
    let dir = fixture();
    let (code, paths, stderr) = search(&dir.path().join("sub"), "changed:worktree");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(paths, ["nested.rs"]);
}

#[test]
fn repository_diff_relative_config_does_not_hide_a_subdirectory_s_changes() {
    require_git!();
    let dir = fixture();
    // `diff.relative` makes `git diff` print paths relative to its working directory; they
    // must still be read as relative to the work tree.
    git(dir.path(), &["config", "diff.relative", "true"]);
    let (code, paths, stderr) = search(&dir.path().join("sub"), "changed:worktree");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(paths, ["nested.rs"]);
}

#[test]
fn a_repository_without_commits_treats_every_file_as_changed() {
    require_git!();
    let dir = tempfile::tempdir().expect("create temp dir");
    git(dir.path(), &["init", "-q"]);
    write(dir.path(), "tracked.rs", "x\n");
    git(dir.path(), &["add", "tracked.rs"]);
    write(dir.path(), "untracked.rs", "x\n");
    let (code, paths, stderr) = search(dir.path(), "changed:worktree");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(paths, ["tracked.rs", "untracked.rs"]);
}

#[test]
fn option_shaped_revisions_are_rejected_before_git_runs() {
    require_git!();
    let dir = fixture();
    let marker = dir.path().join("injected");
    let query = format!("changed:--output={}", marker.display());
    let (code, paths, stderr) = search(dir.path(), &query);
    assert_eq!(code, Some(2), "a query_validation error exits 2: {stderr}");
    assert!(paths.is_empty());
    assert!(stderr.contains("must not start with '-'"), "{stderr}");
    assert!(
        !marker.exists(),
        "git must not have written the --output file"
    );
}

#[test]
fn an_unknown_revision_is_a_query_error() {
    require_git!();
    let dir = fixture();
    let (code, _paths, stderr) = search(dir.path(), "changed:no-such-branch");
    assert_eq!(code, Some(2), "{stderr}");
    assert!(
        stderr.contains("changed: 'no-such-branch' does not name a commit"),
        "{stderr}"
    );
}

#[test]
fn outside_a_repository_changed_is_a_query_error() {
    require_git!();
    let dir = tempfile::tempdir().expect("create temp dir");
    write(dir.path(), "a.rs", "x\n");
    let (code, _paths, stderr) = search(dir.path(), "changed:worktree");
    assert_eq!(code, Some(2), "{stderr}");
    assert!(
        stderr.contains("changed: needs a git work tree"),
        "{stderr}"
    );
}

#[test]
fn inherited_git_environment_does_not_redirect_git() {
    require_git!();
    let dir = fixture();
    let other = tempfile::tempdir().expect("create temp dir");
    git(other.path(), &["init", "-q"]);
    let output = isolated::rdump()
        .current_dir(dir.path())
        .env("GIT_DIR", other.path().join(".git"))
        .env("GIT_WORK_TREE", other.path())
        .args(["search", "--format", "paths", "changed:staged"])
        .output()
        .expect("run rdump");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut paths: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim_start_matches("./").to_string())
        .collect();
    paths.sort();
    assert_eq!(paths, ["new_name.rs", "staged.rs"]);
}

#[test]
fn a_query_without_changed_never_needs_git() {
    // Outside any repository, and with no git required: other queries are unaffected.
    let dir = tempfile::tempdir().expect("create temp dir");
    write(dir.path(), "a.rs", "x\n");
    let output = isolated::rdump()
        .current_dir(dir.path())
        .env("PATH", "")
        .args(["search", "--format", "paths", "ext:rs"])
        .output()
        .expect("run rdump");
    assert_eq!(output.status.code(), Some(0));
}

/// A repository's own `.git/config` can name a `core.fsmonitor` command that git runs while
/// it refreshes the index. rdump turns fsmonitor off, so a hostile checkout cannot run it.
#[cfg(unix)]
#[test]
fn a_repository_fsmonitor_hook_is_not_run() {
    use std::os::unix::fs::PermissionsExt;
    require_git!();
    let dir = fixture();
    let marker = dir.path().join("fsmonitor-ran");
    let hook = dir.path().join(".git").join("hostile-fsmonitor");
    fs::write(
        &hook,
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
    )
    .expect("write hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod hook");
    git(
        dir.path(),
        &["config", "core.fsmonitor", &hook.display().to_string()],
    );
    let (code, paths, stderr) = search(dir.path(), "changed:worktree");
    assert_eq!(code, Some(0), "{stderr}");
    assert!(paths.contains(&"modified.rs".to_string()), "{paths:?}");
    assert!(!marker.exists(), "the repository's fsmonitor hook ran");
}
