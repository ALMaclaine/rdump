//! `changed:` — files git reports as changed.
//!
//! Values:
//! - `worktree` (or `""`): files that differ from `HEAD` in the index or working tree,
//!   plus untracked files that are not ignored. In a repository with no commits yet,
//!   every tracked and untracked file counts as changed.
//! - `staged`: files whose staged content differs from `HEAD`.
//! - any other value is a git revision (`HEAD~3`, `main`, a commit id): files that differ
//!   between that revision and the working tree, plus untracked files that are not ignored.
//!
//! A branch actually named `staged` or `worktree` can be written `refs/heads/staged`.
//!
//! The changed sets are computed once per search, before any file is evaluated, by running
//! `git` as a subprocess (see [`resolve_changed_sets`]). The evaluator only looks paths up.
//!
//! `--format pack --pack-diff` uses the same hardened runner to attach each changed file's
//! diff to its document ([`collect_pack_diffs`]).

use super::{PredicateEvaluator, PredicateRegistry};
use crate::evaluator::{FileContext, MatchResult};
use crate::execution::SearchCancellationToken;
use crate::parser::{AstNode, PredicateKey};
use crate::request::ClassifiedError;
use anyhow::{Result, anyhow};
use rdump_contracts::ErrorCode;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Longest accepted `changed:` value, in bytes.
const MAX_CHANGED_VALUE_BYTES: usize = 256;

/// Longest a single `git` invocation may run before it is killed.
const GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Most bytes of `git` standard output read; a larger listing is an error, not a truncation.
const MAX_GIT_STDOUT_BYTES: u64 = 64 * 1024 * 1024;

/// Most bytes of `git` standard error kept for an error message.
const MAX_GIT_STDERR_BYTES: u64 = 4 * 1024;

/// How often a running `git` is polled for exit, cancellation and the deadline.
const GIT_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Most bytes of `git diff` output read for `--pack-diff`; files past it get truncated diffs.
const MAX_PACK_DIFF_TOTAL_BYTES: u64 = 16 * 1024 * 1024;

/// Most bytes of one file's diff kept for `--pack-diff`; the rest is cut at a line boundary.
pub(crate) const MAX_PACK_DIFF_FILE_BYTES: usize = 256 * 1024;

/// What a `changed:` value selects.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ChangedScope<'a> {
    /// Index and working tree against `HEAD`, plus untracked files.
    Worktree,
    /// Index against `HEAD`.
    Staged,
    /// Working tree against a revision, plus untracked files.
    Revision(&'a str),
}

/// Classifies a `changed:` value, rejecting values that could be read as git options.
fn parse_scope(value: &str) -> Result<ChangedScope<'_>> {
    match value {
        "" | "worktree" => return Ok(ChangedScope::Worktree),
        "staged" => return Ok(ChangedScope::Staged),
        _ => {},
    }
    if value.len() > MAX_CHANGED_VALUE_BYTES {
        anyhow::bail!("changed: revision is longer than {MAX_CHANGED_VALUE_BYTES} bytes");
    }
    if value.starts_with('-') {
        anyhow::bail!("changed: revision '{value}' must not start with '-'");
    }
    if value
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        anyhow::bail!("changed: revision must not contain whitespace or control characters");
    }
    Ok(ChangedScope::Revision(value))
}

/// Checks a `changed:` value without running git.
///
/// # Errors
///
/// Returns an error for a revision that starts with `-`, contains whitespace or control
/// characters, or is longer than 256 bytes.
pub(crate) fn validate_changed_value(value: &str) -> Result<()> {
    parse_scope(value).map(|_scope| ())
}

/// One resolved `changed:` value: repository-relative paths under one work tree.
#[derive(Debug, Clone, Default)]
struct ChangedSet {
    /// Canonical work-tree root that `paths` are relative to.
    toplevel: PathBuf,
    /// Changed paths, relative to `toplevel`.
    paths: HashSet<PathBuf>,
}

/// Resolved changed sets for one search, keyed by the `changed:` value.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChangedSets {
    sets: HashMap<String, ChangedSet>,
}

/// Evaluates `changed:` against sets resolved before the search started.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChangedEvaluator {
    sets: Arc<ChangedSets>,
}

