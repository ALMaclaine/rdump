//! Process-level tests of what a hostile searched tree can do, from the fifth Rust-OE audit
//! (persona: a repository the user searches, or an MCP client points `root` at):
//!
//! - ignore files that are FIFOs (root or nested) hang no search; oversized ignore files are
//!   skipped with a diagnostic instead of being read and compiled whole (INPUT-1);
//! - discovery gaps (unreadable directories, the default depth cap) and semantic-budget
//!   exhaustion are never silent, and budget cuts exit 3 even mid-results (CLI-2);
//! - `--output` never blocks on a FIFO, and malformed `RDUMP_*` numbers are invalid input.

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

#[cfg(feature = "cli")]
mod contract {
    use std::fmt::Write as _;
    use std::fs;
    use std::path::Path;
    use std::process::{Command, Output, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    /// A generous bound: every run here finishes in well under a second unless it hangs.
    const LIMIT: Duration = Duration::from_secs(30);

    /// Runs `rdump` in `dir` with `envs`, failing the test (instead of hanging) if it has not
    /// exited within [`LIMIT`].
    #[expect(
        clippy::expect_used,
        clippy::panic,
        reason = "test fixture helper; a spawn failure or a hang should abort the test"
    )]
    fn rdump_env(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut command = crate::isolated::rdump_std();
        let _command = command
            .args(args)
            .current_dir(dir)
            .env("RDUMP_TEST_CONFIG_DIR", dir.join(".test-config"))
            .env_remove("RDUMP_LOG_DIAGNOSTICS")
            .env_remove("RDUMP_MAX_SEARCH_MILLIS")
            .envs(envs.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command.spawn().expect("spawn rdump");
        let pid = child.id();
        let (tx, rx) = mpsc::channel();
        let _waiter = std::thread::spawn(move || drop(tx.send(child.wait_with_output())));
        match rx.recv_timeout(LIMIT) {
            Ok(output) => output.expect("wait for rdump"),
            Err(_) => {
                drop(Command::new("kill").args(["-9", &pid.to_string()]).status());
                panic!("rdump {args:?} did not exit within {LIMIT:?}");
            },
        }
    }

    fn rdump(dir: &Path, args: &[&str]) -> Output {
        rdump_env(dir, args, &[])
    }

    fn stderr(output: &Output) -> String {
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    fn stdout(output: &Output) -> String {
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[cfg(unix)]
    #[expect(clippy::expect_used, reason = "test fixture helper")]
    fn mkfifo(path: &Path) {
        let made = Command::new("mkfifo").arg(path).status().expect("mkfifo");
        assert!(made.success(), "mkfifo {}", path.display());
    }

    /// Audit finding (high): a FIFO `.rdumpignore` at the root, or a nested `.gitignore` /
    /// `.ignore` / `.rdumpignore`, hung the CLI forever (and an MCP request never answered).
    #[cfg(unix)]
    #[test]
    fn fifo_ignore_files_never_hang_a_search() {
        for fifo in [
            ".rdumpignore",
            ".gitignore",
            ".ignore",
            "sub/.gitignore",
            "sub/.ignore",
            "sub/.rdumpignore",
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            fs::create_dir(dir.path().join(".git")).expect("mkdir .git");
            fs::create_dir(dir.path().join("sub")).expect("mkdir sub");
            fs::write(dir.path().join("a.txt"), "hi\n").expect("write");
            fs::write(dir.path().join("sub/b.txt"), "hi\n").expect("write");
            mkfifo(&dir.path().join(fifo));
            let output = rdump_env(
                dir.path(),
                &["search", "--format", "paths", "ext:txt"],
                &[("RDUMP_LOG_DIAGNOSTICS", "1")],
            );
            let err = stderr(&output);
            assert_eq!(output.status.code(), Some(0), "{fifo}: {err}");
            let found = stdout(&output);
            assert!(
                found.contains("a.txt") && found.contains("b.txt"),
                "{fifo}: {found}"
            );
            if fifo != ".rdumpignore" && fifo != ".gitignore" {
                // Nested and `.ignore` files go through the walk's rule loader, which reports
                // the skipped file.
                assert!(err.contains("not a regular file"), "{fifo}: {err}");
            }
        }
    }

    /// Nested ignore rules still apply (the loader that replaced the `ignore` crate's reading
    /// keeps its semantics): a nested `.gitignore` inside a repository, a nested
    /// `.rdumpignore` anywhere, and re-inclusion with `!`.
    #[test]
    fn nested_ignore_rules_keep_their_meaning() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir(dir.path().join(".git")).expect("mkdir .git");
        fs::create_dir_all(dir.path().join("sub/deeper")).expect("mkdir");
        for file in [
            "keep.txt",
            "sub/drop.txt",
            "sub/keep.txt",
            "sub/deeper/drop.log",
            "sub/deeper/back.log",
        ] {
            fs::write(dir.path().join(file), "hi\n").expect("write");
        }
        fs::write(dir.path().join("sub/.gitignore"), "drop.txt\n*.log\n").expect("write");
        fs::write(dir.path().join("sub/deeper/.rdumpignore"), "!back.log\n").expect("write");
        let output = rdump(dir.path(), &["search", "--format", "paths", "contains:hi"]);
        assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
        let found = stdout(&output);
        assert!(found.contains("keep.txt"), "{found}");
        assert!(found.contains("sub/keep.txt"), "{found}");
        assert!(!found.contains("drop.txt"), "{found}");
        assert!(!found.contains("drop.log"), "{found}");
        assert!(
            found.contains("back.log"),
            "re-included by the deeper .rdumpignore: {found}"
        );
    }

    /// Audit finding (high): a 12 MB nested `.rdumpignore` took 54 s and 5.4 GB. Ignore files
    /// over 1 MiB are now skipped with a diagnostic, and their rules do not apply.
    #[test]
    fn oversized_nested_ignore_files_are_skipped_with_a_diagnostic() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir(dir.path().join("sub")).expect("mkdir");
        fs::write(dir.path().join("sub/x.txt"), "hi\n").expect("write");
        let mut huge = String::from("x.txt\n");
        let mut index = 0usize;
        while huge.len() <= 1024 * 1024 {
            let _infallible = writeln!(huge, "*x{index}a*b{index}*c/**/z{index}");
            index += 1;
        }
        fs::write(dir.path().join("sub/.rdumpignore"), huge).expect("write");
        let started = std::time::Instant::now();
        let output = rdump_env(
            dir.path(),
            &["search", "--format", "paths", "ext:txt"],
            &[("RDUMP_LOG_DIAGNOSTICS", "1")],
        );
        assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
        assert!(
            stdout(&output).contains("x.txt"),
            "the skipped file's rules do not apply"
        );
        assert!(
            stderr(&output).contains("exceeds 1048576 bytes"),
            "{}",
            stderr(&output)
        );
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    /// Audit finding (high): an unreadable directory, or a file below the default depth cap
    /// of 100, was left out with `full_success`, exit 0, and nothing on stderr.
    #[cfg(unix)]
    #[test]
    fn discovery_gaps_are_reported_on_stderr() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.txt"), "hi\n").expect("write");
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).expect("mkdir");
        fs::write(locked.join("b.txt"), "hi\n").expect("write");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");
        let readable_anyway = fs::read_dir(&locked).is_ok();
        let output = rdump(dir.path(), &["search", "--format", "paths", "ext:txt"]);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("chmod back");
        if !readable_anyway {
            let err = stderr(&output);
            assert_eq!(output.status.code(), Some(0), "{err}");
            assert!(
                err.contains("results are incomplete") && err.contains("1 unreadable entry"),
                "{err}"
            );
        }

        let deep = tempfile::tempdir().expect("tempdir");
        fs::write(deep.path().join("top.txt"), "needle\n").expect("write");
        let mut path = deep.path().to_path_buf();
        for _ in 0..101 {
            path.push("d");
        }
        fs::create_dir_all(&path).expect("mkdir deep");
        fs::write(path.join("deep.txt"), "needle\n").expect("write");
        let deep_output = rdump(
            deep.path(),
            &["search", "--format", "paths", "contains:needle"],
        );
        let deep_err = stderr(&deep_output);
        assert_eq!(deep_output.status.code(), Some(0), "{deep_err}");
        assert!(
            deep_err.contains("deeper than 100 levels not searched"),
            "{deep_err}"
        );

        // An explicit --max-depth is the request, not a gap.
        let explicit = rdump(
            deep.path(),
            &[
                "search",
                "--format",
                "paths",
                "--max-depth",
                "3",
                "contains:needle",
            ],
        );
        assert_eq!(
            stderr(&explicit),
            "",
            "explicit depth limit is not a warning"
        );
    }

    /// Audit finding (fifth pass): the exit-3 test used a 1 ms budget, which ends during
    /// discovery and exits 3 through an older path, so removing the mid-results check left
    /// it passing. Find a budget that cuts the search after results were produced. A content
    /// predicate keeps semantic budgets out of it, so only the execution-budget path can exit 3.
    #[test]
    fn a_budget_cut_after_results_exits_three() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = "fn alpha() { let value = 1; }\nfn beta() { alpha(); }\n".repeat(40);
        for index in 0..3000 {
            fs::write(dir.path().join(format!("f{index:04}.rs")), &source).expect("write");
        }
        let mut budget = 25u64;
        while budget <= 20_000 {
            let budget_arg = budget.to_string();
            let output = rdump(
                dir.path(),
                &[
                    "search",
                    "--format",
                    "paths",
                    "--execution-budget-ms",
                    &budget_arg,
                    "contains:alpha",
                ],
            );
            let err = stderr(&output);
            let found = stdout(&output);
            match output.status.code() {
                Some(3) if !found.trim().is_empty() => {
                    assert!(err.contains("truncated by execution_budget"), "{err}");
                    return;
                },
                // Cut during discovery (no results yet): try a larger budget.
                Some(3) => budget *= 2,
                Some(0) => panic!(
                    "the search finished within {budget} ms before any budget cut mid-results; \
                     enlarge the fixture"
                ),
                other => panic!("unexpected exit {other:?}: {err}"),
            }
        }
        panic!("no budget up to 20 s cut the search mid-results");
    }

    /// Audit finding (medium): semantic-budget exhaustion dropped real matches but printed
    /// only a "note" and exited 0, so padding a file hid it.
    #[test]
    fn semantic_budget_exhaustion_is_a_warning_and_exits_three() {
        let dir = tempfile::tempdir().expect("tempdir");
        let padded = format!(
            "fn f() {{ let x = {}1{}; }}\nfn g() {{}}\n",
            "(".repeat(80_000),
            ")".repeat(80_000)
        );
        fs::write(dir.path().join("deep.rs"), padded).expect("write");
        let output = rdump(
            dir.path(),
            &[
                "search",
                "--format",
                "paths",
                "--semantic-budget-ms",
                "5",
                "func:g",
            ],
        );
        let err = stderr(&output);
        assert_eq!(output.status.code(), Some(3), "{err}");
        assert!(
            err.contains("rdump: warning: results are incomplete")
                && err.contains("semantic budget exhausted in 1 file"),
            "{err}"
        );
    }

    /// Audit finding (minor): `-o` naming an existing FIFO blocked in `open` before the search
    /// started. Non-regular destinations other than character devices are refused.
    #[cfg(unix)]
    #[test]
    fn output_to_a_fifo_is_refused_without_blocking() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.txt"), "hi\n").expect("write");
        let fifo = dir.path().join("out.fifo");
        mkfifo(&fifo);
        let output = rdump(
            dir.path(),
            &[
                "search", "--format", "paths", "--output", "out.fifo", "ext:txt",
            ],
        );
        let err = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{err}");
        assert!(err.contains("Refusing to write output"), "{err}");

        // A character device is still written directly.
        let devnull = rdump(
            dir.path(),
            &[
                "search",
                "--format",
                "paths",
                "--output",
                "/dev/null",
                "ext:txt",
            ],
        );
        assert_eq!(devnull.status.code(), Some(0), "{}", stderr(&devnull));
    }

    /// Audit finding (low): `RDUMP_MAX_SEARCH_MILLIS=5s` silently meant "no budget".
    #[test]
    fn malformed_numeric_environment_values_are_invalid_input() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.txt"), "hi\n").expect("write");
        for (name, value) in [
            ("RDUMP_MAX_SEARCH_MILLIS", "5s"),
            ("RDUMP_MAX_SEARCH_MILLIS", "-1"),
            ("RDUMP_LOG_DIAGNOSTICS", "yes please"),
        ] {
            let output = rdump_env(
                dir.path(),
                &["search", "--format", "paths", "ext:txt"],
                &[(name, value)],
            );
            let err = stderr(&output);
            assert_eq!(output.status.code(), Some(2), "{name}={value}: {err}");
            assert!(err.contains(name), "{name}={value}: {err}");
        }
        let fine = rdump_env(
            dir.path(),
            &["search", "--format", "paths", "ext:txt"],
            &[
                ("RDUMP_MAX_SEARCH_MILLIS", "60000"),
                ("RDUMP_LOG_DIAGNOSTICS", "0"),
            ],
        );
        assert_eq!(fine.status.code(), Some(0), "{}", stderr(&fine));
    }
}
