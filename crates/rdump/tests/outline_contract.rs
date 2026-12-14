//! Definition outlines (`--format outline`, `output: outline`): signatures never include a
//! body, every language's support level holds, default and `outline_all` scopes, limits,
//! and the token budget.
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
use rdump::contracts::{LimitValue, Limits, OutputMode, SearchItem, SearchRequest};
use rdump::request::execute_search_request;
use std::path::Path;

/// Text that appears only inside definition bodies; an outline must never print it.
const SENTINEL: &str = "SENTINEL_BODY";

/// A file name, its content, and an entry its outline must list.
type LanguageCase = (&'static str, &'static str, &'static str);

/// One file per language with outline signatures: every definition's body holds
/// [`SENTINEL`]. The second element is a signature the outline must list.
const SIGNATURE_LANGUAGES: &[LanguageCase] = &[
    (
        "a.rs",
        "pub fn alpha(x: u32,\n             y: u32) -> u32 {\n    SENTINEL_BODY;\n    x\n}\npub struct Beta { f: u32 }\n",
        "pub fn alpha(x: u32, y: u32) -> u32",
    ),
    (
        "a.py",
        "class Beta:\n    def alpha(self, x):\n        SENTINEL_BODY = 1\n        return x\n",
        "def alpha(self, x):",
    ),
    (
        "a.js",
        "function alpha(x) { SENTINEL_BODY(); return x; }\nclass Beta { method() { SENTINEL_BODY(); } }\n",
        "function alpha(x)",
    ),
    (
        "a.ts",
        "function alpha(x: number) { SENTINEL_BODY(); return x; }\nclass Beta { method() { SENTINEL_BODY(); } }\n",
        "function alpha(x: number)",
    ),
    (
        "a.tsx",
        "function Alpha(props) { SENTINEL_BODY(); return <div/>; }\n",
        "function Alpha(props)",
    ),
    (
        "a.jsx",
        "function Alpha(props) { SENTINEL_BODY(); return <div/>; }\n",
        "function Alpha(props)",
    ),
    (
        "a.go",
        "package main\nfunc alpha(x int) int { SENTINEL_BODY(); return x }\ntype Beta struct { SENTINEL_BODY int }\n",
        "type Beta struct",
    ),
    (
        "A.java",
        "class Beta { int alpha(int x) { SENTINEL_BODY(); return x; } }\n",
        "int alpha(int x)",
    ),
    (
        "a.c",
        "int alpha(int x) { SENTINEL_BODY(); return x; }\nstruct Beta { int SENTINEL_BODY; };\n",
        "int alpha(int x)",
    ),
    (
        "a.cpp",
        "int alpha(int x) { SENTINEL_BODY(); return x; }\nclass Beta { public: int SENTINEL_BODY; };\n",
        "int alpha(int x)",
    ),
    (
        "a.cs",
        "class Beta { int Alpha(int x) { SENTINEL_BODY(); return x; } }\n",
        "int Alpha(int x)",
    ),
    (
        "a.php",
        "<?php\nfunction alpha($x) { SENTINEL_BODY(); return $x; }\nclass Beta { function m() { SENTINEL_BODY(); } }\n",
        "function alpha($x)",
    ),
    (
        "a.rb",
        "class Beta\n  def alpha(x)\n    SENTINEL_BODY()\n  end\nend\n",
        "def alpha(x)",
    ),
    ("a.sh", "alpha() {\n  SENTINEL_BODY\n}\n", "alpha()"),
    (
        "a.lua",
        "function alpha(x)\n  SENTINEL_BODY()\nend\n",
        "function alpha(x)",
    ),
    (
        "a.ml",
        "let alpha x = sentinel_body x\ntype beta = { sentinel_field : int }\n",
        "type beta =",
    ),
    (
        "a.scala",
        "object Beta { def alpha(x: Int): Int = { SENTINEL_BODY(); x } }\n",
        "def alpha(x: Int): Int =",
    ),
    (
        "a.swift",
        "func alpha(x: Int) -> Int { SENTINEL_BODY(); return x }\nclass Beta { func m() { SENTINEL_BODY() } }\n",
        "func alpha(x: Int) -> Int",
    ),
    (
        "a.ex",
        "defmodule Beta do\n  def alpha(x) when x > 0 do\n    SENTINEL_BODY()\n  end\n  defp gamma(y), do: SENTINEL_BODY(y)\nend\n",
        "def alpha(x) when x > 0",
    ),
    (
        "b.ex",
        "defmodule Delta do\n  defp gamma(y), do: SENTINEL_BODY(y)\n  def zero, do: SENTINEL_BODY\nend\n",
        "defp gamma(y)",
    ),
    (
        "a.hs",
        "module Beta where\n\nalpha :: Int -> Int\nalpha x = sentinel_body x\n\ndata Shape = Circle { sentinel_radius :: Double }\n\nclass Gamma a where\n  delta x = sentinel_body x\n",
        "alpha x",
    ),
    (
        "b.hs",
        "data Shape = Circle { sentinel_radius :: Double }\n",
        "data Shape =",
    ),
    (
        "a.zig",
        "fn alpha(x: u32) u32 {\n    SENTINEL_BODY();\n    return x;\n}\nconst Beta = struct { sentinel_field: u32 };\n",
        "fn alpha(x: u32) u32",
    ),
    (
        "b.zig",
        "const Beta = struct { sentinel_field: u32 };\n",
        "const Beta = struct",
    ),
];

/// Languages whose outline lists only an opening line or name (`partial`), with the
/// entry the outline must list.
const PARTIAL_LANGUAGES: &[LanguageCase] = &[
    ("a.css", ".beta { color: SENTINEL_BODY; }\n", ".beta"),
    (
        "a.html",
        "<div id=\"beta\"><p>SENTINEL_BODY</p></div>\n",
        "<div id=\"beta\">",
    ),
    (
        "a.sql",
        "CREATE TABLE beta (sentinel_body INT);\n",
        "CREATE TABLE beta",
    ),
];

/// Files with no language profile: no outline at all.
const UNSUPPORTED_LANGUAGES: &[(&str, &str)] = &[
    ("a.txt", "alpha SENTINEL_BODY\n"),
    ("b.unknownext", "fn alpha() { SENTINEL_BODY }\n"),
];

fn write_files(files: &[(&str, &str)]) -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("tempdir");
    for (name, content) in files {
        std::fs::write(temp.path().join(name), content).expect("fixture");
    }
    temp
}

