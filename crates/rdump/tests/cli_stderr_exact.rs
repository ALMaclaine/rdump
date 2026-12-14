//! Exact stderr text of `rdump search` failures and incomplete-result summaries.
//!
//! Sixth-pass audit (mutation testing): the existing contract tests only looked for
//! substrings, so
//! - the binary's final error escaping (`main.rs`) could stop escaping ESC, or escape the
//!   newlines of a multi-line error instead, with every test green: no test fed it a hostile
//!   error message (INPUT-2);
//! - the incomplete-results summary could print "; 0 errors", "; semantic budget exhausted in
//!   0 files" and similar zero counters (`>` replaced by `>=`), because no test compared a
//!   whole summary line (CLI-2/CLI-4).

#[path = "support/linked_deps.rs"]
mod linked_deps;

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;

#[cfg(feature = "cli")]
mod stderr_text {
    #[cfg(unix)]
    use std::fs;
    use std::path::Path;
    use std::process::{Output, Stdio};

    #[expect(
        clippy::expect_used,
        reason = "test fixture helper; a spawn failure should abort the test"
    )]
    fn rdump(dir: &Path, args: &[&str]) -> Output {
        crate::isolated::rdump_std()
            .args(args)
            .current_dir(dir)
            .env("RDUMP_TEST_CONFIG_DIR", dir.join(".test-config"))
            .env_remove("RDUMP_LOG_DIAGNOSTICS")
            .env_remove("RDUMP_MAX_SEARCH_MILLIS")
            .stdin(Stdio::null())
            .output()
            .expect("spawn rdump")
    }

    fn stderr(output: &Output) -> String {
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    #[cfg(unix)]
    const DETAILS: &str = "; set RDUMP_LOG_DIAGNOSTICS=1 or use --format json for details\n";

    /// A query whose error message (from the regex parser) embeds a terminal escape: the
    /// final error is printed with ESC escaped and its line structure kept.
    #[test]
    fn a_hostile_error_message_is_escaped_but_keeps_its_lines() {
        let dir = tempfile::tempdir().expect("tempdir");
        let output = rdump(dir.path(), &["search", "matches:\"\u{1b}[2J(\""]);
        let err = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{err}");
        assert!(!err.contains('\u{1b}'), "raw ESC on stderr: {err:?}");
        assert!(err.contains("\\u{1b}[2J("), "{err:?}");
        assert!(
            err.trim_end().lines().count() > 1 && !err.contains("\\u{a}"),
            "the multi-line error keeps real newlines: {err:?}"
        );
    }

    /// One unreadable file: the summary names exactly one error and nothing else.
    #[cfg(unix)]
    #[test]
    fn the_summary_for_one_skipped_file_is_exact() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("ok.txt"), "hello\n").expect("write");
        let locked = dir.path().join("locked.txt");
        fs::write(&locked, "hello\n").expect("write");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");
        if fs::read(&locked).is_ok() {
            return; // Running as root: nothing is skipped.
        }
        let output = rdump(
            dir.path(),
            &[
                "search",
                "--format",
                "paths",
                "--color",
                "never",
                "contains:hello",
            ],
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).expect("chmod back");
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(
            stderr(&output),
            format!(
                "rdump: warning: results are incomplete (status partial_success; 1 error){DETAILS}"
            )
        );
    }

    /// One unreadable directory: the summary names the walk gap and no error count.
    #[cfg(unix)]
    #[test]
    fn the_summary_for_one_unreadable_directory_is_exact() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("ok.txt"), "hello\n").expect("write");
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).expect("mkdir");
        fs::write(sub.join("x.txt"), "hello\n").expect("write");
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).expect("chmod");
        if fs::read_dir(&sub).is_ok() {
            fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).expect("chmod back");
            return; // Running as root.
        }
        let output = rdump(
            dir.path(),
            &[
                "search",
                "--format",
                "paths",
                "--color",
                "never",
                "contains:hello",
            ],
        );
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).expect("chmod back");
        assert_eq!(output.status.code(), Some(0));
        let err = stderr(&output);
        // The walk error is also counted as an error diagnostic ("1 error"); that count is
        // not pinned here, only that the gap is named and no zero counter is printed.
        assert!(
            err.starts_with("rdump: warning: results are incomplete (status partial_success; ")
                && err.ends_with(&format!("; 1 unreadable entry not searched){DETAILS}"))
                && !err.contains("; 0 ")
                && !err.contains(" 0 file"),
            "{err:?}"
        );
    }
}
