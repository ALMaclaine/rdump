//! Repository-controlled files (ignore files, config) read without blocking or unbounded
//! reads (Rust-OE INPUT-1, INPUT-5).
//!
//! A searched tree is attacker-controlled: an ignore file may be a FIFO (opening it for
//! reading blocks until a writer appears), a device, a symlink swapped in after a check, or
//! many megabytes of pathological globs. Every such file is read through
//! [`read_regular_bounded`]: the path must name a regular file before it is opened, the open
//! never blocks (`O_NONBLOCK` where the platform defines it), and the opened file must still be
//! the same regular file. The `ignore` crate's own ignore-file reading is disabled; this module
//! rebuilds its per-directory rules from files read this way ([`IgnoreTree`]).
//!
//! Platform coverage: on Unix the post-open check compares device and inode. On Windows `std`
//! exposes no stable file identity and `File::open` follows symlinks, so only the pre-open
//! check applies: a symlink (or any non-regular file) already in place is rejected, but a swap
//! between that check and the open is not detected. Windows has no FIFOs in the file
//! namespace, so the non-blocking open is not needed there.

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::SearchDiagnostic;

/// Largest single ignore file (`.rdumpignore`, `.gitignore`, `.ignore`, `info/exclude`, the
/// global rdump ignore file) whose rules are applied. Larger files are skipped with a
/// diagnostic rather than read unbounded.
pub const MAX_IGNORE_FILE_BYTES: u64 = 1024 * 1024;

/// Total bytes of ignore files one discovery walk reads. Ignore files found after the budget
/// is spent are skipped with a diagnostic (each file's globs are compiled and matched against
/// every entry below it, so the total, not just each file, bounds CPU and memory).
pub const MAX_TOTAL_IGNORE_BYTES: u64 = 2 * 1024 * 1024;

/// Total ignore rules (non-empty, non-comment lines) one discovery walk compiles. Matching
/// cost grows with the number of compiled globs rather than bytes: 2 MiB of crafted globs
/// held ~600 MB, while real repositories use at most a few thousand rules. Lines past the
/// budget are not applied and the file is reported.
pub const MAX_TOTAL_IGNORE_RULES: usize = 10_000;

/// Flag that makes `open(2)` return immediately on a FIFO without a writer. `std` exposes no
/// constant and rdump has no `libc` dependency, so the per-platform values are spelled out
/// (each checked against `libc` 0.2.191's `O_NONBLOCK` for that target); on Unix targets not
/// listed here the post-open checks still reject a non-regular file, but a FIFO swapped in
/// between the check and the open can block.
#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
const O_NONBLOCK: i32 = 0x4;
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "mips32r6",
        target_arch = "mips64r6"
    )
))]
const O_NONBLOCK: i32 = 0x80;
#[cfg(all(
    any(target_os = "linux", target_os = "android"),
    any(target_arch = "sparc", target_arch = "sparc64")
))]
const O_NONBLOCK: i32 = 0x4000;
#[cfg(any(
    target_os = "emscripten",
    all(
        any(target_os = "linux", target_os = "android"),
        not(any(
            target_arch = "mips",
            target_arch = "mips64",
            target_arch = "mips32r6",
            target_arch = "mips64r6",
            target_arch = "sparc",
            target_arch = "sparc64"
        ))
    )
))]
const O_NONBLOCK: i32 = 0o4000;
#[cfg(any(
    target_os = "illumos",
    target_os = "solaris",
    target_os = "haiku",
    target_os = "nto"
))]
const O_NONBLOCK: i32 = 0x80;
#[cfg(target_os = "aix")]
const O_NONBLOCK: i32 = 0x4;
#[cfg(target_os = "hurd")]
const O_NONBLOCK: i32 = 0x8;
#[cfg(target_os = "cygwin")]
const O_NONBLOCK: i32 = 0x4000;
#[cfg(target_os = "redox")]
const O_NONBLOCK: i32 = 0x4_0000;
#[cfg(all(
    unix,
    not(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
        target_os = "linux",
        target_os = "android",
        target_os = "emscripten",
        target_os = "illumos",
        target_os = "solaris",
        target_os = "haiku",
        target_os = "nto",
        target_os = "aix",
        target_os = "hurd",
        target_os = "cygwin",
        target_os = "redox"
    ))
))]
const O_NONBLOCK: i32 = 0;