impl PredicateEvaluator for ChangedEvaluator {
    fn evaluate(
        &self,
        context: &mut FileContext,
        _key: &PredicateKey,
        value: &str,
    ) -> Result<MatchResult> {
        let set = self.sets.sets.get(value).ok_or_else(|| {
            anyhow::Error::new(ClassifiedError::new(
                ErrorCode::Internal,
                format!("changed:{value} was evaluated before git was queried"),
            ))
        })?;
        let contains = |path: &Path| {
            path.strip_prefix(&set.toplevel)
                .is_ok_and(|relative| set.paths.contains(relative))
        };
        // Search paths are canonical already; a path from elsewhere (`query explain` with a
        // relative root) is canonicalized before it is compared.
        let matched = contains(&context.path)
            || std::fs::canonicalize(&context.path).is_ok_and(|path| contains(&path));
        Ok(MatchResult::Boolean(matched))
    }
}

/// Replaces the `changed:` evaluator in `registry` with one that answers from `sets`.
pub(crate) fn install_changed_sets(registry: &mut PredicateRegistry, sets: &Arc<ChangedSets>) {
    let _previous = registry.insert(
        PredicateKey::Changed,
        Box::new(ChangedEvaluator {
            sets: Arc::clone(sets),
        }),
    );
}

/// Collects the distinct `changed:` values in `node`.
fn collect_changed_values<'a>(node: &'a AstNode, values: &mut Vec<&'a str>) {
    match node {
        AstNode::Predicate(PredicateKey::Changed, value) => {
            if !values.contains(&value.as_str()) {
                values.push(value);
            }
        },
        AstNode::Predicate(_, _) => {},
        AstNode::LogicalOp(_, left, right) => {
            collect_changed_values(left, values);
            collect_changed_values(right, values);
        },
        AstNode::Not(child) => collect_changed_values(child, values),
    }
}

/// Bounds for the `git` subprocesses of one search.
#[derive(Debug, Clone, Default)]
pub(crate) struct GitInterrupt {
    /// The search's deadline, when it has an execution budget.
    pub deadline: Option<Instant>,
    /// The search's execution budget, for the error message.
    pub budget: Option<Duration>,
    /// The search's cancellation token.
    pub cancellation: Option<SearchCancellationToken>,
}

impl GitInterrupt {
    /// Fails once the search is cancelled or its deadline has passed.
    fn check(&self) -> Result<()> {
        if self
            .cancellation
            .as_ref()
            .is_some_and(SearchCancellationToken::is_cancelled)
        {
            return Err(anyhow::Error::new(ClassifiedError::new(
                ErrorCode::SearchCancelled,
                "search was cancelled while git was running",
            )));
        }
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            let budget = self.budget.map_or(0, |budget| budget.as_millis());
            return Err(anyhow::Error::new(ClassifiedError::new(
                ErrorCode::SearchBudgetExceeded,
                format!(
                    "search exceeded configured time budget of {budget}ms while git was running"
                ),
            )));
        }
        Ok(())
    }
}

/// Runs git for every `changed:` value in `ast`, or returns `None` when there is none.
///
/// `root` is the canonical search root; git runs with it as the working directory.
///
/// # Errors
///
/// `query_validation` when `root` is not inside a git work tree or a revision does not
/// name a commit; `search_execution` when git cannot be run, fails, times out, or prints
/// more than 64 MiB; `search_cancelled` / `search_budget_exceeded` from `interrupt`.
pub(crate) fn resolve_changed_sets(
    ast: &AstNode,
    root: &Path,
    interrupt: &GitInterrupt,
) -> Result<Option<Arc<ChangedSets>>> {
    let mut values = Vec::new();
    collect_changed_values(ast, &mut values);
    if values.is_empty() {
        return Ok(None);
    }
    let git = Git {
        root,
        interrupt,
        purpose: "changed:",
    };
    let toplevel = git.toplevel()?;
    let has_head = git.has_head()?;
    let mut sets = ChangedSets::default();
    for value in values {
        let paths = match parse_scope(value)? {
            ChangedScope::Worktree => {
                let mut paths = if has_head {
                    git.diff_names(&["HEAD"])?
                } else {
                    // No commits yet: everything in the index is new.
                    git.paths(&["ls-files", "-z", "--full-name", "--cached"])?
                };
                paths.extend(git.untracked()?);
                paths
            },
            ChangedScope::Staged => git.diff_names(&["--cached"])?,
            ChangedScope::Revision(revision) => {
                let commit = git.resolve_commit(revision)?;
                let mut paths = git.diff_names(&[commit.as_str()])?;
                paths.extend(git.untracked()?);
                paths
            },
        };
        let _previous = sets.sets.insert(
            value.to_string(),
            ChangedSet {
                toplevel: toplevel.clone(),
                paths,
            },
        );
    }
    Ok(Some(Arc::new(sets)))
}

