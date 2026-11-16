//! Process-level tests of the `rdump search` failure and input-boundary contract found by
//! the fourth Rust-OE audit: incomplete results are never silent (CLI-2, CLI-4), the
//! execution budget exits 3, configuration outside the search root and non-regular config
//! files are not read (INPUT-5), and names from the searched tree cannot drive the
//! terminal (INPUT-2).

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
// Dependencies of this package used only by its other targets
// (`unused_crate_dependencies` is forbidden workspace-wide).
use anyhow as _;
use assert_cmd as _;
#[cfg(feature = "tokenizer")]
use bpe_openai as _;
use chrono as _;
#[cfg(feature = "cli")]
use clap as _;
use dirs as _;
use dunce as _;
use filetime as _;
use futures as _;
use glob as _;
use globset as _;
use ignore as _;
use pest as _;
use pest_derive as _;
use predicates as _;
use rayon as _;
use rdump as _;
use rdump_contracts as _;
use regex as _;
use roxmltree as _;
use serde as _;
use serde_json as _;
use syntect as _;
use tempfile as _;
use tokio as _;
#[cfg(feature = "async")]
use tokio_stream as _;
use toml as _;
use tree_sitter as _;
use tree_sitter_bash as _;
use tree_sitter_c as _;
use tree_sitter_c_sharp as _;
use tree_sitter_cpp as _;
use tree_sitter_css as _;
use tree_sitter_elixir as _;
use tree_sitter_go as _;
use tree_sitter_haskell as _;
use tree_sitter_html as _;
use tree_sitter_java as _;
use tree_sitter_javascript as _;
use tree_sitter_lua as _;
use tree_sitter_ocaml as _;
use tree_sitter_php as _;
use tree_sitter_python as _;
use tree_sitter_ruby as _;
use tree_sitter_rust as _;
use tree_sitter_scala as _;
use tree_sitter_sequel as _;
use tree_sitter_swift as _;
use tree_sitter_typescript as _;
use tree_sitter_zig as _;

