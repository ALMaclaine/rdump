//! `rdump search --token-budget`: the output stops at the budget (keeping the first file),
//! the cut is reported on stderr, and `--fail-over-budget` turns it into exit status 3.
#![cfg(test)]

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

use predicates::prelude::PredicateBooleanExt as _;
use predicates::str::contains;

/// Five 40-byte files, `a.txt` to `e.txt` (10 estimated tokens of content each).
fn five_files() -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("tempdir");
    for name in ["a", "b", "c", "d", "e"] {
        std::fs::write(
            temp.path().join(format!("{name}.txt")),
            format!("{name}{}", "x".repeat(39)),
        )
        .expect("fixture");
    }
    temp
}

fn search(temp: &tempfile::TempDir, extra: &[&str]) -> assert_cmd::Command {
    let mut cmd = isolated::rdump();
    let _cmd = cmd
        .current_dir(temp.path())
        .args(["search", "--color", "never"])
        .args(extra)
        .arg("ext:txt");
    cmd
}

#[test]
fn a_token_budget_cuts_the_output_and_says_so_on_stderr() {
    let temp = five_files();
    let _assert = search(&temp, &["--format", "cat", "--token-budget", "25"])
        .assert()
        .success()
        .stdout(contains("axxx").and(contains("bxxx")))
        .stdout(contains("cxxx").not())
        .stderr(contains(
            "truncated by token_budget after ~20 estimated tokens",
        ));
}

#[test]
fn the_first_file_is_shown_even_when_it_alone_exceeds_the_budget() {
    let temp = five_files();
    let _assert = search(&temp, &["--format", "cat", "--token-budget", "1"])
        .assert()
        .success()
        .stdout(contains("axxx"))
        .stdout(contains("bxxx").not())
        .stderr(contains("truncated by token_budget"));
}

#[test]
fn a_budget_that_fits_everything_changes_nothing() {
    let temp = five_files();
    let unbudgeted = search(&temp, &["--format", "markdown"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let _assert = search(&temp, &["--format", "markdown", "--token-budget", "100000"])
        .assert()
        .success()
        .stdout(predicates::ord::eq(unbudgeted))
        .stderr(contains("token_budget").not());
}

#[test]
fn hunks_and_markdown_are_cut_by_their_rendered_size() {
    let temp = five_files();
    // Each rendered file is its 40 bytes plus headers, so 20 tokens hold one file.
    for format in ["hunks", "markdown"] {
        let _assert = search(&temp, &["--format", format, "--token-budget", "20"])
            .assert()
            .success()
            .stdout(contains("axxx"))
            .stdout(contains("bxxx").not())
            .stderr(contains("truncated by token_budget"));
    }
}

#[test]
fn fail_over_budget_exits_3_when_the_budget_cut_results() {
    let temp = five_files();
    let _assert = search(
        &temp,
        &[
            "--format",
            "cat",
            "--token-budget",
            "25",
            "--fail-over-budget",
        ],
    )
    .assert()
    .code(3)
    .stdout(contains("axxx"))
    .stderr(contains("truncated by token_budget"));
}

#[test]
fn fail_over_budget_exits_0_when_everything_fit() {
    let temp = five_files();
    let _assert = search(
        &temp,
        &[
            "--format",
            "cat",
            "--token-budget",
            "100000",
            "--fail-over-budget",
        ],
    )
    .assert()
    .success();
}

#[test]
fn fail_over_budget_requires_a_token_budget() {
    let temp = five_files();
    let _assert = search(&temp, &["--fail-over-budget"])
        .assert()
        .code(2)
        .stderr(contains("--token-budget"));
}

#[test]
fn paths_are_cut_by_their_rendered_lines() {
    let temp = five_files();
    // "./a.txt\n" is 8 bytes, 2 tokens: a budget of 5 holds two lines.
    let _assert = search(&temp, &["--format", "paths", "--token-budget", "5"])
        .assert()
        .success()
        .stdout("./a.txt\n./b.txt\n")
        .stderr(contains(
            "truncated by token_budget after ~4 estimated tokens",
        ));
}

#[test]
fn json_output_budgets_the_result_text_like_the_library() {
    let temp = five_files();
    let output = search(&temp, &["--format", "json", "--token-budget", "25"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).expect("JSON output");
    assert_eq!(
        json.pointer("/truncation_reason"),
        Some(&"token_budget".into())
    );
    assert_eq!(json.pointer("/estimated_tokens"), Some(&20.into()));
    assert_eq!(
        json.pointer("/token_estimator"),
        Some(&"bytes_div_4".into())
    );
    assert_eq!(
        json.pointer("/results")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(json.pointer("/results/0/tokens_estimate"), Some(&10.into()));

    let _assert = search(
        &temp,
        &[
            "--format",
            "json",
            "--token-budget",
            "25",
            "--fail-over-budget",
        ],
    )
    .assert()
    .code(3);
}

/// Three files of 400 `a`s: 100 tokens each under `bytes_div_4`, 50 under `o200k_base`.
fn three_runs_of_a() -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("tempdir");
    for name in ["a", "b", "c"] {
        std::fs::write(temp.path().join(format!("{name}.txt")), "a".repeat(400)).expect("fixture");
    }
    temp
}

#[cfg(not(feature = "tokenizer"))]
#[test]
fn o200k_without_the_tokenizer_feature_exits_2_before_searching() {
    let temp = three_runs_of_a();
    let _assert = search(&temp, &["--token-estimator", "o200k"])
        .assert()
        .code(2)
        .stdout("")
        .stderr(contains("token estimator o200k_base is not available"));
}

#[cfg(feature = "tokenizer")]
#[test]
fn the_cli_token_budget_is_measured_with_the_selected_estimator() {
    let temp = three_runs_of_a();
    // 160 tokens hold one 100-token file under bytes, all three 50-token files under o200k.
    let _bytes = search(&temp, &["--format", "cat", "--token-budget", "160"])
        .assert()
        .success()
        .stderr(contains(
            "truncated by token_budget after ~100 estimated tokens",
        ));
    let exact = search(
        &temp,
        &[
            "--format",
            "cat",
            "--token-budget",
            "160",
            "--token-estimator",
            "o200k",
        ],
    )
    .assert()
    .success()
    .stderr(contains("truncated").not());
    let stdout = String::from_utf8_lossy(&exact.get_output().stdout).into_owned();
    assert_eq!(stdout.matches(&"a".repeat(400)).count(), 3, "{stdout}");
}

#[cfg(feature = "tokenizer")]
#[test]
fn every_format_reports_counts_from_the_selected_estimator() {
    let temp = three_runs_of_a();
    let o200k = ["--token-estimator", "o200k"];
    let _summary = search(&temp, &[&["--format", "summary"][..], &o200k].concat())
        .assert()
        .success()
        .stdout(contains("tokens_estimate=50"));
    let _xml = search(&temp, &[&["--format", "xml"][..], &o200k].concat())
        .assert()
        .success()
        .stdout(contains(" tokens=\"50\">"));
    let _pack = search(&temp, &[&["--format", "pack"][..], &o200k].concat())
        .assert()
        .success()
        .stdout(contains("<estimated_tokens estimator=\"o200k_base\">"));
    let json = search(&temp, &[&["--format", "json"][..], &o200k].concat())
        .assert()
        .success();
    let json: serde_json::Value = serde_json::from_slice(&json.get_output().stdout).expect("json");
    assert_eq!(
        json.pointer("/token_estimator")
            .and_then(serde_json::Value::as_str),
        Some("o200k_base")
    );
    assert_eq!(json.pointer("/results/0/tokens_estimate"), Some(&50.into()));
}