/// An opened regular file and its metadata.
pub(crate) type OpenedFile = (File, Metadata);

/// Directory to its cached rules chain.
type DirRulesCache = HashMap<PathBuf, Arc<DirRules>>;

/// Outcome of [`open_regular_file`] / [`read_regular_bounded`].
#[derive(Debug)]
pub(crate) enum RegularRead<T> {
    /// No entry at the path.
    Missing,
    /// The path is not a regular file (FIFO, socket, device, directory, or — when symlinks
    /// are not followed — a symlink), or it changed between the check and the open.
    NotRegular,
    /// The file is larger than the read limit.
    TooLarge,
    /// The regular file (and, for reads, its contents).
    Regular(T),
}

/// Opens `path` only if it is a regular file, without blocking.
///
/// With `follow_symlinks == false` the path itself must be a regular file (a symlink is
/// [`RegularRead::NotRegular`]). On Unix the opened file must be the same file that was
/// checked (same device and inode), so a swap between the check and the open is rejected; on
/// other platforms only the opened file's type is re-checked (see the module docs).
///
/// # Errors
/// I/O errors other than the path being absent.
pub(crate) fn open_regular_file(
    path: &Path,
    follow_symlinks: bool,
) -> io::Result<RegularRead<OpenedFile>> {
    let checked = if follow_symlinks {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    };
    let checked = match checked {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(RegularRead::Missing),
        Err(err) => return Err(err),
    };
    if !checked.is_file() {
        return Ok(RegularRead::NotRegular);
    }
    let file = open_nonblocking(path)?;
    let opened = file.metadata()?;
    if !still_the_checked_regular_file(&checked, &opened) {
        return Ok(RegularRead::NotRegular);
    }
    Ok(RegularRead::Regular((file, opened)))
}

/// Whether the opened file is a regular file and the same file that was checked before the
/// open (the post-open half of [`open_regular_file`]'s swap protection).
fn still_the_checked_regular_file(checked: &Metadata, opened: &Metadata) -> bool {
    opened.is_file() && same_file(checked, opened)
}

/// Reads at most `limit` bytes of a regular file through [`open_regular_file`].
///
/// # Errors
/// I/O errors other than the path being absent.
pub(crate) fn read_regular_bounded(
    path: &Path,
    follow_symlinks: bool,
    limit: u64,
) -> io::Result<RegularRead<Vec<u8>>> {
    let (file, _metadata) = match open_regular_file(path, follow_symlinks)? {
        RegularRead::Regular(opened) => opened,
        RegularRead::Missing => return Ok(RegularRead::Missing),
        RegularRead::NotRegular => return Ok(RegularRead::NotRegular),
        RegularRead::TooLarge => return Ok(RegularRead::TooLarge),
    };
    let mut bytes = Vec::new();
    let _read = file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > limit) {
        return Ok(RegularRead::TooLarge);
    }
    Ok(RegularRead::Regular(bytes))
}

