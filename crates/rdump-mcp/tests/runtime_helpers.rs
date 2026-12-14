//! The runtime-aware search helper honors a caller-supplied runtime and reports progress.

// Dependencies used by other targets of this package (unused_crate_dependencies is forbidden).
use rdump_contracts as _;
use schemars as _;
use serde as _;
use serde_json as _;
use tokio as _;
use turbomcp as _;
use turbomcp_client as _;
use turbomcp_protocol as _;
use turbomcp_server as _;
use turbomcp_transport as _;

use anyhow::{Context, ensure};
use rdump::contracts::ProgressEvent;
use rdump_mcp::search::run_search_with_runtime_and_cancellation_and_progress;
use rdump_mcp::types::{OutputMode, SearchRequest};
use tempfile::tempdir;

#[test]
fn runtime_aware_search_helper_uses_supplied_runtime() -> anyhow::Result<()> {
    let dir = tempdir()?;
    std::fs::write(dir.path().join("hello.txt"), "hello world")?;

    let request = SearchRequest {
        query: "contains:hello".to_string(),
        root: Some(dir.path().to_string_lossy().to_string()),
        output: Some(OutputMode::Paths),
        ..Default::default()
    };

    let runtime = rdump::SearchRuntime::real_fs();
    let cancellation = rdump::SearchCancellationToken::new();
    let mut phases = Vec::new();
    let response = run_search_with_runtime_and_cancellation_and_progress(
        request,
        runtime,
        cancellation,
        |event| match event {
            ProgressEvent::Started { .. } => phases.push("started".to_string()),
            ProgressEvent::Phase { name, .. } => phases.push(name.clone()),
            ProgressEvent::Finished { .. } => phases.push("finished".to_string()),
            ProgressEvent::Result { .. } => phases.push("result".to_string()),
            ProgressEvent::Unknown | _ => phases.push("other".to_string()),
        },
    )?;

    ensure!(response.results.len() == 1, "expected exactly one result");
    let item = response.results.first().context("path result")?;
    let rdump::contracts::SearchItem::Path { path, metadata, .. } = item else {
        anyhow::bail!("expected path result, got {item:?}");
    };
    ensure!(path.ends_with("hello.txt"), "unexpected path {path}");
    ensure!(
        metadata.size_bytes > 0,
        "file metadata should report its size"
    );
    ensure!(
        phases.iter().any(|phase| phase == "started"),
        "missing started event"
    );
    ensure!(
        phases.iter().any(|phase| phase == "finished"),
        "missing finished event"
    );

    Ok(())
}
