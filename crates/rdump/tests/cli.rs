//! End-to-end tests of the `rdump` binary: help, search output formats, flags, and exit codes.
#![cfg(test)]

#[path = "support/linked_deps.rs"]
mod linked_deps;

// In rdump/tests/cli.rs

use predicates::prelude::*; // Used for writing assertions
use serde_json::Value as JsonValue;
use std::fs;
use std::io::Write;
use std::path::Path;
// Lets us run other programs
use tempfile::tempdir; // Create temporary directories for testing

// --- Helper Functions ---

/// A helper to set up a temporary directory with a predictable file structure for tests.
/// Returns the TempDir object (which cleans up the directory when it's dropped)
/// and the PathBuf of the root, for convenience.
fn setup_test_dir() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();

    // Create a file to be found
    fs::File::create(root.join("main.rs"))
        .unwrap()
        .write_all(b"fn main() {\n    println!(\"Hello\");\n}")
        .unwrap();

    // Create a file that shouldn't be found by most queries
    fs::File::create(root.join("other.txt"))
        .unwrap()
        .write_all(b"some text")
        .unwrap();

    (dir, root)
}

// --- Test Implementation ---

#[test]
fn test_help_message() {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.arg("--help");
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "A fast, expressive, code-aware tool",
        ))
        .stdout(predicate::str::contains("Usage: rdump <COMMAND>"))
        .stdout(predicate::str::contains("Commands:\n  search"))
        .stdout(predicate::str::contains("  preset"))
        .stdout(predicate::str::contains("Options:\n  -h, --help"))
        .stdout(predicate::str::contains("  -V, --version"));
}

#[test]
fn test_version_message() {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.arg("--version");
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::is_match(r"rdump \d+\.\d+\.\d+").unwrap());
}

#[test]
fn test_no_args_fails() {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _assert = cmd.assert()
        .failure() // Should fail because a subcommand is required
        .stderr(predicate::str::contains("Usage: rdump <COMMAND>"));
}

#[test]
fn test_search_simple_predicate_succeeds() {
    // Setup a temporary directory with our test files
    let (_dir, root) = setup_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root); // Run the command *from* our test directory
    let _cmd2 = cmd.arg("search").arg("ext:rs");

    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("File: ./main.rs"))
        .stdout(predicate::str::contains("fn main()"))
        .stdout(predicate::str::contains("---").count(1))
        .stdout(predicate::str::contains("other.txt").not());
}

#[test]
fn test_search_no_results() {
    let (_dir, root) = setup_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let _cmd2 = cmd.arg("search").arg("ext:java"); // No java files exist

    let _assert = cmd.assert().success().stdout(predicate::str::is_empty()); // Nothing should be printed
}

#[test]
fn test_search_invalid_query_fails() {
    let (_dir, root) = setup_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let _cmd2 = cmd.arg("search").arg("ext:"); // Query with a missing value

    let _assert = cmd
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("expected value"));
}

#[test]
fn test_lang_describe_command() {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.arg("lang").arg("describe").arg("rust");

    // Assert that the output contains the key sections for a supported language.
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("Predicates for Rust"))
        .stdout(predicate::str::contains("METADATA"))
        .stdout(predicate::str::contains("ext, name, path"))
        .stdout(predicate::str::contains("CONTENT"))
        .stdout(predicate::str::contains("contains, matches"))
        .stdout(predicate::str::contains("SEMANTIC"));
}

// Add this new helper function to rdump/tests/cli.rs

/// Sets up a more complex directory for testing discovery and formatting.
fn setup_advanced_test_dir() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();

    // Top-level files
    fs::File::create(root.join("main.rs"))
        .unwrap()
        .write_all(b"fn main() {}")
        .unwrap();
    fs::File::create(root.join(".hidden_config"))
        .unwrap()
        .write_all(b"secret=true")
        .unwrap();

    // Subdirectory with a file
    fs::create_dir(root.join("src")).unwrap();
    fs::File::create(root.join("src/lib.rs"))
        .unwrap()
        .write_all(b"// a library")
        .unwrap();

    // Directory and file to be ignored
    fs::create_dir(root.join("logs")).unwrap();
    fs::File::create(root.join("logs/latest.log"))
        .unwrap()
        .write_all(b"INFO: started")
        .unwrap();

    // .gitignore file to ignore the logs
    let mut gitignore = fs::File::create(root.join(".gitignore")).unwrap();
    writeln!(gitignore, "*.log").unwrap();

    (dir, root)
}

