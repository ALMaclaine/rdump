//! Process-level tests of the `rdump` CLI output and failure contract.
//!
//! Rust-OE CLI-4 (output publication) and CLI-5 (pipelines): a closed stdout pipe is
//! an expected downstream close and exits quietly with success; other output write
//! failures exit 1 with a diagnostic naming the output; `--output` files are published
//! through a new, uniquely named `.partial` sibling so failures never clobber a previous
//! complete file and a planted `PATH.partial` symlink is never written through.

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
    use std::io::Read;
    use std::path::Path;
    use std::process::Stdio;

    /// Creates enough text files that `--format cat` output far exceeds a pipe buffer.
    fn write_large_corpus(root: &Path) -> std::io::Result<()> {
        let line = "the quick brown fox jumps over the lazy dog 0123456789\n".repeat(64);
        for index in 0..200 {
            fs::write(root.join(format!("file_{index:03}.txt")), &line)?;
        }
        Ok(())
    }

    #[test]
    fn closed_stdout_pipe_exits_quietly_with_success() {
        let dir = tempfile::tempdir().expect("create temp dir");
        write_large_corpus(dir.path()).expect("write fixture corpus");

        let mut child = crate::isolated::rdump_std()
            .args(["search", "--format", "cat", "--color", "never", "ext:txt"])
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn rdump");

        let mut stdout = child.stdout.take().expect("piped stdout");
        let mut first = [0_u8; 64];
        let read = stdout.read(&mut first).expect("read first stdout bytes");
        assert!(read > 0, "rdump produced no stdout before the pipe closed");
        // Close the read end like `| head -c 64` would.
        drop(stdout);

        let output = child.wait_with_output().expect("wait for rdump");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "expected success after downstream close, got {:?}; stderr: {stderr}",
            output.status
        );
        assert!(
            stderr.is_empty(),
            "expected no stderr after downstream close, got: {stderr}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stdout_write_failure_exits_one_with_diagnostic() {
        let dir = tempfile::tempdir().expect("create temp dir");
        write_large_corpus(dir.path()).expect("write fixture corpus");
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("open /dev/full");

        let output = crate::isolated::rdump_std()
            .args(["search", "--format", "cat", "--color", "never", "ext:txt"])
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .stdout(full)
            .stderr(Stdio::piped())
            .output()
            .expect("run rdump");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(1),
            "ENOSPC on stdout must be an operational failure; stderr: {stderr}"
        );
        assert!(
            stderr.contains("No space left on device"),
            "stderr must report the write failure, got: {stderr}"
        );
        assert!(
            stderr.contains("failed to write results to stdout"),
            "stderr must name the failed output, got: {stderr}"
        );
        assert!(
            !stderr.contains("panicked"),
            "write failure must not panic: {stderr}"
        );
    }

    #[test]
    fn output_file_is_published_without_partial_marker() {
        let dir = tempfile::tempdir().expect("create temp dir");
        fs::write(dir.path().join("a.txt"), "alpha\n").expect("write fixture");
        let destination = dir.path().join("out.txt");

        let output = crate::isolated::rdump_std()
            .args(["search", "--format", "paths", "ext:txt", "--output"])
            .arg(&destination)
            .current_dir(dir.path())
            .output()
            .expect("run rdump");
        assert!(
            output.status.success(),
            "search with --output failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let published = fs::read_to_string(&destination).expect("read published output");
        assert!(
            published.contains("a.txt"),
            "unexpected output: {published}"
        );
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .expect("list temp dir")
            .map(|entry| entry.expect("dir entry").file_name())
            .filter(|name| name.to_string_lossy().ends_with(".partial"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "successful publication must not leave a partial file: {leftovers:?}"
        );
    }

    #[test]
    fn failed_search_preserves_previous_output_file() {
        let dir = tempfile::tempdir().expect("create temp dir");
        let destination = dir.path().join("out.txt");
        fs::write(&destination, "previous complete result\n").expect("write previous output");

        let output = crate::isolated::rdump_std()
            .args(["search", "ext:rs & (", "--output"])
            .arg(&destination)
            .current_dir(dir.path())
            .output()
            .expect("run rdump");
        assert_eq!(
            output.status.code(),
            Some(2),
            "invalid query must exit 2; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let preserved = fs::read_to_string(&destination).expect("read previous output");
        assert_eq!(
            preserved, "previous complete result\n",
            "a failed run must not clobber the previous complete output"
        );
    }

    #[cfg(unix)]
    #[test]
    fn planted_partial_symlink_is_not_written_through_by_output() {
        let dir = tempfile::tempdir().expect("create temp dir");
        fs::write(dir.path().join("a.txt"), "alpha\n").expect("write fixture");
        let victim = dir.path().join("victim.keep");
        fs::write(&victim, "precious\n").expect("write victim");
        let destination = dir.path().join("out.txt");
        std::os::unix::fs::symlink(&victim, dir.path().join("out.txt.partial"))
            .expect("plant symlink");

        let output = crate::isolated::rdump_std()
            .args(["search", "--format", "paths", "ext:txt", "--output"])
            .arg(&destination)
            .current_dir(dir.path())
            .output()
            .expect("run rdump");
        assert!(
            output.status.success(),
            "search with --output failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(&victim).expect("read victim"),
            "precious\n",
            "the symlink target must not be truncated or overwritten"
        );
        let published = fs::symlink_metadata(&destination).expect("stat destination");
        assert!(
            published.file_type().is_file(),
            "destination must be a regular file, not the planted symlink"
        );
        assert!(
            fs::read_to_string(&destination)
                .expect("read published output")
                .contains("a.txt")
        );
    }

    #[cfg(unix)]
    #[test]
    fn planted_partial_symlink_is_not_written_through_by_preset_add() {
        let dir = tempfile::tempdir().expect("create temp dir");
        let config_dir = dir.path().join("cfg");
        fs::create_dir_all(config_dir.join("rdump")).expect("create config dir");
        let victim = dir.path().join("victim.keep");
        fs::write(&victim, "precious\n").expect("write victim");
        std::os::unix::fs::symlink(&victim, config_dir.join("rdump/config.toml.partial"))
            .expect("plant symlink");

        let output = crate::isolated::rdump_std()
            .args(["preset", "add", "mine", "ext:rs"])
            .env("RDUMP_TEST_CONFIG_DIR", &config_dir)
            .current_dir(dir.path())
            .output()
            .expect("run rdump");
        assert!(
            output.status.success(),
            "preset add failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(&victim).expect("read victim"),
            "precious\n",
            "the symlink target must not be truncated or overwritten"
        );
        let saved = fs::read_to_string(config_dir.join("rdump/config.toml")).expect("read config");
        assert!(
            saved.contains("mine") && saved.contains("ext:rs"),
            "preset must be saved: {saved}"
        );
    }
}