/// One file's change against a pack's diff base (`--pack-diff`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileChange {
    /// Tracked and changed: its unified diff, `truncated` when cut at the per-file or total
    /// limit (an empty, truncated diff means the limit was reached before this file).
    Modified {
        /// The diff text (`diff --git` header included), lossily decoded.
        diff: String,
        /// Whether the diff was cut.
        truncated: bool,
    },
    /// Not tracked by git and not ignored: the document's content is the whole change.
    Untracked,
    /// Tracked in a repository with no commits yet: the whole file is new.
    Added,
}

impl FileChange {
    /// The `status` name written on a pack document.
    pub(crate) fn status(&self) -> &'static str {
        match self {
            Self::Modified { .. } => "modified",
            Self::Untracked => "untracked",
            Self::Added => "added",
        }
    }
}

/// The changes of every file under a search root against one diff base.
#[derive(Debug, Clone, Default)]
pub(crate) struct PackDiffs {
    /// The diff base as shown (`worktree`, `staged`, or the revision as given).
    pub(crate) base: String,
    /// Canonical work-tree root that the keys of `changes` are relative to.
    toplevel: PathBuf,
    /// Changes keyed by work-tree-relative path.
    changes: HashMap<PathBuf, FileChange>,
}

impl PackDiffs {
    /// The change of the file at `path` (canonical, or canonicalized here), if it changed.
    pub(crate) fn change_for(&self, path: &Path) -> Option<&FileChange> {
        let relative_change = |candidate: &Path| {
            candidate
                .strip_prefix(&self.toplevel)
                .ok()
                .and_then(|relative| self.changes.get(relative))
        };
        relative_change(path).or_else(|| {
            std::fs::canonicalize(path)
                .ok()
                .and_then(|canonical| relative_change(&canonical))
        })
    }

    /// Diffs built directly, for rendering tests.
    #[cfg(test)]
    pub(crate) fn from_changes(
        base: &str,
        toplevel: PathBuf,
        changes: HashMap<PathBuf, FileChange>,
    ) -> Self {
        Self {
            base: base.to_string(),
            toplevel,
            changes,
        }
    }
}

/// The diff base for `--pack-diff`: `explicit` (`--pack-diff-base`) when given, else the
/// scope of the query's only `changed:` value, else `worktree`.
///
/// # Errors
///
/// `query_validation` for an `explicit` value `changed:` would reject.
pub(crate) fn pack_diff_base(ast: &AstNode, explicit: Option<&str>) -> Result<String> {
    let base = match explicit {
        Some(value) => {
            let _scope = parse_scope(value).map_err(|err| {
                classified(
                    ErrorCode::QueryValidation,
                    format!("--pack-diff-base: {err}"),
                )
            })?;
            value
        },
        None => {
            let mut values = Vec::new();
            collect_changed_values(ast, &mut values);
            match values.as_slice() {
                [only] => only,
                _ => "worktree",
            }
        },
    };
    Ok(if base.is_empty() { "worktree" } else { base }.to_string())
}

/// Runs git once for the names and once for the patch of every file under `root` that
/// differs from `base` (a [`pack_diff_base`] value), and lists untracked files.
///
/// # Errors
///
/// As [`resolve_changed_sets`]: `query_validation` outside a work tree or for a base that
/// names no commit; `search_execution` when git cannot run or fails.
pub(crate) fn collect_pack_diffs(
    root: &Path,
    base: &str,
    interrupt: &GitInterrupt,
) -> Result<PackDiffs> {
    let git = Git {
        root,
        interrupt,
        purpose: "--pack-diff",
    };
    let scope = parse_scope(base)
        .map_err(|err| classified(ErrorCode::QueryValidation, format!("--pack-diff: {err}")))?;
    let toplevel = git.toplevel()?;
    let has_head = git.has_head()?;
    let against: Option<String> = match scope {
        ChangedScope::Worktree => has_head.then(|| "HEAD".to_string()),
        ChangedScope::Staged => Some("--cached".to_string()),
        ChangedScope::Revision(revision) => Some(git.resolve_commit(revision)?),
    };
    let mut changes = HashMap::new();
    match against.as_deref() {
        Some(against) => {
            let names = git.ordered_paths(&[
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                against,
                "--",
                ".",
            ])?;
            let patch = git.run_capped(
                &[
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--submodule=short",
                    "-U3",
                    "--src-prefix=a/",
                    "--dst-prefix=b/",
                    against,
                    "--",
                    ".",
                ],
                MAX_PACK_DIFF_TOTAL_BYTES,
            )?;
            if !patch.success {
                return Err(classified(
                    ErrorCode::SearchExecution,
                    format!("git diff failed: {}", patch.stderr),
                ));
            }
            for (name, change) in
                names
                    .iter()
                    .zip(split_patch(&patch.stdout, &names, patch.stdout_truncated))
            {
                let _previous = changes.insert(path_from_git_bytes(name), change);
            }
        },
        None => {
            // No commits yet: every tracked file is new.
            for path in git.paths(&["ls-files", "-z", "--full-name", "--cached"])? {
                let _previous = changes.insert(path, FileChange::Added);
            }
        },
    }
    for path in git.untracked()? {
        let _previous = changes.insert(path, FileChange::Untracked);
    }
    Ok(PackDiffs {
        base: base.to_string(),
        toplevel,
        changes,
    })
}