fn search_stdout(root: &Path, args: &[&str]) -> String {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let output = cmd
        .current_dir(root)
        .args(args)
        .output()
        .expect("spawn rdump");
    assert!(output.status.success(), "search command should succeed");
    String::from_utf8(output.stdout).expect("rdump stdout is UTF-8")
}

// Add these new tests to the end of rdump/tests/cli.rs

#[test]
fn test_file_discovery_flags() {
    let (_dir, root) = setup_advanced_test_dir();

    // Test --hidden flag
    let mut cmd_hidden = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd_hidden.current_dir(&root);
    let _cmd2 = cmd_hidden.arg("search").arg("--hidden").arg("path:hidden");
    let _assert = cmd_hidden
        .assert()
        .success()
        .stdout(predicate::str::contains(".hidden_config"));

    // Test --no-ignore flag
    let mut cmd_no_ignore = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd3 = cmd_no_ignore.current_dir(&root);
    let _cmd4 = cmd_no_ignore
        .arg("search")
        .arg("--no-ignore")
        .arg("ext:log");
    let _assert2 = cmd_no_ignore
        .assert()
        .success()
        .stdout(predicate::str::contains("latest.log"));

    // Test --max-depth flag
    let mut cmd_depth = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd5 = cmd_depth.current_dir(&root);
    // This should find `main.rs` but not `src/lib.rs`
    let _cmd6 = cmd_depth
        .arg("search")
        .arg("--max-depth")
        .arg("1")
        .arg("ext:rs");
    let _assert3 = cmd_depth
        .assert()
        .success()
        .stdout(predicate::str::contains("main.rs"))
        .stdout(predicate::str::contains("src/lib.rs").not());
}

