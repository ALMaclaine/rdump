//! Library-level integration tests driving `run_search` with explicit `SearchArgs`.

#[path = "support/linked_deps.rs"]
mod linked_deps;

use anyhow::Result;
#[cfg(unix)]
use rdump::commands::search::run_search;
use rdump::commands::search::search_request_from_args;
use rdump::contracts::SearchItem;
use rdump::{ColorChoice, Format, SearchArgs, execute_search_request};
use std::fs;
use std::path::Path;
use tempfile::tempdir;

/// Helper to create a default SearchArgs for testing.
/// We enable `no_ignore` and `hidden` to make tests self-contained and predictable.
fn create_test_args(root: &Path, query: &str) -> SearchArgs {
    SearchArgs {
        query: Some(query.to_string()), // The query is a single string
        root: root.to_path_buf(),
        format: Format::Paths,
        no_ignore: true, // Crucial for hermetic tests
        hidden: true,    // Crucial for hermetic tests
        color: ColorChoice::Never,
        ..Default::default()
    }
}

/// Helper to run a search and return the relative paths of matching files.
fn run_test_search(root: &Path, query: &str) -> Result<Vec<String>> {
    let request = search_request_from_args(&create_test_args(root, query));
    let response = execute_search_request(&request)?;
    let mut paths: Vec<String> = response
        .results
        .into_iter()
        .map(|item| {
            let raw_path = match item {
                SearchItem::Path { path, .. }
                | SearchItem::Summary { path, .. }
                | SearchItem::Matches { path, .. }
                | SearchItem::Snippets { path, .. }
                | SearchItem::Full { path, .. } => path,
                SearchItem::Unknown | _ => String::new(),
            };
            let normalized = Path::new(&raw_path)
                .strip_prefix(root)
                .map(|path| path.to_path_buf())
                .unwrap_or_else(|_| Path::new(raw_path.trim_start_matches("./")).to_path_buf());
            normalized.to_string_lossy().replace('\\', "/")
        })
        .collect();
    paths.sort();
    Ok(paths)
}

/// Sets up a standard test project structure.
fn setup_test_project() -> Result<tempfile::TempDir> {
    let dir = tempdir()?;
    let root = dir.path();

    fs::create_dir_all(root.join("src"))?;
    fs::create_dir_all(root.join("tests"))?;
    fs::create_dir_all(root.join("benches"))?;
    fs::create_dir_all(root.join("docs"))?;

    fs::write(
        root.join("src/user.rs"),
        "// TODO: Add more fields\nstruct User {}",
    )?;
    fs::write(root.join("src/order.rs"), "struct Order {}")?;
    fs::write(
        root.join("src/special.txt"),
        "the user's settings\nvalue * 2",
    )?;
    fs::write(root.join("tests/user_test.rs"), "fn test_user() {}")?;
    fs::write(root.join("benches/user.rs"), "fn bench_user() {}")?;
    fs::write(root.join("docs/api.md"), "# API Docs")?;

    Ok(dir)
}

#[test]
fn test_query_with_negated_group() {
    let dir = setup_test_project().expect("set up test project");
    let root = dir.path();

    // Find all rust files that are NOT in the tests or benches directories.
    let query = "ext:rs & !(in:tests | in:benches)";
    let results = run_test_search(root, query).expect("run test search");

    assert_eq!(results.len(), 2, "negated group should leave two files");
    assert_eq!(
        results,
        vec!["src/order.rs", "src/user.rs"],
        "unexpected negated-group matches"
    );
}

#[test]
fn test_query_combining_semantic_and_content_predicates() {
    let dir = setup_test_project().expect("set up test project");
    let root = dir.path();

    // Find a struct named 'User' that also has a 'TODO' comment.
    let query = "struct:User & comment:TODO";
    let results = run_test_search(root, query).expect("run test search");
    assert_eq!(
        results,
        vec!["src/user.rs"],
        "only src/user.rs should match"
    );

    // Find a struct named 'Order' that also has a 'TODO' comment (it doesn't).
    let query_no_match = "struct:Order & comment:TODO";
    let results_no_match = run_test_search(root, query_no_match).expect("run test search");
    assert!(
        results_no_match.is_empty(),
        "expected no matches, got {results_no_match:?}"
    );
}

#[test]
fn test_query_combining_metadata_and_semantic_predicates() {
    let dir = setup_test_project().expect("set up test project");
    let root = dir.path();

    // Find a struct named 'User' but only within the 'src' directory.
    let query = "in:src & struct:User";
    let results = run_test_search(root, query).expect("run test search");
    assert_eq!(
        results,
        vec!["src/user.rs"],
        "only src/user.rs should match"
    );

    // Search for a function inside the 'docs' directory (it won't find one).
    let query_no_match = "in:docs & func:test_user";
    let results_no_match = run_test_search(root, query_no_match).expect("run test search");
    assert!(
        results_no_match.is_empty(),
        "expected no matches, got {results_no_match:?}"
    );
}

#[test]
#[cfg(unix)] // This test relies on Unix-style permissions and paths
fn test_search_fails_on_unwritable_output_path() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = setup_test_project().expect("set up test project");
    let root = dir.path();
    let unwritable_dir = root.join("unwritable");
    fs::create_dir(&unwritable_dir).expect("create unwritable dir");

    // Make directory read-only (owner r-x only).
    fs::set_permissions(&unwritable_dir, fs::Permissions::from_mode(0o500))
        .expect("make directory read-only");

    let output_path = unwritable_dir.join("output.txt");

    let mut args = create_test_args(root, "ext:rs");
    args.output = Some(output_path);

    // Call the full `run_search` which attempts to create the file
    let result = run_search(args);

    // `{:#}` renders the whole context chain, so added context layers keep the OS cause visible.
    let error_message = format!(
        "{:#}",
        result.expect_err("writing into a read-only directory must fail")
    );
    assert!(
        error_message.contains("Permission denied") || error_message.contains("os error 13"),
        "Error message should indicate a permission issue, got: {error_message}"
    );

    // Restore owner-only write access so tempdir can clean up.
    fs::set_permissions(&unwritable_dir, fs::Permissions::from_mode(0o700))
        .expect("restore directory permissions");
}

#[test]
fn test_query_with_literal_glob_character() {
    let dir = setup_test_project().expect("set up test project");
    let root = dir.path();

    // The single quotes in the RQL string are crucial
    let query = "contains:'value * 2'";
    let results = run_test_search(root, query).expect("run test search");

    assert_eq!(
        results,
        vec!["src/special.txt"],
        "only src/special.txt should match"
    );
}

#[test]
fn test_query_with_escaped_quote() {
    let dir = setup_test_project().expect("set up test project");
    let root = dir.path();

    // Using double quotes for the value allows it to contain a single quote.
    let query = "contains:\"user's settings\"";
    let results = run_test_search(root, query).expect("run test search");

    assert_eq!(
        results,
        vec!["src/special.txt"],
        "only src/special.txt should match"
    );
}