/// Splits `patch` (a `git diff` with `a/`/`b/` prefixes) into one change per entry of
/// `names` (the same diff's `--name-only -z` listing, in the same order). A section is
/// matched to a name by its exact `diff --git` header; a second section for the same name
/// (a type change prints a deletion and an addition) is appended to it. A name with no
/// section, or after a header that matches no expected name, gets an empty truncated diff,
/// so a diff is never attributed to the wrong file. `truncated` (output cut at the total
/// limit) marks the last section's diff as truncated.
fn split_patch(patch: &[u8], names: &[Vec<u8>], truncated: bool) -> Vec<FileChange> {
    let mut sections: Vec<Option<Vec<u8>>> = vec![None; names.len()];
    let mut next = 0usize;
    let mut last = None;
    for section in patch_sections(patch) {
        let header = section
            .split(|byte| *byte == b'\n')
            .next()
            .unwrap_or_default();
        let index = if names
            .get(next)
            .is_some_and(|name| header == diff_header(name).as_slice())
        {
            next += 1;
            next - 1
        } else if next
            .checked_sub(1)
            .and_then(|previous| names.get(previous))
            .is_some_and(|name| header == diff_header(name).as_slice())
        {
            next - 1
        } else {
            break;
        };
        if let Some(slot) = sections.get_mut(index) {
            slot.get_or_insert_with(Vec::new).extend_from_slice(section);
        }
        last = Some(index);
    }
    sections
        .into_iter()
        .enumerate()
        .map(|(index, section)| match section {
            Some(bytes) => {
                let (bytes, cut) = cap_diff(&bytes);
                FileChange::Modified {
                    diff: String::from_utf8_lossy(bytes).into_owned(),
                    truncated: cut || (truncated && last == Some(index)),
                }
            },
            None => FileChange::Modified {
                diff: String::new(),
                truncated: true,
            },
        })
        .collect()
}

/// The sections of a patch: each starts at a line beginning with `diff --git `.
fn patch_sections(patch: &[u8]) -> Vec<&[u8]> {
    const HEADER: &[u8] = b"diff --git ";
    let mut starts: Vec<usize> = Vec::new();
    if patch.starts_with(HEADER) {
        starts.push(0);
    }
    for (position, byte) in patch.iter().enumerate() {
        if *byte == b'\n'
            && patch
                .get(position + 1..)
                .is_some_and(|rest| rest.starts_with(HEADER))
        {
            starts.push(position + 1);
        }
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(index, start)| {
            let end = starts.get(index + 1).copied().unwrap_or(patch.len());
            patch.get(*start..end)
        })
        .collect()
}

/// The `diff --git` header git prints for `name` with `a/`/`b/` prefixes.
fn diff_header(name: &[u8]) -> Vec<u8> {
    let mut header = b"diff --git ".to_vec();
    header.extend(quote_git_path(b"a/", name));
    header.push(b' ');
    header.extend(quote_git_path(b"b/", name));
    header
}