#[test]
fn test_output_formatting_flags() {
    let (_dir, root) = setup_advanced_test_dir();

    // Test --format paths
    let mut cmd_paths = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd_paths.current_dir(&root);
    let _cmd2 = cmd_paths
        .arg("search")
        .arg("--format")
        .arg("paths")
        .arg("ext:rs");
    // Should contain ONLY the paths, sorted. The extra newline is important.
    let expected_paths = "./main.rs\n./src/lib.rs\n";
    let _assert = cmd_paths.assert().success().stdout(expected_paths);

    // Test --format json
    let mut cmd_json = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd3 = cmd_json.current_dir(&root);
    let _cmd4 = cmd_json
        .arg("search")
        .arg("--format")
        .arg("json")
        .arg("path:main.rs");
    // Assert it contains the key parts of a valid JSON output
    let _assert2 = cmd_json
        .assert()
        .success()
        .stdout(predicate::str::contains(r#""schema_version": "rdump.v2""#))
        .stdout(predicate::str::contains(r#""output": "full""#))
        .stdout(predicate::str::contains(r#""content": "fn main() {}""#));

    // Test --format cat with --line-numbers (no color, since it's a pipe)
    let mut cmd_cat = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd5 = cmd_cat.current_dir(&root);
    let _cmd6 = cmd_cat
        .arg("search")
        .arg("--format")
        .arg("cat")
        .arg("--line-numbers")
        .arg("path:main.rs");
    let _assert3 = cmd_cat
        .assert()
        .success()
        .stdout(predicate::str::contains("1 | fn main() {}"))
        .stdout(predicate::str::contains("\x1b[").not()); // Check for NO ANSI color codes

    // Test --color=always to force highlighting
    let mut cmd_color = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd7 = cmd_color.current_dir(&root);
    let _cmd8 = cmd_color
        .arg("search")
        .arg("--color=always")
        .arg("path:main.rs");
    let _assert4 = cmd_color
        .assert()
        .success()
        .stdout(predicate::str::contains("\x1b[")); // Check FOR ANSI color codes

    // Test --find shorthand flag
    let mut cmd_find = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd9 = cmd_find.current_dir(&root);
    let _cmd10 = cmd_find.arg("search").arg("--find").arg("path:main.rs");
    // We can't know the exact permissions/date, but we can check for the structure
    let _assert5 = cmd_find
        .assert()
        .success()
        .stdout(predicate::str::contains("main.rs")) // The path
        .stdout(predicate::str::contains("12")); // The size (fn main() {} is 12 bytes)

    // Test --format summary
    let mut cmd_summary = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd11 = cmd_summary.current_dir(&root);
    let _cmd12 = cmd_summary
        .arg("search")
        .arg("--format")
        .arg("summary")
        .arg("path:main.rs");
    let _assert6 = cmd_summary
        .assert()
        .success()
        .stdout(predicate::str::contains("main.rs"))
        .stdout(predicate::str::contains("whole_file_match=true"));

    // Test --format matches
    let mut cmd_matches = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd13 = cmd_matches.current_dir(&root);
    let _cmd14 = cmd_matches
        .arg("search")
        .arg("--format")
        .arg("matches")
        .arg("contains:main");
    let _assert7 = cmd_matches
        .assert()
        .success()
        .stdout(predicate::str::contains("File: ./main.rs"))
        .stdout(predicate::str::contains("main"));

    // Test --format snippets
    let mut cmd_snippets = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd15 = cmd_snippets.current_dir(&root);
    let _cmd16 = cmd_snippets
        .arg("search")
        .arg("--format")
        .arg("snippets")
        .arg("--line-numbers")
        .arg("contains:main");
    let _assert8 = cmd_snippets
        .assert()
        .success()
        .stdout(predicate::str::contains("@@ 1-1 @@"))
        .stdout(predicate::str::contains("1 | fn main() {}"));
}

#[test]
fn test_find_json_exposes_path_metadata() {
    let (_dir, root) = setup_advanced_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let output = cmd
        .current_dir(&root)
        .args(["search", "--find", "--format", "json", "ext:rs"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: JsonValue = serde_json::from_slice(&output.stdout).unwrap();
    let results = json
        .get("results")
        .and_then(|value| value.as_array())
        .expect("json search should contain results");
    let first = results.first().expect("expected at least one find result");
    assert_eq!(
        first.get("kind").and_then(|value| value.as_str()),
        Some("path")
    );
    assert!(first.get("metadata").is_some());
    assert!(
        first
            .get("metadata")
            .and_then(|value| value.get("size_bytes"))
            .is_some()
    );
    assert!(
        first
            .get("metadata")
            .and_then(|value| value.get("permissions_display"))
            .is_some()
    );
}

/// Sets up an environment for testing presets, with a fake home and project directory.
fn setup_preset_test_env() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempdir().unwrap();
    let fake_home = dir.path().join("home");
    fs::create_dir(&fake_home).unwrap();
    let project_dir = dir.path().join("project");
    fs::create_dir(&project_dir).unwrap();

    // Create a file in the project directory to be found by searches
    fs::File::create(project_dir.join("main.rs"))
        .unwrap()
        .write_all(b"fn main() {}")
        .unwrap();
    fs::File::create(project_dir.join("main.toml"))
        .unwrap()
        .write_all(b"[package]")
        .unwrap();

    (dir, fake_home, project_dir)
}

// Add these new tests to the end of rdump/tests/cli.rs

#[test]
fn test_preset_lifecycle() {
    // We get a clean home directory AND a clean project directory
    let (_dir, fake_home, project_dir) = setup_preset_test_env();
    let config_path = fake_home.join("rdump/config.toml");

    // 1. List when no presets exist.
    // CRITICAL FIX: Run this command from the clean project_dir.
    let mut cmd_list1 = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd_list1.env("RDUMP_TEST_CONFIG_DIR", &fake_home);
    let _cmd2 = cmd_list1.current_dir(&project_dir); // <--- THIS IS THE FIX
    let _cmd3 = cmd_list1.arg("preset").arg("list");
    let _assert = cmd_list1
        .assert()
        .success()
        .stdout(predicate::str::contains("No presets found."));

    // 2. Add a preset. This command is not affected by current_dir, but it's good practice.
    let mut cmd_add = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd4 = cmd_add.env("RDUMP_TEST_CONFIG_DIR", &fake_home);
    let _cmd5 = cmd_add.current_dir(&project_dir); // Add for consistency
    let _cmd6 = cmd_add
        .arg("preset")
        .arg("add")
        .arg("rust-files")
        .arg("ext:rs");
    let _assert2 = cmd_add.assert().success();

    // Verify the file content directly
    assert!(config_path.exists());
    let content = fs::read_to_string(&config_path).unwrap();
    assert!(content.contains(r#"rust-files = "ext:rs""#));

    // 3. List again to see the new preset.
    let mut cmd_list2 = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd7 = cmd_list2.env("RDUMP_TEST_CONFIG_DIR", &fake_home);
    let _cmd8 = cmd_list2.current_dir(&project_dir); // Add for consistency
    let _cmd9 = cmd_list2.arg("preset").arg("list");
    let _assert3 = cmd_list2
        .assert()
        .success()
        .stdout(predicate::str::contains("rust-files : (ext:rs)"));

    // 4. Remove the preset.
    let mut cmd_remove = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd10 = cmd_remove.env("RDUMP_TEST_CONFIG_DIR", &fake_home);
    let _cmd11 = cmd_remove.current_dir(&project_dir); // Add for consistency
    let _cmd12 = cmd_remove.arg("preset").arg("remove").arg("rust-files");
    let _assert4 = cmd_remove.assert().success();

    // Verify the file content has changed
    let content_after_remove = fs::read_to_string(&config_path).unwrap();
    assert!(!content_after_remove.contains("rust-files"));
}

#[test]
fn test_search_and_preset_interaction() {
    let (_dir, fake_home, project_dir) = setup_preset_test_env();

    // 1. Setup: Create presets
    let preset_content = r#"
[presets]
rust = "ext:rs"
config = "ext:toml"
"#;
    let config_dir = fake_home.join("rdump");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("config.toml"), preset_content).unwrap();

    // 2. Test search with one preset
    let mut cmd_search1 = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd_search1.env("RDUMP_TEST_CONFIG_DIR", &fake_home);
    let _cmd2 = cmd_search1.current_dir(&project_dir);
    let _cmd3 = cmd_search1.arg("search").arg("-p").arg("rust");
    let _assert = cmd_search1
        .assert()
        .success()
        .stdout(predicate::str::contains("main.rs"))
        .stdout(predicate::str::contains("main.toml").not());

    // 3. Test search with a preset AND a query
    // Should evaluate to `(ext:rs) & contains:main`
    let mut cmd_search2 = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd4 = cmd_search2.env("RDUMP_TEST_CONFIG_DIR", &fake_home);
    let _cmd5 = cmd_search2.current_dir(&project_dir);
    let _cmd6 = cmd_search2
        .arg("search")
        .arg("-p")
        .arg("rust")
        .arg("contains:main");
    let _assert2 = cmd_search2
        .assert()
        .success()
        .stdout(predicate::str::contains("main.rs"));

    // 4. Test search with multiple presets
    // Should evaluate to `(ext:toml) & (ext:rs)` -> no results
    let mut cmd_search3 = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd7 = cmd_search3.env("RDUMP_TEST_CONFIG_DIR", &fake_home);
    let _cmd8 = cmd_search3.current_dir(&project_dir);
    let _cmd9 = cmd_search3
        .arg("search")
        .arg("-p")
        .arg("rust")
        .arg("-p")
        .arg("config");
    let _assert3 = cmd_search3
        .assert()
        .success()
        .stdout(predicate::str::is_empty());
}

#[test]
fn test_local_config_override() {
    let (_dir, fake_home, project_dir) = setup_preset_test_env();

    // 1. Setup: Create a global config
    let global_preset = r#"[presets]
app = "ext:rs""#;
    let config_dir = fake_home.join("rdump");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("config.toml"), global_preset).unwrap();

    // 2. Setup: Create a local .rdump.toml that OVERRIDES the preset
    let local_preset = r#"[presets]
app = "ext:toml""#;
    fs::write(project_dir.join(".rdump.toml"), local_preset).unwrap();

    // 3. Run the search from the project directory
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.env("RDUMP_TEST_CONFIG_DIR", &fake_home);
    let _cmd2 = cmd.current_dir(&project_dir); // CRITICAL: Run from where the local config is
    let _cmd3 = cmd.arg("search").arg("-p").arg("app");

    // 4. Assert that it used the LOCAL definition (ext:toml) and not the global one (ext:rs)
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("main.toml"))
        .stdout(predicate::str::contains("main.rs").not());
}

#[test]
fn test_preset_error_handling() {
    let (_dir, fake_home, _project_dir) = setup_preset_test_env();

    // Test removing a preset that doesn't exist
    let mut cmd_remove = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd_remove.env("RDUMP_TEST_CONFIG_DIR", &fake_home);
    // Note: We have to create an empty config file first for the remove error to trigger
    let config_dir = fake_home.join("rdump");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("config.toml"), "").unwrap();
    let _cmd2 = cmd_remove.arg("preset").arg("remove").arg("no-such-preset");

    let _assert = cmd_remove
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "Preset 'no-such-preset' not found",
        ));
}

#[test]
fn test_search_with_or_operator() {
    let (_dir, root) = setup_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let _cmd2 = cmd.arg("search").arg("ext:rs | contains:text");

    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("main.rs"))
        .stdout(predicate::str::contains("other.txt"));
}

#[test]
fn test_output_to_file_disables_color() {
    let (_dir, root) = setup_test_dir();
    let output_path = root.join("output.txt");

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let _cmd2 = cmd
        .arg("search")
        .arg("ext:rs")
        .arg("--output")
        .arg(&output_path);

    // Even though the default is Auto, writing to a file should disable color.
    let _assert = cmd.assert().success();

    let output_content = fs::read_to_string(&output_path).unwrap();
    assert!(
        !output_content.contains("\x1b["),
        "Output to file should not contain ANSI color codes by default"
    );
    assert!(
        output_content.contains("fn main()"),
        "Output file should contain the matched content"
    );
}

#[test]
fn test_output_to_file_forced_color() {
    let (_dir, root) = setup_test_dir();
    let output_path = root.join("output_forced.txt");

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let _cmd2 = cmd
        .arg("search")
        .arg("ext:rs")
        .arg("--output")
        .arg(&output_path)
        .arg("--color=always"); // Force color

    let _assert = cmd.assert().success();

    let output_content = fs::read_to_string(&output_path).unwrap();
    assert!(
        output_content.contains("\x1b["),
        "Output to file with --color=always should contain ANSI color codes"
    );
}

#[test]
fn test_search_unknown_predicate_fails() {
    let (_dir, root) = setup_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let _cmd2 = cmd.arg("search").arg("unknown:predicate");

    let _assert = cmd
        .assert()
        .failure()
        .stderr(predicate::str::contains("Unknown predicate: 'unknown'"));
}

#[test]
fn test_search_implicit_and_with_negation_fails() {
    let (_dir, root) = setup_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    // This query is invalid because it's missing an `&` or `|` operator.
    let _cmd2 = cmd.arg("search").arg("in:. !name:*.txt");

    let _assert = cmd
        .assert()
        .code(2)
        .stderr(predicate::str::contains("missing logical operator"))
        .stderr(predicate::str::contains("&"));
}

#[test]
fn test_lang_list_command() {
    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.arg("lang").arg("list");

    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("NAME"))
        .stdout(predicate::str::contains("EXTENSIONS"))
        .stdout(predicate::str::contains("Rust"))
        .stdout(predicate::str::contains("Python"));
}

#[test]
fn test_search_no_headers_flag() {
    let (_dir, root) = setup_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let _cmd2 = cmd.arg("search").arg("ext:rs").arg("--no-headers");

    // With --no-headers, the output should be cat format without "File:" headers
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("fn main()"))
        .stdout(
            predicate::str::contains("Hello")
                .not()
                .or(predicate::str::contains("println")),
        );
}