fn outline(root: &Path, query: &str, extra: &[&str]) -> assert_cmd::Command {
    let mut cmd = isolated::rdump();
    let _cmd = cmd
        .current_dir(root)
        .args(["search", "--color", "never", "--format", "outline"])
        .args(extra)
        .arg(query);
    cmd
}

fn stdout_of(cmd: &mut assert_cmd::Command) -> String {
    let output = cmd.output().expect("rdump runs");
    assert!(
        output.status.success(),
        "rdump failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8 stdout")
}

#[test]
fn no_signature_contains_its_body_in_any_supported_language() {
    let mut files: Vec<(&str, &str)> = SIGNATURE_LANGUAGES
        .iter()
        .map(|(name, content, _)| (*name, *content))
        .collect();
    files.extend(
        PARTIAL_LANGUAGES
            .iter()
            .map(|(name, content, _)| (*name, *content)),
    );
    let temp = write_files(&files);
    let stdout = stdout_of(&mut outline(temp.path(), "name:*", &[]));

    assert!(
        !stdout.contains(SENTINEL) && !stdout.contains("sentinel_"),
        "an outline printed body text:\n{stdout}"
    );
    for (name, _, signature) in SIGNATURE_LANGUAGES.iter().chain(PARTIAL_LANGUAGES) {
        let section = stdout
            .split("File: ")
            .find(|section| section.starts_with(&format!("./{name}\n")))
            .unwrap_or_else(|| panic!("{name} is missing from the outline:\n{stdout}"));
        assert!(
            section
                .lines()
                .any(|line| line.ends_with(&format!("  {signature}"))),
            "{name} should list `{signature}`:\n{section}"
        );
    }
}

#[test]
fn files_without_a_language_profile_have_no_outline() {
    let temp = write_files(UNSUPPORTED_LANGUAGES);
    let stdout = stdout_of(&mut outline(temp.path(), "name:*", &[]));
    assert!(
        !stdout.contains("SENTINEL") && !stdout.contains("sentinel"),
        "{stdout}"
    );
    assert_eq!(
        stdout
            .matches("[no outline: language not supported]")
            .count(),
        UNSUPPORTED_LANGUAGES.len(),
        "{stdout}"
    );
}

#[test]
fn the_default_lists_definitions_containing_a_match_and_outline_all_lists_every_one() {
    let temp = write_files(&[(
        "lib.rs",
        "pub struct Point { x: i32 }\n\nimpl Point {\n    pub fn alpha(&self) -> i32 {\n        self.x\n    }\n}\n\nfn beta() {}\n",
    )]);

    let matched = stdout_of(&mut outline(temp.path(), "func:alpha", &[]));
    assert_eq!(
        matched,
        "File: ./lib.rs\n---\nL3-7  impl  impl Point\nL4-6  func  pub fn alpha(&self) -> i32\n\n--\noutput is partial: definition signatures only\n"
    );

    let all = stdout_of(&mut outline(temp.path(), "func:alpha", &["--outline-all"]));
    assert_eq!(
        all,
        "File: ./lib.rs\n---\nL1-1  struct  pub struct Point\nL3-7  impl  impl Point\nL4-6  func  pub fn alpha(&self) -> i32\nL9-9  func  fn beta()\n\n--\noutput is partial: definition signatures only\n"
    );

    // A whole-file match (no semantic predicate) lists every definition too.
    let whole_file = stdout_of(&mut outline(temp.path(), "ext:rs", &[]));
    assert_eq!(whole_file, all);
}

