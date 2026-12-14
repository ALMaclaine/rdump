//! Snapshot tests for the JSON output schemas of the rdump CLI.

#[path = "support/isolated.rs"]
#[allow(
    dead_code,
    reason = "each test crate uses a subset of the spawn helpers"
)]
mod isolated;
#[path = "support/linked_deps.rs"]
mod linked_deps;

use serde_json::Value as JsonValue;
use std::path::PathBuf;

fn normalize_snapshot(value: &mut JsonValue) {
    if value.get("root").is_some_and(JsonValue::is_string) {
        let portable_root = fixture_root().display().to_string().replace('\\', "/");
        normalize_paths(value, &portable_root);
    }

    if let Some(page_size) = value.get_mut("page_size") {
        *page_size = JsonValue::from(0);
    }

    if let Some(stats) = value
        .get_mut("stats")
        .and_then(|entry| entry.as_object_mut())
    {
        for key in [
            "walk_millis",
            "prefilter_millis",
            "evaluate_millis",
            "materialize_millis",
            "semaphore_wait_millis",
            "returned_bytes",
        ] {
            let _previous = stats.insert(key.to_string(), JsonValue::from(0));
        }
    }

    normalize_fingerprints(value);
    normalize_modified_times(value);
    normalize_permissions(value);
}

/// Replaces the fixture root with `<FIXTURE_ROOT>`. Compared in `/` form: on Windows the
/// display paths use `/` while `resolved_path` and the `--root` argument keep `\`.
fn normalize_paths(value: &mut JsonValue, root: &str) {
    match value {
        JsonValue::Object(map) => {
            for entry in map.values_mut() {
                normalize_paths(entry, root);
            }
        },
        JsonValue::Array(values) => {
            for entry in values {
                normalize_paths(entry, root);
            }
        },
        JsonValue::String(text) => {
            let portable = text.replace('\\', "/");
            if portable.contains(root) {
                *text = portable.replace(root, "<FIXTURE_ROOT>");
            }
        },
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => {},
    }
}

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mixed_project")
}

fn normalize_modified_times(value: &mut JsonValue) {
    match value {
        JsonValue::Object(map) => {
            if map.contains_key("modified_unix_millis") {
                let _previous = map.insert("modified_unix_millis".to_string(), JsonValue::from(0));
            }
            for entry in map.values_mut() {
                normalize_modified_times(entry);
            }
        },
        JsonValue::Array(values) => {
            for entry in values {
                normalize_modified_times(entry);
            }
        },
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {},
    }
}

fn normalize_fingerprints(value: &mut JsonValue) {
    match value {
        JsonValue::Object(map) => {
            if map.contains_key("fingerprint") {
                let _previous = map.insert(
                    "fingerprint".to_string(),
                    JsonValue::String("<FINGERPRINT>".to_string()),
                );
            }
            for entry in map.values_mut() {
                normalize_fingerprints(entry);
            }
        },
        JsonValue::Array(values) => {
            for entry in values {
                normalize_fingerprints(entry);
            }
        },
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {},
    }
}

fn normalize_permissions(value: &mut JsonValue) {
    match value {
        JsonValue::Object(map) => {
            if map.contains_key("permissions_display") {
                let _previous = map.insert(
                    "permissions_display".to_string(),
                    JsonValue::String("<PERMISSIONS>".to_string()),
                );
            }
            for entry in map.values_mut() {
                normalize_permissions(entry);
            }
        },
        JsonValue::Array(values) => {
            for entry in values {
                normalize_permissions(entry);
            }
        },
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {},
    }
}

#[test]
fn cli_full_json_snapshot_matches() {
    let mut cmd = isolated::rdump();
    let fixture_root = fixture_root();
    let output = cmd
        .args([
            "search",
            "--root",
            fixture_root.to_str().expect("fixture root is UTF-8"),
            "--format",
            "json",
            "path:src/main.rs",
        ])
        .output()
        .expect("run rdump search");
    assert!(
        output.status.success(),
        "rdump search failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut json: JsonValue =
        serde_json::from_slice(&output.stdout).expect("rdump stdout is valid JSON");
    normalize_snapshot(&mut json);
    let mut expected: JsonValue = serde_json::from_str(include_str!(
        "../../../docs/generated/cli-search-full.snapshot.json"
    ))
    .expect("committed snapshot is valid JSON");
    normalize_snapshot(&mut expected);
    assert_eq!(
        json, expected,
        "normalized CLI JSON output diverged from the full snapshot"
    );
}

#[test]
fn cli_find_json_snapshot_matches() {
    let mut cmd = isolated::rdump();
    let fixture_root = fixture_root();
    let output = cmd
        .args([
            "search",
            "--root",
            fixture_root.to_str().expect("fixture root is UTF-8"),
            "--find",
            "--format",
            "json",
            "path:src/main.rs",
        ])
        .output()
        .expect("run rdump search");
    assert!(
        output.status.success(),
        "rdump search failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut json: JsonValue =
        serde_json::from_slice(&output.stdout).expect("rdump stdout is valid JSON");
    normalize_snapshot(&mut json);
    let mut expected: JsonValue = serde_json::from_str(include_str!(
        "../../../docs/generated/cli-search-find.snapshot.json"
    ))
    .expect("committed snapshot is valid JSON");
    normalize_snapshot(&mut expected);
    assert_eq!(
        json, expected,
        "normalized CLI JSON output diverged from the find snapshot"
    );
}