/// The contract tests drive the `rdump` binary, which requires the `cli` feature.
#[cfg(feature = "cli")]
mod contract {
    use std::fs;
    use std::path::Path;
    use std::process::{Command, Output, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    /// Runs `rdump` in `dir` with a private config directory, failing the test (instead of
    /// hanging) if it has not exited within `limit`.
    #[expect(
        clippy::expect_used,
        clippy::panic,
        reason = "test fixture helper; a spawn failure or a hang should abort the test"
    )]
    fn rdump_within(dir: &Path, args: &[&str], limit: Duration) -> Output {
        let child = crate::isolated::rdump_std()
            .args(args)
            .current_dir(dir)
            .env("RDUMP_TEST_CONFIG_DIR", dir.join(".test-config"))
            .env_remove("RDUMP_LOG_DIAGNOSTICS")
            .env_remove("RDUMP_MAX_SEARCH_MILLIS")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn rdump");
        let pid = child.id();
        let (tx, rx) = mpsc::channel();
        let _waiter = std::thread::spawn(move || drop(tx.send(child.wait_with_output())));
        match rx.recv_timeout(limit) {
            Ok(output) => output.expect("wait for rdump"),
            Err(_) => {
                drop(Command::new("kill").args(["-9", &pid.to_string()]).status());
                panic!("rdump {args:?} did not exit within {limit:?}");
            },
        }
    }

    fn rdump(dir: &Path, args: &[&str]) -> Output {
        rdump_within(dir, args, Duration::from_secs(60))
    }

    fn stderr(output: &Output) -> String {
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    fn stdout(output: &Output) -> String {
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Audit finding: text formats cut short by the execution budget printed a subset of
    /// the matches, exited 0, and said nothing on stderr.
    #[test]
    fn execution_budget_exits_three_and_says_so_in_every_format() {
        let dir = tempfile::tempdir().expect("tempdir");
        for index in 0..400 {
            fs::write(dir.path().join(format!("f{index:03}.txt")), "hello\n").expect("write");
        }
        for format in ["paths", "cat", "markdown", "find"] {
            let output = rdump(
                dir.path(),
                &[
                    "search",
                    "--format",
                    format,
                    "--color",
                    "never",
                    "--execution-budget-ms",
                    "1",
                    "contains:hello",
                ],
            );
            let err = stderr(&output);
            assert_eq!(
                output.status.code(),
                Some(3),
                "{format}: budget exhaustion exits 3; stderr: {err}"
            );
            assert!(
                err.contains("budget"),
                "{format}: stderr names the budget: {err}"
            );
        }
    }

    /// Audit finding: an unreadable file was skipped silently with exit 0, and `--output`
    /// published the incomplete result under its final name with no warning.
    #[cfg(unix)]
    #[test]
    fn skipped_files_are_reported_on_stderr() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("ok.txt"), "hello\n").expect("write");
        let locked = dir.path().join("locked.txt");
        fs::write(&locked, "hello\n").expect("write");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");
        if fs::read(&locked).is_ok() {
            // Running as root: permissions do not stop reads, so there is nothing to skip.
            return;
        }

        for format in ["cat", "paths"] {
            let output = rdump(
                dir.path(),
                &[
                    "search",
                    "--format",
                    format,
                    "--color",
                    "never",
                    "contains:hello",
                ],
            );
            let err = stderr(&output);
            assert_eq!(
                output.status.code(),
                Some(0),
                "{format}: skip-errors exits 0"
            );
            assert!(
                err.contains("results are incomplete") && err.contains("1 error"),
                "{format}: stderr summarizes the skipped file: {err}"
            );
        }

        let out = dir.path().join("out.txt");
        let output = rdump(
            dir.path(),
            &[
                "search",
                "--color",
                "never",
                "--output",
                out.to_str().expect("utf-8 path"),
                "contains:hello",
            ],
        );
        let err = stderr(&output);
        assert_eq!(output.status.code(), Some(0), "stderr: {err}");
        assert!(
            err.contains("holds the incomplete results"),
            "the incomplete --output file is named: {err}"
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).expect("chmod back");
    }

    #[test]
    fn complete_searches_write_nothing_to_stderr() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.txt"), "hello\n").expect("write");
        for format in ["cat", "paths", "markdown"] {
            let output = rdump(
                dir.path(),
                &[
                    "search",
                    "--format",
                    format,
                    "--color",
                    "never",
                    "contains:hello",
                ],
            );
            assert_eq!(output.status.code(), Some(0));
            assert_eq!(stderr(&output), "", "{format}");
        }
    }

    /// Audit finding: a FIFO named `.rdump.toml` hung the search past its budget.
    #[cfg(unix)]
    #[test]
    fn fifo_config_does_not_hang_the_search() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.txt"), "hi\n").expect("write");
        let made = Command::new("mkfifo")
            .arg(dir.path().join(".rdump.toml"))
            .status()
            .expect("mkfifo");
        assert!(made.success());
        let output = rdump_within(
            dir.path(),
            &["search", "--format", "paths", "contains:hi"],
            Duration::from_secs(20),
        );
        assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
        assert!(stdout(&output).contains("a.txt"));
    }

    /// Audit finding: a `.rdump.toml` planted in a parent of an absolute root redefined
    /// presets (and an invalid one broke every search below it).
    #[test]
    fn parent_directory_config_is_not_read() {
        let parent = tempfile::tempdir().expect("tempdir");
        let root = parent.path().join("proj");
        fs::create_dir(&root).expect("mkdir");
        fs::write(root.join("a.rs"), "fn a() {}\n").expect("write");
        fs::write(root.join("b.txt"), "b\n").expect("write");
        fs::write(parent.path().join(".rdump.toml"), "this is = not [toml\n").expect("write");

        let root_arg = root.to_str().expect("utf-8 path");
        let searched = rdump(
            parent.path(),
            &["search", "--format", "paths", "--root", root_arg, "ext:rs"],
        );
        assert_eq!(
            searched.status.code(),
            Some(0),
            "stderr: {}",
            stderr(&searched)
        );
        assert!(stdout(&searched).contains("a.rs"));

        let preset = rdump(
            parent.path(),
            &[
                "search", "--format", "paths", "--root", root_arg, "-p", "rust",
            ],
        );
        assert_eq!(
            preset.status.code(),
            Some(2),
            "an undefined preset is invalid input; stderr: {}",
            stderr(&preset)
        );
    }

    #[test]
    fn unknown_language_override_is_invalid_input() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.rs"), "fn a() {}\n").expect("write");
        let unknown = rdump(
            dir.path(),
            &["search", "--language-override", "klingon", "func:a"],
        );
        assert_eq!(unknown.status.code(), Some(2));
        assert!(
            stderr(&unknown).contains("unknown --language-override 'klingon'"),
            "{}",
            stderr(&unknown)
        );

        let known = rdump(
            dir.path(),
            &[
                "search",
                "--format",
                "paths",
                "--language-override",
                "rust",
                "func:a",
            ],
        );
        assert_eq!(known.status.code(), Some(0), "{}", stderr(&known));
    }

    /// Audit finding: names with terminal escapes were printed raw by `--format paths` and
    /// `find` (a file could retitle or clear the terminal).
    #[cfg(unix)]
    #[test]
    fn file_names_with_control_characters_are_escaped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let name = "x\u{1b}]0;PWNED\u{7}.txt";
        if fs::write(dir.path().join(name), "hello\n").is_err() {
            return; // The filesystem refuses such names; nothing to test.
        }
        for format in ["paths", "find", "markdown"] {
            let output = rdump(
                dir.path(),
                &[
                    "search",
                    "--format",
                    format,
                    "--color",
                    "never",
                    "contains:hello",
                ],
            );
            let out = stdout(&output);
            assert!(!out.contains('\u{1b}'), "{format}: raw ESC in {out:?}");
            assert!(out.contains("\\u{1b}]0;PWNED\\u{7}"), "{format}: {out:?}");
        }
    }

    /// Audit finding: `rdump query validate` skipped the predicate checks a search runs,
    /// so it reported "Valid" for `matches:"("`, which every search rejects with exit 2.
    #[test]
    fn query_validate_rejects_what_search_rejects() {
        let dir = tempfile::tempdir().expect("tempdir");
        let validate = rdump(dir.path(), &["query", "validate", r#"matches:"(""#]);
        assert_eq!(validate.status.code(), Some(2), "{}", stderr(&validate));
        assert!(
            !stdout(&validate).contains("Valid"),
            "{}",
            stdout(&validate)
        );
        let search = rdump(dir.path(), &["search", r#"matches:"(""#]);
        assert_eq!(search.status.code(), Some(2), "{}", stderr(&search));
    }

    /// Sixth-pass audit: `rdump query explain` printed a full plan (an unknown predicate
    /// listed as `[semantic]`) and exited 0 for queries every search rejects with exit 2.
    #[test]
    fn query_explain_rejects_what_search_rejects() {
        let dir = tempfile::tempdir().expect("tempdir");
        for query in ["foo:bar", r#"matches:"(""#] {
            for extra in [&[][..], &["--json"][..]] {
                let mut args = vec!["query", "explain", query];
                args.extend_from_slice(extra);
                let explain = rdump(dir.path(), &args);
                assert_eq!(
                    explain.status.code(),
                    Some(2),
                    "{args:?}: stdout {} stderr {}",
                    stdout(&explain),
                    stderr(&explain)
                );
                assert_eq!(
                    stdout(&explain),
                    "",
                    "{args:?}: no plan for an invalid query"
                );
            }
        }
        let valid = rdump(dir.path(), &["query", "explain", "ext:rs"]);
        assert_eq!(valid.status.code(), Some(0), "{}", stderr(&valid));
    }

    /// Sixth-pass audit: `--root` naming a file failed with exit 1 and a misleading
    /// "Failed to inspect config at FILE/.rdump.toml: Not a directory" (README documents
    /// `Path is not a directory` for this invalid input).
    #[test]
    fn root_that_is_a_file_is_invalid_input() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.txt"), "hello\n").expect("write");
        for format in ["paths", "cat", "json"] {
            let output = rdump(
                dir.path(),
                &[
                    "search",
                    "--format",
                    format,
                    "--root",
                    "a.txt",
                    "contains:hello",
                ],
            );
            let err = stderr(&output);
            assert_eq!(output.status.code(), Some(2), "{format}: {err}");
            assert!(err.contains("is not a directory"), "{format}: {err}");
        }
    }

    /// Sixth-pass audit: `rdump query dialect schema.sql` blocked forever when the named
    /// file was a FIFO (searches skip FIFOs; this command opened it with `File::open`).
    #[cfg(unix)]
    #[test]
    fn query_dialect_does_not_block_on_a_fifo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let made = Command::new("mkfifo")
            .arg(dir.path().join("schema.sql"))
            .status()
            .expect("mkfifo");
        assert!(made.success());
        let output = rdump_within(
            dir.path(),
            &["query", "dialect", "schema.sql"],
            Duration::from_secs(20),
        );
        let err = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{err}");
        assert!(err.contains("not a regular file"), "{err}");

        fs::write(dir.path().join("ok.sql"), "SELECT 1;\n").expect("write");
        let ok = rdump(dir.path(), &["query", "dialect", "ok.sql"]);
        assert_eq!(ok.status.code(), Some(0), "{}", stderr(&ok));
    }

    /// Sixth-pass audit: naming an unknown language or preset is invalid input (exit 2), as it
    /// already was for `search --language-override` and `search -p`; these exited 1.
    #[test]
    fn unknown_language_and_preset_names_are_invalid_input() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lang = rdump(dir.path(), &["lang", "describe", "klingon"]);
        assert_eq!(lang.status.code(), Some(2), "{}", stderr(&lang));
        let known = rdump(dir.path(), &["lang", "describe", "rust"]);
        assert_eq!(known.status.code(), Some(0), "{}", stderr(&known));

        let no_config = rdump(dir.path(), &["preset", "remove", "nope"]);
        assert_eq!(no_config.status.code(), Some(2), "{}", stderr(&no_config));
        let added = rdump(dir.path(), &["preset", "add", "mine", "ext:rs"]);
        assert_eq!(added.status.code(), Some(0), "{}", stderr(&added));
        let missing = rdump(dir.path(), &["preset", "remove", "nope"]);
        assert_eq!(missing.status.code(), Some(2), "{}", stderr(&missing));
        let removed = rdump(dir.path(), &["preset", "remove", "mine"]);
        assert_eq!(removed.status.code(), Some(0), "{}", stderr(&removed));
    }

    /// Sixth-pass audit: an exported but empty `RDUMP_MAX_SEARCH_MILLIS` (which the search
    /// engine reads as "no budget") made every CLI search fail with exit 2.
    #[test]
    fn empty_budget_variable_means_unset() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.txt"), "hello\n").expect("write");
        for value in ["", "  "] {
            let output = crate::isolated::rdump_std()
                .args(["search", "--format", "paths", "contains:hello"])
                .current_dir(dir.path())
                .env("RDUMP_TEST_CONFIG_DIR", dir.path().join(".test-config"))
                .env("RDUMP_MAX_SEARCH_MILLIS", value)
                .output()
                .expect("run rdump");
            assert_eq!(
                output.status.code(),
                Some(0),
                "{value:?}: {}",
                stderr(&output)
            );
            assert!(stdout(&output).contains("a.txt"));
        }
        let bad = crate::isolated::rdump_std()
            .args(["search", "contains:hello"])
            .current_dir(dir.path())
            .env("RDUMP_MAX_SEARCH_MILLIS", "5s")
            .output()
            .expect("run rdump");
        assert_eq!(bad.status.code(), Some(2), "{}", stderr(&bad));
    }
}