/// `prefix` + `name` as git writes a path in a patch header with `core.quotePath=false`:
/// unquoted, unless it holds a double quote, a backslash or a control character, in which
/// case the whole path is C-quoted.
fn quote_git_path(prefix: &[u8], name: &[u8]) -> Vec<u8> {
    let needs_quoting = name
        .iter()
        .any(|byte| matches!(byte, b'"' | b'\\') || *byte < 0x20 || *byte == 0x7f);
    let mut out = Vec::with_capacity(prefix.len() + name.len() + 2);
    if !needs_quoting {
        out.extend_from_slice(prefix);
        out.extend_from_slice(name);
        return out;
    }
    out.push(b'"');
    out.extend_from_slice(prefix);
    for byte in name {
        match byte {
            0x07 => out.extend_from_slice(b"\\a"),
            0x08 => out.extend_from_slice(b"\\b"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            0x0b => out.extend_from_slice(b"\\v"),
            0x0c => out.extend_from_slice(b"\\f"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            byte if *byte < 0x20 || *byte == 0x7f => {
                out.extend_from_slice(format!("\\{byte:03o}").as_bytes());
            },
            byte => out.push(*byte),
        }
    }
    out.push(b'"');
    out
}

/// `diff` cut to [`MAX_PACK_DIFF_FILE_BYTES`] at the last line break within it, and
/// whether it was cut.
fn cap_diff(diff: &[u8]) -> (&[u8], bool) {
    if diff.len() <= MAX_PACK_DIFF_FILE_BYTES {
        return (diff, false);
    }
    let head = diff.get(..MAX_PACK_DIFF_FILE_BYTES).unwrap_or(diff);
    let end = head
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(head.len(), |newline| newline + 1);
    (head.get(..end).unwrap_or(head), true)
}

/// Shorthand for a classified error.
fn classified(code: ErrorCode, message: String) -> anyhow::Error {
    anyhow::Error::new(ClassifiedError::new(code, message))
}

/// Captured result of one git run.
struct GitOutput {
    success: bool,
    stdout: Vec<u8>,
    /// Whether standard output was longer than the limit and cut there.
    stdout_truncated: bool,
    stderr: String,
}

/// Runs hardened `git` commands in one directory.
struct Git<'a> {
    root: &'a Path,
    interrupt: &'a GitInterrupt,
    /// What git runs for (`changed:`, `--pack-diff`), named in error messages.
    purpose: &'static str,
}

impl Git<'_> {
    /// The canonical work-tree root containing the search root.
    fn toplevel(&self) -> Result<PathBuf> {
        let output = self.run(&["rev-parse", "--show-toplevel"])?;
        if !output.success {
            return Err(classified(
                ErrorCode::QueryValidation,
                format!(
                    "{} needs a git work tree, and {} is not inside one ({})",
                    self.purpose,
                    self.root.display(),
                    output.stderr
                ),
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let toplevel = PathBuf::from(text.trim_end_matches(['\n', '\r']));
        Ok(std::fs::canonicalize(&toplevel).unwrap_or(toplevel))
    }

    /// Whether the repository has at least one commit.
    fn has_head(&self) -> Result<bool> {
        Ok(self
            .run(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?
            .success)
    }

    /// The commit id `revision` names.
    fn resolve_commit(&self, revision: &str) -> Result<String> {
        let spec = format!("{revision}^{{commit}}");
        let output = self.run(&[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &spec,
        ])?;
        let commit = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !output.success || commit.is_empty() {
            return Err(classified(
                ErrorCode::QueryValidation,
                format!(
                    "{} '{revision}' does not name a commit in this repository",
                    self.purpose
                ),
            ));
        }
        // A commit id is hexadecimal; anything else means git printed something unexpected.
        if !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(classified(
                ErrorCode::SearchExecution,
                format!("git returned an unexpected commit id for '{revision}'"),
            ));
        }
        Ok(commit)
    }

    /// `git diff --name-only` with `extra` (a commit id or `--cached`), repository-relative.
    fn diff_names(&self, extra: &[&str]) -> Result<HashSet<PathBuf>> {
        let mut args = vec![
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
        ];
        args.extend_from_slice(extra);
        args.push("--");
        self.paths(&args)
    }

    /// Untracked files that are not ignored, repository-relative.
    fn untracked(&self) -> Result<HashSet<PathBuf>> {
        self.paths(&[
            "ls-files",
            "-z",
            "--full-name",
            "--others",
            "--exclude-standard",
        ])
    }

    /// Runs `args` and splits its NUL-separated standard output into paths.
    fn paths(&self, args: &[&str]) -> Result<HashSet<PathBuf>> {
        let output = self.run(args)?;
        let subcommand = args.first().copied().unwrap_or_default();
        if !output.success {
            return Err(classified(
                ErrorCode::SearchExecution,
                format!("git {subcommand} failed: {}", output.stderr),
            ));
        }
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(path_from_git_bytes)
            .collect())
    }

    /// Runs `args` and splits its NUL-separated standard output into raw paths, in order.
    fn ordered_paths(&self, args: &[&str]) -> Result<Vec<Vec<u8>>> {
        let output = self.run(args)?;
        let subcommand = args.first().copied().unwrap_or_default();
        if !output.success {
            return Err(classified(
                ErrorCode::SearchExecution,
                format!("git {subcommand} failed: {}", output.stderr),
            ));
        }
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(<[u8]>::to_vec)
            .collect())
    }

    /// Runs `git` with hardening options, bounded by the timeout, deadline and cancellation;
    /// more than [`MAX_GIT_STDOUT_BYTES`] of output is an error.
    fn run(&self, args: &[&str]) -> Result<GitOutput> {
        let output = self.run_capped(args, MAX_GIT_STDOUT_BYTES)?;
        if output.stdout_truncated {
            let subcommand = args.first().copied().unwrap_or_default();
            return Err(classified(
                ErrorCode::SearchExecution,
                format!(
                    "git {subcommand} printed more than {} MiB of paths",
                    MAX_GIT_STDOUT_BYTES / (1024 * 1024)
                ),
            ));
        }
        Ok(output)
    }

    /// Runs `git` with hardening options, bounded by the timeout, deadline and cancellation,
    /// keeping at most `stdout_limit` bytes of standard output (the rest is drained).
    fn run_capped(&self, args: &[&str], stdout_limit: u64) -> Result<GitOutput> {
        self.interrupt.check()?;
        let subcommand = args.first().copied().unwrap_or_default();
        let mut command = Command::new("git");
        // Inherited `GIT_*` variables (a hook's `GIT_DIR`, `GIT_INDEX_FILE`, ...) would point
        // git at another repository or index; clear them all.
        for (name, _value) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                let _command = command.env_remove(&name);
            }
        }
        let _command = command
            .env("GIT_TERMINAL_PROMPT", "0")
            // Read-only: never take the index lock to refresh stat data.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("LC_ALL", "C")
            .arg("--no-pager")
            .arg("-C")
            .arg(self.root)
            // A repository's own config can name commands that git runs during diff and
            // status-like operations; switch off the ones these commands could reach.
            .args(["-c", "core.fsmonitor=false"])
            .args(["-c", "core.untrackedCache=false"])
            .args(["-c", "core.quotePath=false"])
            // `diff.relative` would print paths relative to the search root, not the work
            // tree, and `diff.noprefix`/`diff.mnemonicPrefix` would change patch headers.
            .args(["-c", "diff.relative=false"])
            .args(["-c", "diff.noprefix=false"])
            .args(["-c", "diff.mnemonicPrefix=false"])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                classified(
                    ErrorCode::SearchExecution,
                    format!("{} needs git, which was not found on PATH", self.purpose),
                )
            } else {
                classified(
                    ErrorCode::SearchExecution,
                    format!("{} failed to run git: {err}", self.purpose),
                )
            }
        })?;
        let stdout = child
            .stdout
            .take()
            .map(|pipe| std::thread::spawn(move || read_capped(pipe, stdout_limit + 1)));
        let stderr = child
            .stderr
            .take()
            .map(|pipe| std::thread::spawn(move || read_capped(pipe, MAX_GIT_STDERR_BYTES)));
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            let stop = self.interrupt.check().err().or_else(|| {
                (started.elapsed() >= GIT_TIMEOUT).then(|| {
                    classified(
                        ErrorCode::SearchExecution,
                        format!(
                            "git {subcommand} did not finish within {}s",
                            GIT_TIMEOUT.as_secs()
                        ),
                    )
                })
            });
            if let Some(err) = stop {
                let _killed = child.kill();
                let _status = child.wait();
                return Err(err);
            }
            std::thread::sleep(GIT_POLL_INTERVAL);
        };
        let mut stdout = join_reader(stdout)?;
        let stderr = join_reader(stderr)?;
        let stdout_truncated = u64::try_from(stdout.len()).unwrap_or(u64::MAX) > stdout_limit;
        if stdout_truncated {
            stdout.truncate(usize::try_from(stdout_limit).unwrap_or(usize::MAX));
        }
        let stderr =
            crate::formatter::neutralize_terminal_controls(String::from_utf8_lossy(&stderr).trim())
                .into_owned();
        Ok(GitOutput {
            success: status.success(),
            stdout,
            stdout_truncated,
            stderr,
        })
    }
}