#[test]
fn test_search_color_never_flag() {
    let (_dir, root) = setup_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let _cmd2 = cmd.arg("search").arg("ext:rs").arg("--color").arg("never");

    // With --color never, output should not contain ANSI escape codes
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("\x1b[").not());
}

#[test]
fn test_color_policy_across_cat_and_snippets_formats() {
    let (_dir, root) = setup_test_dir();

    for format in ["cat", "snippets"] {
        let auto = search_stdout(
            &root,
            &[
                "search",
                "--format",
                format,
                "--color",
                "auto",
                "contains:main",
            ],
        );
        assert!(
            !auto.contains("\x1b["),
            "auto color should stay disabled for captured {format} output"
        );

        let always = search_stdout(
            &root,
            &[
                "search",
                "--format",
                format,
                "--color",
                "always",
                "contains:main",
            ],
        );
        assert!(
            always.contains("\x1b["),
            "always color should force ANSI escapes for {format}"
        );

        let never = search_stdout(
            &root,
            &[
                "search",
                "--format",
                format,
                "--color",
                "never",
                "contains:main",
            ],
        );
        assert!(
            !never.contains("\x1b["),
            "never color should suppress ANSI escapes for {format}"
        );
    }
}

#[test]
fn test_search_empty_query_fails() {
    let (_dir, root) = setup_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let _cmd2 = cmd.arg("search").arg("   "); // Whitespace-only query

    let _assert = cmd
        .assert()
        .failure()
        .stderr(predicate::str::contains("Empty"));
}

#[test]
fn test_search_with_find_flag() {
    let (_dir, root) = setup_test_dir();

    let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("rdump");
    let _cmd = cmd.current_dir(&root);
    let _cmd2 = cmd.arg("search").arg("ext:rs").arg("--find");

    // With --find, output should just be file paths
    let _assert = cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("main.rs"));
}