#[test]
fn a_token_budget_cuts_the_outline_by_its_rendered_size() {
    let temp = write_files(&[
        ("a.rs", "fn first_function_with_a_long_name() {}\n"),
        ("b.rs", "fn second_function_with_a_long_name() {}\n"),
    ]);
    let _assert = outline(temp.path(), "ext:rs", &["--token-budget", "5"])
        .assert()
        .success()
        .stdout(contains("first_function").and(contains("second_function").not()))
        .stderr(contains("truncated by token_budget"));
}

fn outline_request(root: &Path, query: &str, outline_all: bool, limits: Limits) -> SearchRequest {
    SearchRequest {
        query: query.to_string(),
        root: Some(root.display().to_string()),
        output: Some(OutputMode::Outline),
        outline_all,
        limits: Some(limits),
        ..Default::default()
    }
}

#[test]
fn outline_items_carry_definitions_and_the_signature_token_estimate() {
    let temp = write_files(&[(
        "lib.rs",
        "pub fn alpha(x: u32) -> u32 {\n    x\n}\nfn beta() {}\n",
    )]);
    let response = execute_search_request(&outline_request(
        temp.path(),
        "func:beta",
        false,
        Limits::default(),
    ))
    .expect("search");
    let [
        SearchItem::Outline {
            definitions,
            tokens_estimate,
            item_truncated,
            ..
        },
    ] = response.results.as_slice()
    else {
        panic!("one outline item: {:?}", response.results);
    };
    assert_eq!(definitions.len(), 1, "{definitions:?}");
    let beta = definitions.first().expect("beta");
    assert_eq!(
        (
            beta.kind.as_str(),
            beta.name.as_str(),
            beta.start_line,
            beta.end_line
        ),
        ("func", "beta", 4, 4)
    );
    assert_eq!(beta.signature, "fn beta()");
    // "fn beta()" is 9 bytes: 3 estimated tokens.
    assert_eq!(*tokens_estimate, Some(3));
    assert_eq!(response.estimated_tokens, 3);
    assert!(!item_truncated);
}

#[test]
fn max_matches_per_file_caps_the_definitions_and_marks_the_item_truncated() {
    let temp = write_files(&[("lib.rs", "fn a() {}\nfn b() {}\nfn c() {}\n")]);
    let response = execute_search_request(&outline_request(
        temp.path(),
        "ext:rs",
        true,
        Limits {
            max_matches_per_file: LimitValue::Value(2),
            ..Default::default()
        },
    ))
    .expect("search");
    let [
        SearchItem::Outline {
            definitions,
            item_truncated,
            ..
        },
    ] = response.results.as_slice()
    else {
        panic!("one outline item: {:?}", response.results);
    };
    let names: Vec<&str> = definitions.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert!(item_truncated);
}

#[test]
fn lang_describe_reports_outline_support() {
    let _rust = isolated::rdump()
        .args(["lang", "describe", "rust"])
        .assert()
        .success()
        .stdout(contains("Outline: signatures"));
    for language in ["zig", "elixir", "haskell"] {
        let _assert = isolated::rdump()
            .args(["lang", "describe", language])
            .assert()
            .success()
            .stdout(contains("Outline: signatures"));
    }
    let _css = isolated::rdump()
        .args(["lang", "describe", "css"])
        .assert()
        .success()
        .stdout(contains("Outline: partial"));
}

#[test]
fn ocaml_type_and_module_predicates_match_definition_names() {
    let temp = write_files(&[(
        "shapes.ml",
        "type color = Red | Green\n\nmodule Stack = struct\n  let empty = []\nend\n",
    )]);
    for query in ["type:color", "module:Stack"] {
        let _assert = isolated::rdump()
            .current_dir(temp.path())
            .args(["search", "--format", "paths", query])
            .assert()
            .success()
            .stdout(contains("shapes.ml"));
    }
}

/// Every output mode a request accepts, listed through an exhaustive match so a mode
/// added later fails to compile here until it is listed.
fn every_output_mode() -> Vec<OutputMode> {
    let all = [
        OutputMode::Paths,
        OutputMode::Matches,
        OutputMode::Snippets,
        OutputMode::Full,
        OutputMode::Summary,
        OutputMode::Outline,
    ];
    for mode in all {
        match mode {
            OutputMode::Paths
            | OutputMode::Matches
            | OutputMode::Snippets
            | OutputMode::Full
            | OutputMode::Summary
            | OutputMode::Outline => {},
        }
    }
    all.to_vec()
}

#[test]
fn capability_metadata_lists_every_output_mode_including_outline() {
    let supported = rdump::request::capability_metadata().supported_outputs;
    for mode in every_output_mode() {
        assert!(
            supported.contains(&mode),
            "{mode:?} missing from {supported:?}"
        );
    }
}