/// Reads at most `limit` bytes from `pipe`, then drains the rest so git is not blocked.
fn read_capped(pipe: impl Read, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    let mut limited = pipe.take(limit);
    let _read = limited.read_to_end(&mut buffer)?;
    let _drained = std::io::copy(&mut limited.into_inner(), &mut std::io::sink())?;
    Ok(buffer)
}

/// A thread reading one of git's output pipes.
type PipeReader = std::thread::JoinHandle<std::io::Result<Vec<u8>>>;

/// Joins a pipe reader thread.
fn join_reader(handle: Option<PipeReader>) -> Result<Vec<u8>> {
    match handle {
        None => Ok(Vec::new()),
        Some(handle) => handle
            .join()
            .map_err(|_panic| anyhow!("git output reader panicked"))?
            .map_err(Into::into),
    }
}

/// A repository-relative path from git's `-z` output.
#[cfg(unix)]
fn path_from_git_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// A repository-relative path from git's `-z` output (UTF-8 on non-Unix platforms).
#[cfg(not(unix))]
fn path_from_git_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_values_select_their_scope() {
        assert_eq!(parse_scope("").unwrap(), ChangedScope::Worktree);
        assert_eq!(parse_scope("worktree").unwrap(), ChangedScope::Worktree);
        assert_eq!(parse_scope("staged").unwrap(), ChangedScope::Staged);
        assert_eq!(
            parse_scope("HEAD~3").unwrap(),
            ChangedScope::Revision("HEAD~3")
        );
    }

    #[test]
    fn revisions_that_git_could_read_as_options_are_rejected() {
        for value in [
            "--output=/tmp/x",
            "-p",
            "a b",
            "a\tb",
            "a\u{0}b",
            "a\u{1b}b",
        ] {
            let err = parse_scope(value).expect_err(value);
            assert!(err.to_string().starts_with("changed:"), "{err}");
        }
        assert!(parse_scope(&"a".repeat(MAX_CHANGED_VALUE_BYTES + 1)).is_err());
    }

    #[test]
    fn git_stops_when_the_search_is_cancelled_or_out_of_time() {
        let root = std::env::temp_dir();
        let cancellation = SearchCancellationToken::new();
        cancellation.cancel();
        let cancelled = GitInterrupt {
            cancellation: Some(cancellation),
            ..GitInterrupt::default()
        };
        let err = Git {
            root: &root,
            interrupt: &cancelled,
            purpose: "changed:",
        }
        .run(&["--version"])
        .err()
        .expect("cancelled");
        assert_eq!(
            crate::request::explicit_error_code(&err),
            Some(ErrorCode::SearchCancelled)
        );

        let expired = GitInterrupt {
            deadline: Some(Instant::now()),
            budget: Some(Duration::from_millis(1)),
            cancellation: None,
        };
        let expired_err = Git {
            root: &root,
            interrupt: &expired,
            purpose: "changed:",
        }
        .run(&["--version"])
        .err()
        .expect("out of time");
        assert_eq!(
            crate::request::explicit_error_code(&expired_err),
            Some(ErrorCode::SearchBudgetExceeded)
        );
    }

    #[test]
    fn capped_reads_drain_the_rest() {
        let data = vec![b'x'; 10_000];
        let read = read_capped(&data[..], 100).unwrap();
        assert_eq!(read.len(), 100);
    }

    fn section(name: &str, body: &str) -> String {
        format!(
            "diff --git a/{name} b/{name}\nindex 1..2 100644\n--- a/{name}\n+++ b/{name}\n{body}"
        )
    }

    fn names(names: &[&str]) -> Vec<Vec<u8>> {
        names.iter().map(|name| name.as_bytes().to_vec()).collect()
    }

    fn diff_of(change: &FileChange) -> (&str, bool) {
        match change {
            FileChange::Modified { diff, truncated } => (diff.as_str(), *truncated),
            FileChange::Untracked | FileChange::Added => panic!("not modified: {change:?}"),
        }
    }

    #[test]
    fn each_section_goes_to_the_file_its_header_names() {
        let patch = format!(
            "{}{}",
            section("a b.rs", "@@ -1 +1 @@\n-x\n+y\n"),
            section("c.rs", "@@ -1 +1 @@\n-diff --git a/z b/z\n+q\n")
        );
        let changes = split_patch(patch.as_bytes(), &names(&["a b.rs", "c.rs"]), false);
        assert_eq!(changes.len(), 2);
        assert!(
            diff_of(changes.first().expect("change"))
                .0
                .starts_with("diff --git a/a b.rs b/a b.rs\n")
        );
        assert!(
            diff_of(changes.first().expect("change"))
                .0
                .ends_with("+y\n")
        );
        // A content line that looks like a header is prefixed (`-`/`+`/` `), so it stays in
        // its section.
        assert!(
            diff_of(changes.get(1).expect("change"))
                .0
                .contains("-diff --git a/z b/z\n")
        );
        assert!(!diff_of(changes.get(1).expect("change")).1);
    }

    #[test]
    fn a_second_section_for_the_same_file_is_appended() {
        let patch = format!(
            "{}{}",
            section("t", "deleted file mode 100644\n"),
            section("t", "new file mode 120000\n")
        );
        let changes = split_patch(patch.as_bytes(), &names(&["t"]), false);
        let (diff, truncated) = diff_of(changes.first().expect("change"));
        assert_eq!(diff.matches("diff --git a/t b/t").count(), 2);
        assert!(!truncated);
    }

    #[test]
    fn an_unexpected_header_never_lends_its_diff_to_another_file() {
        let patch = format!(
            "{}{}",
            section("a.rs", "+a\n"),
            section("other.rs", "+secret\n")
        );
        let changes = split_patch(patch.as_bytes(), &names(&["a.rs", "b.rs"]), false);
        assert!(diff_of(changes.first().expect("change")).0.contains("+a\n"));
        assert_eq!(diff_of(changes.get(1).expect("change")), ("", true));
    }

    #[test]
    fn quoted_paths_match_the_header_git_writes() {
        assert_eq!(
            diff_header(b"tab\there\"q\\.rs"),
            b"diff --git \"a/tab\\there\\\"q\\\\.rs\" \"b/tab\\there\\\"q\\\\.rs\"".to_vec()
        );
        assert_eq!(
            quote_git_path(b"a/", b"x\x01\x7f"),
            b"\"a/x\\001\\177\"".to_vec()
        );
        assert_eq!(
            quote_git_path(b"b/", "é ü.rs".as_bytes()),
            "b/é ü.rs".as_bytes()
        );
    }

    #[test]
    fn a_long_diff_is_cut_at_a_line_break_and_marked() {
        let body = "+0123456789\n".repeat(MAX_PACK_DIFF_FILE_BYTES / 12 + 10);
        let patch = section("big.rs", &body);
        let changes = split_patch(patch.as_bytes(), &names(&["big.rs"]), false);
        let (diff, truncated) = diff_of(changes.first().expect("change"));
        assert!(truncated);
        assert!(diff.len() <= MAX_PACK_DIFF_FILE_BYTES);
        assert!(diff.ends_with('\n'));
    }

    #[test]
    fn output_cut_at_the_total_limit_marks_the_last_and_missing_files() {
        let patch = format!(
            "{}{}",
            section("a.rs", "+a\n"),
            "diff --git a/b.rs b/b.rs\nind"
        );
        let changes = split_patch(patch.as_bytes(), &names(&["a.rs", "b.rs", "c.rs"]), true);
        assert!(!diff_of(changes.first().expect("change")).1);
        assert!(diff_of(changes.get(1).expect("change")).1);
        assert_eq!(diff_of(changes.get(2).expect("change")), ("", true));
    }

    #[test]
    fn the_diff_base_follows_the_query_unless_given() {
        let ast = |query: &str| crate::parser::parse_query(query).expect("parse");
        assert_eq!(pack_diff_base(&ast("ext:rs"), None).unwrap(), "worktree");
        assert_eq!(
            pack_diff_base(&ast("changed:staged & ext:rs"), None).unwrap(),
            "staged"
        );
        assert_eq!(
            pack_diff_base(&ast("changed:HEAD~1 | changed:staged"), None).unwrap(),
            "worktree"
        );
        assert_eq!(
            pack_diff_base(&ast("changed:staged"), Some("main")).unwrap(),
            "main"
        );
        let err = pack_diff_base(&ast("ext:rs"), Some("--output=x")).unwrap_err();
        assert_eq!(
            crate::request::explicit_error_code(&err),
            Some(ErrorCode::QueryValidation)
        );
    }
}