#[cfg(unix)]
fn open_nonblocking(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_nonblocking(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[cfg(unix)]
fn same_file(checked: &Metadata, opened: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    checked.dev() == opened.dev() && checked.ino() == opened.ino()
}

/// No stable file identity in `std` outside Unix (`windows_by_handle` is unstable); the
/// caller still requires the opened file to be a regular file.
#[cfg(not(unix))]
fn same_file(_checked: &Metadata, _opened: &Metadata) -> bool {
    true
}

/// Per-directory ignore rules, mirroring the `ignore` crate's model: `.rdumpignore` (custom),
/// `.ignore`, `.gitignore` and `.git/info/exclude` for one directory, linked to its parent.
#[derive(Debug)]
struct DirRules {
    custom: Gitignore,
    dot_ignore: Gitignore,
    git_ignore: Gitignore,
    git_exclude: Gitignore,
    /// The directory contains `.git` or `.jj` (a repository boundary).
    has_git: bool,
    parent: Option<Arc<DirRules>>,
}

impl DirRules {
    fn chain(self: &Arc<Self>) -> impl Iterator<Item = &DirRules> {
        std::iter::successors(Some(self.as_ref()), |rules| rules.parent.as_deref())
    }
}

/// Ignore rules for one discovery walk, built lazily per directory from files read through
/// [`read_regular_bounded`] under a per-file and a total byte budget.
///
/// Precedence follows the `ignore` crate this replaces: for an entry, each rule kind is looked
/// up from the entry's directory outwards (the first match of a kind wins), `.gitignore` and
/// `info/exclude` apply only inside a repository and not across a nested repository boundary,
/// and kinds rank `.rdumpignore` > `.ignore` > `.gitignore` > `info/exclude` > the user's
/// global gitignore > the global rdump ignore file. Ancestors of the root contribute rules too.
#[derive(Debug)]
pub(crate) struct IgnoreTree {
    dirs: Mutex<DirRulesCache>,
    remaining_bytes: Mutex<u64>,
    remaining_rules: Mutex<usize>,
    diagnostics: Mutex<Vec<SearchDiagnostic>>,
    git_global: Gitignore,
    explicit: Gitignore,
}

impl IgnoreTree {
    /// Rules for a walk, with the user's global gitignore and the global rdump ignore file
    /// (`explicit_ignore`, if any).
    pub(crate) fn new(explicit_ignore: Option<&Path>) -> Self {
        let tree = Self {
            dirs: Mutex::new(HashMap::new()),
            remaining_bytes: Mutex::new(MAX_TOTAL_IGNORE_BYTES),
            remaining_rules: Mutex::new(MAX_TOTAL_IGNORE_RULES),
            diagnostics: Mutex::new(Vec::new()),
            git_global: Gitignore::global().0,
            explicit: Gitignore::empty(),
        };
        let explicit = explicit_ignore.map_or_else(Gitignore::empty, |path| {
            let base = path.parent().unwrap_or(path);
            tree.load(base, path, true)
        });
        Self { explicit, ..tree }
    }

    /// Diagnostics for ignore files that were skipped (not regular, too large, over budget).
    pub(crate) fn take_diagnostics(&self) -> Vec<SearchDiagnostic> {
        std::mem::take(
            &mut *self
                .diagnostics
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    /// Whether `path` (absolute, `is_dir` as walked) is ignored, and whether a rule explicitly
    /// re-included it (a whitelisted hidden entry is not hidden-filtered, as in `ignore`).
    pub(crate) fn matched(&self, path: &Path, is_dir: bool) -> Match<()> {
        let Some(dir) = path.parent() else {
            return Match::None;
        };
        let rules = self.rules_for(dir);
        let any_git = rules.chain().any(|level| level.has_git);
        let (mut custom, mut dot_ignore, mut git_ignore, mut git_exclude) =
            (Match::None, Match::None, Match::None, Match::None);
        let mut saw_git = false;
        for level in rules.chain() {
            if custom.is_none() {
                custom = level.custom.matched(path, is_dir).map(|_| ());
            }
            if dot_ignore.is_none() {
                dot_ignore = level.dot_ignore.matched(path, is_dir).map(|_| ());
            }
            if any_git && !saw_git && git_ignore.is_none() {
                git_ignore = level.git_ignore.matched(path, is_dir).map(|_| ());
            }
            if any_git && !saw_git && git_exclude.is_none() {
                git_exclude = level.git_exclude.matched(path, is_dir).map(|_| ());
            }
            saw_git = saw_git || level.has_git;
        }
        let global = if any_git {
            self.git_global.matched(path, is_dir).map(|_| ())
        } else {
            Match::None
        };
        let explicit = self.explicit.matched(path, is_dir).map(|_| ());
        custom
            .or(dot_ignore)
            .or(git_ignore)
            .or(git_exclude)
            .or(global)
            .or(explicit)
    }

    /// The rules chain for `dir`, building (and caching) it and its ancestors on first use.
    fn rules_for(&self, dir: &Path) -> Arc<DirRules> {
        if let Some(rules) = self
            .dirs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(dir)
        {
            return Arc::clone(rules);
        }
        // Collect the uncached ancestors (outermost last), then build them outermost first.
        let mut missing = Vec::new();
        let mut parent = None;
        let mut cursor = Some(dir);
        while let Some(current) = cursor {
            if let Some(rules) = self
                .dirs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(current)
            {
                parent = Some(Arc::clone(rules));
                break;
            }
            missing.push(current.to_path_buf());
            cursor = current.parent().filter(|next| !next.as_os_str().is_empty());
        }
        for current in missing.into_iter().rev() {
            let rules = Arc::new(self.build_dir(&current, parent.take()));
            let _previous = self
                .dirs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(current, Arc::clone(&rules));
            parent = Some(rules);
        }
        parent.unwrap_or_else(|| {
            Arc::new(DirRules {
                custom: Gitignore::empty(),
                dot_ignore: Gitignore::empty(),
                git_ignore: Gitignore::empty(),
                git_exclude: Gitignore::empty(),
                has_git: false,
                parent: None,
            })
        })
    }

    fn build_dir(&self, dir: &Path, parent: Option<Arc<DirRules>>) -> DirRules {
        let git_marker = fs::symlink_metadata(dir.join(".git")).ok();
        let has_git = git_marker.is_some() || fs::symlink_metadata(dir.join(".jj")).is_ok();
        let git_exclude = git_marker
            .and_then(|marker| git_common_dir(dir, &marker))
            .map_or_else(Gitignore::empty, |common| {
                self.load(dir, &common.join("info/exclude"), false)
            });
        DirRules {
            custom: self.load(dir, &dir.join(".rdumpignore"), false),
            dot_ignore: self.load(dir, &dir.join(".ignore"), false),
            git_ignore: self.load(dir, &dir.join(".gitignore"), false),
            git_exclude,
            has_git,
            parent,
        }
    }

    /// Compiles the ignore file at `path` (rules relative to `base`), or an empty matcher when
    /// it is absent, not a regular file, too large, over the walk budget, or unreadable.
    fn load(&self, base: &Path, path: &Path, follow_symlinks: bool) -> Gitignore {
        let limit = MAX_IGNORE_FILE_BYTES.min(
            *self
                .remaining_bytes
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let skipped = |why: &str| {
            self.diagnostics
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(SearchDiagnostic::walk_warning(
                    Some(path.to_path_buf()),
                    format!("Ignore file {} not applied: {why}", path.display()),
                ));
            Gitignore::empty()
        };
        let bytes = match read_regular_bounded(path, follow_symlinks, limit) {
            Ok(RegularRead::Regular(bytes)) => bytes,
            Ok(RegularRead::Missing) => return Gitignore::empty(),
            Ok(RegularRead::NotRegular) => return skipped("it is not a regular file"),
            Ok(RegularRead::TooLarge) if limit < MAX_IGNORE_FILE_BYTES => {
                return skipped(&format!(
                    "the walk already read its {MAX_TOTAL_IGNORE_BYTES}-byte ignore-file budget"
                ));
            },
            Ok(RegularRead::TooLarge) => {
                return skipped(&format!("it exceeds {MAX_IGNORE_FILE_BYTES} bytes"));
            },
            Err(err) => return skipped(&format!("it could not be read ({err})")),
        };
        {
            let mut remaining = self
                .remaining_bytes
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *remaining = remaining.saturating_sub(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut builder = GitignoreBuilder::new(base);
        let mut remaining_rules = self
            .remaining_rules
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut truncated = false;
        for (index, line) in text.lines().enumerate() {
            let line = if index == 0 {
                line.trim_start_matches('\u{feff}')
            } else {
                line
            };
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                if *remaining_rules == 0 {
                    truncated = true;
                    break;
                }
                *remaining_rules -= 1;
            }
            // Invalid globs are skipped, as the `ignore` crate does.
            let _added = builder.add_line(Some(path.to_path_buf()), line);
        }
        drop(remaining_rules);
        if truncated {
            let _empty = skipped(&format!(
                "only part of it was applied: the walk compiles at most {MAX_TOTAL_IGNORE_RULES} ignore rules"
            ));
        }
        builder.build().unwrap_or_else(|_| Gitignore::empty())
    }
}

/// The repository's common git directory for `dir/.git` (a directory, or a worktree's
/// `gitdir:` file pointing at a directory with an optional `commondir`).
fn git_common_dir(dir: &Path, marker: &Metadata) -> Option<PathBuf> {
    let dot_git = dir.join(".git");
    if marker.is_dir() {
        return Some(dot_git);
    }
    if !marker.is_file() {
        return None;
    }
    let RegularRead::Regular(bytes) = read_regular_bounded(&dot_git, false, 4096).ok()? else {
        return None;
    };
    let text = String::from_utf8(bytes).ok()?;
    let git_dir = dir.join(text.trim().strip_prefix("gitdir:")?.trim());
    let common = match read_regular_bounded(&git_dir.join("commondir"), false, 4096).ok()? {
        RegularRead::Regular(common) => git_dir.join(String::from_utf8(common).ok()?.trim()),
        RegularRead::Missing | RegularRead::NotRegular | RegularRead::TooLarge => git_dir,
    };
    Some(common)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_files_are_read_within_the_limit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f");
        fs::write(&path, b"abc").expect("write");
        assert!(matches!(
            read_regular_bounded(&path, false, 3).expect("read"),
            RegularRead::Regular(bytes) if bytes == b"abc"
        ));
        assert!(matches!(
            read_regular_bounded(&path, false, 2).expect("read"),
            RegularRead::TooLarge
        ));
        assert!(matches!(
            read_regular_bounded(&dir.path().join("absent"), false, 2).expect("read"),
            RegularRead::Missing
        ));
        assert!(matches!(
            read_regular_bounded(dir.path(), true, 2).expect("read"),
            RegularRead::NotRegular
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_rejected_unless_followed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("target");
        fs::write(&target, b"x").expect("write");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        assert!(matches!(
            read_regular_bounded(&link, false, 10).expect("read"),
            RegularRead::NotRegular
        ));
        assert!(matches!(
            read_regular_bounded(&link, true, 10).expect("read"),
            RegularRead::Regular(_)
        ));
    }

    /// The pre-open check rejects a symlink on Windows as well (Windows CI lane). Creating a
    /// symlink needs Developer Mode or an elevated token there, so the test returns early when
    /// the platform refuses it.
    #[cfg(windows)]
    #[test]
    fn symlinks_are_rejected_unless_followed_on_windows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("target");
        fs::write(&target, b"x").expect("write");
        let link = dir.path().join("link");
        if std::os::windows::fs::symlink_file(&target, &link).is_err() {
            return; // no symlink privilege on this host
        }
        assert!(matches!(
            read_regular_bounded(&link, false, 10).expect("read"),
            RegularRead::NotRegular
        ));
        assert!(matches!(
            read_regular_bounded(&link, true, 10).expect("read"),
            RegularRead::Regular(_)
        ));
    }

    /// Sixth-pass audit: the post-open identity check had no test that could fail; making it
    /// always succeed (or comparing the device or the inode instead of both) kept every test
    /// green.
    /// A swap between the check and the open cannot be staged deterministically, so the check
    /// itself is tested with the metadata such a swap would produce.
    #[cfg(unix)]
    #[test]
    fn the_post_open_check_rejects_a_different_or_non_regular_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        fs::write(&first, b"1").expect("write");
        fs::write(&second, b"2").expect("write");
        let checked = fs::symlink_metadata(&first).expect("stat");
        let reopened = File::open(&first)
            .and_then(|file| file.metadata())
            .expect("open");
        let swapped = File::open(&second)
            .and_then(|file| file.metadata())
            .expect("open");
        let directory = fs::metadata(dir.path()).expect("stat dir");
        assert!(still_the_checked_regular_file(&checked, &reopened));
        assert!(
            !still_the_checked_regular_file(&checked, &swapped),
            "another file on the same device (only the inode differs)"
        );
        assert!(!still_the_checked_regular_file(&checked, &directory));
    }

    /// A FIFO with no writer is rejected without blocking; the open runs on a helper thread so
    /// a regression fails the test instead of hanging it.
    #[cfg(unix)]
    #[test]
    fn a_fifo_is_rejected_without_blocking() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fifo = dir.path().join("fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(status.success());
        let (tx, rx) = std::sync::mpsc::channel();
        let _reader = std::thread::spawn(move || {
            drop(
                tx.send(
                    read_regular_bounded(&fifo, false, 10)
                        .map(|read| matches!(read, RegularRead::NotRegular)),
                ),
            );
        });
        let rejected = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("reading a FIFO blocked"));
        assert!(rejected.expect("no I/O error"));
    }

    /// The non-blocking open itself (not only the pre-open check) must not block on a FIFO:
    /// this is what protects against a FIFO swapped in after the check.
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    #[test]
    fn the_open_itself_does_not_block_on_a_fifo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fifo = dir.path().join("fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(status.success());
        let (tx, rx) = std::sync::mpsc::channel();
        let _opener = std::thread::spawn(move || {
            let _sent = tx.send(open_nonblocking(&fifo).is_ok());
        });
        let opened = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("opening a FIFO blocked"));
        assert!(opened);
    }

    /// Rules past the walk's rule budget are not compiled; earlier ones still apply.
    #[test]
    fn the_rule_budget_stops_compiling_with_a_diagnostic() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tree = IgnoreTree::new(None);
        *tree
            .remaining_rules
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = 1;
        fs::write(dir.path().join(".ignore"), "# comment\n\na.txt\nb.txt\n").expect("write");
        let rules = tree.load(dir.path(), &dir.path().join(".ignore"), false);
        assert!(rules.matched(dir.path().join("a.txt"), false).is_ignore());
        assert!(rules.matched(dir.path().join("b.txt"), false).is_none());
        let diagnostics = tree.take_diagnostics();
        assert!(
            diagnostics.first().is_some_and(|diagnostic| diagnostic
                .message
                .contains(&MAX_TOTAL_IGNORE_RULES.to_string())),
            "{diagnostics:?}"
        );
    }

    /// Only an absent path is `Missing`; any other stat failure (here, a parent directory
    /// that cannot be searched) is an error (eighth-pass mutation testing: reporting every
    /// stat failure as missing passed the suite).
    #[cfg(unix)]
    #[test]
    fn a_stat_failure_other_than_absence_is_an_error() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).expect("mkdir");
        fs::write(locked.join("f.txt"), "x").expect("write");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");
        // Root can search the directory anyway; there is nothing to check then.
        let searchable = fs::metadata(locked.join("f.txt")).is_ok();
        let result = open_regular_file(&locked.join("f.txt"), false);
        let absent = open_regular_file(&dir.path().join("absent.txt"), false);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("chmod");
        assert!(matches!(absent, Ok(RegularRead::Missing)));
        if !searchable {
            assert!(
                result.is_err_and(|err| err.kind() == io::ErrorKind::PermissionDenied),
                "an unsearchable parent is an error, not a missing file"
            );
        }
    }

    /// A fresh walk applies ignore files up to the whole 2 MiB budget: two files of 900 KiB
    /// (each under the per-file limit) are both read (eighth-pass mutation testing: the
    /// budget tests preset a tiny budget, so a budget of about 1 MiB passed them).
    #[test]
    fn a_fresh_walk_reads_ignore_files_up_to_the_total_budget() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tree = IgnoreTree::new(None);
        let padding = format!("# {}\n", "p".repeat(99)).repeat(9 * 1024);
        let padded = u64::try_from(padding.len()).expect("small");
        assert!(padded * 2 < MAX_TOTAL_IGNORE_BYTES);
        assert!(padded > MAX_TOTAL_IGNORE_BYTES / 4);
        for name in ["a.txt", "b.txt"] {
            let sub = dir.path().join(name.trim_end_matches(".txt"));
            fs::create_dir(&sub).expect("mkdir");
            fs::write(sub.join(".ignore"), format!("{padding}{name}\n")).expect("write");
            let rules = tree.load(&sub, &sub.join(".ignore"), false);
            assert!(rules.matched(sub.join(name), false).is_ignore(), "{name}");
        }
        assert!(tree.take_diagnostics().is_empty());
    }

    #[test]
    fn the_total_budget_skips_later_files_with_a_diagnostic() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tree = IgnoreTree::new(None);
        *tree
            .remaining_bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = 4;
        fs::write(dir.path().join(".ignore"), "a.txt\n").expect("write");
        let rules = tree.load(dir.path(), &dir.path().join(".ignore"), false);
        assert!(rules.is_empty());
        let diagnostics = tree.take_diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert!(
            diagnostics
                .first()
                .is_some_and(|diagnostic| diagnostic.message.contains("budget")),
            "{diagnostics:?}"
        );
    }
}
