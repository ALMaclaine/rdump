//! MCP reference docs and guides stay in sync with the live predicate registry and resources.

// Dependencies used by other targets of this package (unused_crate_dependencies is forbidden).
use anyhow as _;
use rdump_contracts as _;
use schemars as _;
use serde as _;
use serde_json as _;
use tempfile as _;
use tokio as _;
use turbomcp as _;
use turbomcp_client as _;
use turbomcp_protocol as _;
use turbomcp_server as _;
use turbomcp_transport as _;

use rdump::predicates::{
    content_predicate_keys, metadata_predicate_keys, react_predicate_keys, semantic_predicate_keys,
};
use std::fs;
use std::path::PathBuf;

#[test]
fn rql_reference_tracks_live_predicate_registry() {
    let reference = rdump_mcp::docs::build_rql_reference();

    for key in metadata_predicate_keys() {
        if key.as_ref() == "path_exact" {
            continue;
        }
        assert!(
            reference
                .metadata_predicates
                .contains(&key.as_ref().to_string())
        );
    }
    for key in content_predicate_keys() {
        assert!(
            reference
                .content_predicates
                .contains(&key.as_ref().to_string())
        );
    }
    for key in semantic_predicate_keys() {
        assert!(
            reference
                .semantic_predicates
                .contains(&key.as_ref().to_string())
        );
    }
    for key in react_predicate_keys() {
        assert!(
            reference
                .react_predicates
                .contains(&key.as_ref().to_string())
        );
    }
}

#[test]
fn readme_mentions_current_mcp_contract_markers() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let readme = manifest_dir.join("README.md");
    let text = fs::read_to_string(readme).unwrap();

    assert!(text.contains("schema_version"));
    assert!(text.contains("error_mode"));
    assert!(text.contains("capability_metadata"));
}

/// Every `RDUMP_MCP_*` variable named in the server source is documented in the runtime
/// guide's settings table (Rust-OE §9 configuration; the seventh-pass audit found
/// `RDUMP_MCP_ALLOWED_ROOTS` and `RDUMP_MCP_QUEUE_OVERLOAD_MILLIS` documented nowhere).
#[test]
fn runtime_guide_documents_every_mcp_environment_variable() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let guide = fs::read_to_string(manifest_dir.join("docs/runtime-guide.md")).unwrap();
    let mut names = std::collections::BTreeSet::new();
    for entry in fs::read_dir(manifest_dir.join("src")).unwrap() {
        let source = fs::read_to_string(entry.unwrap().path()).unwrap();
        for (start, _) in source.match_indices("\"RDUMP_MCP_") {
            let name: String = source
                .get(start + 1..)
                .unwrap_or_default()
                .chars()
                .take_while(|c| c.is_ascii_uppercase() || *c == '_')
                .collect();
            // Skip the bare prefix and the placeholder used by unit tests.
            if name.len() > "RDUMP_MCP_".len() + 1 {
                let _new = names.insert(name);
            }
        }
    }
    assert!(names.len() >= 9, "found only {names:?}");
    let missing: Vec<&String> = names
        .iter()
        .filter(|name| !guide.contains(&format!("| `{name}` |")))
        .collect();
    assert!(
        missing.is_empty(),
        "runtime-guide.md has no settings row for {missing:?}"
    );
}

#[test]
fn mcp_docs_track_runtime_and_session_resources() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let docs_dir = manifest_dir.join("docs");

    let stdio = fs::read_to_string(docs_dir.join("mcp-stdio-guide.md")).unwrap();
    for expected in [
        "continuation_token",
        "rdump://docs/session-cache",
        "rdump://docs/schema-examples",
    ] {
        assert!(
            stdio.contains(expected),
            "mcp-stdio-guide.md is missing `{expected}`"
        );
    }

    let runtime = fs::read_to_string(docs_dir.join("runtime-guide.md")).unwrap();
    for expected in ["output=summary", "schema_version", "diagnostics"] {
        assert!(
            runtime.contains(expected),
            "runtime-guide.md is missing `{expected}`"
        );
    }
}

/// Every `RDUMP_MCP_*` variable the server reads is documented in the runtime guide's
/// environment table (seventh-pass audit: `RDUMP_MCP_ALLOWED_ROOTS` and
/// `RDUMP_MCP_QUEUE_OVERLOAD_MILLIS` were documented in no user-facing guide).
#[test]
fn runtime_guide_documents_every_mcp_environment_variable() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let guide = fs::read_to_string(manifest_dir.join("docs").join("runtime-guide.md"))
        .expect("read runtime-guide.md");
    let mut names = std::collections::BTreeSet::new();
    for entry in fs::read_dir(manifest_dir.join("src")).expect("read src") {
        let path = entry.expect("dir entry").path();
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let source = fs::read_to_string(&path).expect("read source file");
        for (start, _) in source.match_indices("\"RDUMP_MCP_") {
            let rest = source.get(start + 1..).unwrap_or_default();
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
                .collect();
            // `RDUMP_MCP_X` is a placeholder in unit tests, not a setting.
            if name != "RDUMP_MCP_X" {
                let _new = names.insert(name);
            }
        }
    }
    assert!(names.len() >= 8, "found the settings: {names:?}");
    for name in names {
        assert!(
            guide.contains(&format!("| `{name}` |")),
            "runtime-guide.md has no environment-table row for `{name}`"
        );
    }
}
